//! Local, opt-in installs from this fork's GitHub Releases. Keep this separate
//! from the signed Windows manifest protocol used by remote administration.
use super::{APP_VERSION, GITHUB_URL, encode_hex, file_sha256};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path, time::Duration};

const API: &str = "https://api.github.com/repos/YChen0317/rcY/releases";
const MAX_SIZE: u64 = 512 << 20;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum Channel {
    #[default]
    Stable,
    PreRelease,
}

#[derive(Clone, Copy, Debug)]
enum Platform {
    Windows,
    Mac(&'static str),
    Linux(&'static str, bool),
}

impl Platform {
    fn current() -> Result<Self> {
        use std::env::consts::{ARCH, OS};
        Ok(match (OS, ARCH) {
            ("windows", "x86_64") => Self::Windows,
            ("macos", "aarch64") => Self::Mac("arm64"),
            ("macos", "x86_64") => Self::Mac("x86_64"),
            ("linux", "x86_64" | "aarch64") => {
                Self::Linux(if ARCH == "x86_64" { "amd64" } else { "arm64" }, !cfg!(feature = "wayland-host"))
            }
            _ => bail!("No rcY package for {OS}/{ARCH}"),
        })
    }

    fn tag_prefix(self) -> &'static str {
        match self {
            Self::Windows => "pc-v",
            Self::Mac(_) => "macos-v",
            Self::Linux(..) => "linux-v",
        }
    }

    // Prefer the versioned download, while still accepting the old release
    // layout. Windows swaps the executable even for a Setup installation.
    fn packages(self, version: &str) -> [String; 2] {
        let prefix = format!("rcY-v{version}");
        match self {
            Self::Windows => [format!("{prefix}-windows-x64.exe"), "remote-control.exe".into()],
            Self::Mac(arch) => {
                let cpu = if arch == "x86_64" { "x64" } else { arch };
                [format!("{prefix}-macos-{cpu}.zip"), format!("remote-control-macos-{arch}.zip")]
            }
            Self::Linux(arch, legacy) => {
                let suffix = if legacy { "-legacy" } else { "" };
                [
                    format!("{prefix}-linux-{arch}-desktop{suffix}.deb"),
                    format!("remote-control-desktop_{version}_{arch}{suffix}.deb"),
                ]
            }
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Candidate {
    pub version: String,
    pub notes: String,
    tag: String,
    name: String,
    pub size: u64,
    sha256: String,
}

impl Candidate {
    fn url(&self, name: &str) -> String {
        format!("{GITHUB_URL}/releases/download/{}/{name}", self.tag)
    }
}

fn consider(best: &mut Option<Candidate>, release: Release, platform: Platform, channel: Channel, current: &str) {
    let tag = &release.tag_name;
    let Some(version) = tag.strip_prefix('v').or_else(|| tag.strip_prefix(platform.tag_prefix())) else { return };
    let Ok(v) = semver::Version::parse(version) else { return };
    // These two tags predate rcY's independent version numbering.
    if release.draft
        || matches!(version, "1.4.0-rc.1" | "1.4.0-rc.2")
        || (channel == Channel::Stable && (release.prerelease || !v.pre.is_empty()))
        || !super::is_newer(version, current)
        || best.as_ref().is_some_and(|b| !super::is_newer(version, &b.version))
    {
        return;
    }
    let Some(asset) = platform.packages(version).iter().find_map(|name| {
        release.assets.iter().find(|a| a.name == *name && a.state == "uploaded")
    }) else { return };
    *best = Some(Candidate {
        version: version.to_owned(),
        tag: release.tag_name,
        notes: release.body.unwrap_or_default(),
        name: asset.name.clone(),
        size: asset.size,
        sha256: asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).unwrap_or_default().to_owned(),
    });
}

fn client_builder() -> Result<reqwest::ClientBuilder> {
    // Device/relay TLS pins must never become update trust roots.
    let tls = iroh_relay::tls::CaTlsConfig::embedded().client_config(iroh_relay::tls::default_provider())?;
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && matches!(
                    attempt.url().host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com" | "github.com")
                )
            {
                attempt.follow()
            } else {
                attempt.error("unexpected release redirect")
            }
        }))
        .connect_timeout(Duration::from_secs(8))
        .timeout(super::TOTAL_DOWNLOAD_BUDGET)
        .user_agent(format!("rcY/{APP_VERSION}")))
}

async fn metadata(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = client.get(url).timeout(super::CHECK_TIMEOUT).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= limit, "Release metadata too large");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) async fn check(channel: Channel) -> Result<Option<Candidate>> {
    let platform = Platform::current()?;
    let client = client_builder()?.build()?;
    let mut best = None;
    for page in 1..=100 {
        let url = format!("{API}?per_page=100&page={page}");
        let bytes = metadata(&client, &url, 16 << 20).await?;
        let releases: Vec<Release> = serde_json::from_slice(&bytes)?;
        let last = releases.len() < 100;
        for release in releases {
            consider(&mut best, release, platform, channel, APP_VERSION);
        }
        if last {
            return Ok(best);
        }
    }
    bail!("Incomplete release list")
}

fn verify_checksums(update: &Candidate, sums: &[u8]) -> Result<()> {
    ensure!((1..=MAX_SIZE).contains(&update.size), "Invalid release size");
    let mut hashes = std::str::from_utf8(sums)?.lines().filter_map(|line| {
        let (hash, name) = line.split_once("  ")?;
        (name == update.name).then_some(hash)
    });
    ensure!(
        update.sha256.len() == 64
            && update.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            && hashes.next() == Some(&update.sha256)
            && hashes.next().is_none(),
        "GitHub digest and SHA256SUMS do not match for {}",
        update.name
    );
    Ok(())
}

pub(crate) struct Prepared {
    #[cfg(target_os = "macos")]
    app: super::macos::Prepared,
    #[cfg(not(target_os = "macos"))]
    file: tempfile::TempPath,
}

pub(crate) async fn download(
    update: &Candidate,
    dir: &Path,
    progress: impl FnMut(u64) -> Result<()>,
) -> Result<Prepared> {
    let client = client_builder()?.build()?;
    let sums = metadata(&client, &update.url("SHA256SUMS"), 64 << 10).await?;
    verify_checksums(update, &sums)?;
    if cfg!(windows) && !super::UPDATE_PUBLIC_KEY_HEX.is_empty() {
        let bytes = metadata(&client, &update.url("latest.json"), 1 << 20).await?;
        let signed: super::Manifest = serde_json::from_slice(&bytes)?;
        super::verify_manifest(&signed)?;
        ensure!(
            signed.version == update.version && signed.sha256 == update.sha256,
            "Signed manifest does not match this release"
        );
    }
    let response = client.get(update.url(&update.name)).send().await?.error_for_status()?;
    let file = stage_payload(update, dir, response, progress).await?;
    #[cfg(windows)]
    super::verify_pe_header(&file)?;
    #[cfg(target_os = "linux")]
    verify_deb(&file, &update.version)?;
    Ok(Prepared {
        #[cfg(target_os = "macos")]
        app: super::macos::prepare(&file, &update.version)?,
        #[cfg(not(target_os = "macos"))]
        file,
    })
}

async fn stage_payload(
    update: &Candidate,
    dir: &Path,
    mut response: reqwest::Response,
    mut progress: impl FnMut(u64) -> Result<()>,
) -> Result<tempfile::TempPath> {
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix("rcY-")
        .suffix(if cfg!(target_os = "linux") { ".deb" } else { ".part" })
        .tempfile_in(dir)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(size <= update.size, "Release exceeds expected size");
        progress(size)?;
        hash.update(&chunk);
        file.write_all(&chunk)?;
    }
    file.as_file().sync_all()?;
    let file = file.into_temp_path();
    ensure!(
        size == update.size && encode_hex(&hash.finalize()) == update.sha256 && file_sha256(&file)? == update.sha256,
        "Release size or SHA-256 mismatch"
    );
    Ok(file)
}

#[cfg(target_os = "linux")]
fn verify_deb(path: &Path, version: &str) -> Result<()> {
    let Platform::Linux(arch, _) = Platform::current()? else { bail!("Expected Linux") };
    let output = std::process::Command::new("dpkg-deb")
        .arg("--field")
        .arg(path)
        .args(["Package", "Architecture", "Version"])
        .output()?;
    let fields = std::str::from_utf8(&output.stdout)?;
    let version = format!("Version: {}", version.replacen('-', "~", 1));
    let arch = format!("Architecture: {arch}");
    ensure!(
        output.status.success()
            && fields.lines().count() == 3
            && ["Package: remote-control-desktop", &arch, &version]
                .iter()
                .all(|field| fields.lines().any(|line| line == *field)),
        "Unexpected Debian package"
    );
    Ok(())
}

impl Prepared {
    #[cfg(windows)]
    pub(crate) fn install(self, update: &Candidate, service: bool) -> Result<()> {
        use std::process::Command;
        let target = crate::install::live_exe()?;
        ensure!(!crate::install::retired_image(&target), "The running copy was already replaced");
        ensure!(file_sha256(&self.file)? == update.sha256, "Staged executable changed");
        // The existing executable does the same-volume swap and health checks.
        // Keep the lobby alive for UAC cancellation, rollback and retry. Only
        // the original process launches the new UI, under the original token.
        let mut args = vec![
            "--target",
            target.to_str().context("update target")?,
            "--staged",
            self.file.to_str().context("update cache")?,
            "--expected-version",
            &update.version,
            "--expected-sha256",
            &update.sha256,
        ];
        if service {
            args.push("--service");
        }
        if !super::is_user_admin()
            && (super::probe_writable(&target).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
                || service && !crate::install::can_control_service())
        {
            let params = crate::term_proc::win32_command_line(Path::new("apply-update"), &args)?;
            super::run_elevated_update(&target, &params)?;
        } else {
            let status = Command::new(&target).arg("apply-update").args(args).status()?;
            ensure!(status.success(), "Update failed ({status})");
        }
        let options =
            std::env::args_os().skip(2).filter(|arg| !arg.to_string_lossy().starts_with("--wait-for-update="));
        Command::new(&target)
            .arg("lobby")
            .arg(format!("--wait-for-update={}", std::process::id()))
            .args(options)
            .spawn()
            .context("relaunch lobby")?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn install(self, _update: &Candidate, _service: bool) -> Result<()> {
        self.app.install()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn install(self, update: &Candidate) -> Result<std::path::PathBuf> {
        // Only the system package installer may replace files managed by dpkg.
        ensure!(file_sha256(&self.file)? == update.sha256, "Debian package changed");
        let path = self.file.with_file_name(&update.name);
        self.file.persist(&path)?;
        let path = path.canonicalize()?;
        // A desktop's generic .deb association can be an archive viewer.
        let (program, args): (_, &[&str]) = [
            ("/usr/bin/gdebi-gtk", &[][..]),
            ("/usr/bin/gnome-software", &["--local-filename"][..]),
            ("/usr/bin/plasma-discover", &["--local-filename"][..]),
        ]
        .into_iter()
        .find(|(exe, _)| Path::new(exe).is_file())
        .unwrap_or(("/usr/bin/xdg-open", &[]));
        let status = std::process::Command::new(program)
            .args(args)
            .arg(&path)
            .status()
            .with_context(|| format!("Open {} with {program}", path.display()))?;
        ensure!(
            status.success(),
            "{} · {}",
            crate::i18n::tr("请用系统软件安装器打开已校验的包", "Open the verified package with your system installer"),
            path.display()
        );
        Ok(path)
    }
}

#[cfg(test)]
pub(crate) fn sample() -> Candidate {
    Candidate {
        version: "2.0.0".into(),
        tag: "v2.0.0".into(),
        name: "remote-control.exe".into(),
        notes: "Release notes for the new version".into(),
        size: 3,
        sha256: encode_hex(&Sha256::digest(b"abc")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, name: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease,
            body: Some(tag.into()),
            assets: vec![Asset {
                name: name.into(),
                state: "uploaded".into(),
                size: 3,
                digest: Some(format!("sha256:{}", sample().sha256)),
            }],
        }
    }

    #[test]
    fn channels_compare_all_versions_and_ignore_drafts_old_numbering_and_other_platforms() {
        for (channel, expected) in [(Channel::Stable, "0.2.1"), (Channel::PreRelease, "0.3.0-rc.10")] {
            let mut best = None;
            let exe = "remote-control.exe";
            for r in [
                release("v0.3.0-rc.10", true, exe),
                release("pc-v0.2.1", false, exe),
                release("v0.2.0", false, exe),
                release("v1.4.0-rc.1", true, exe),
                release("v1.4.0-rc.2", true, exe),
                release("v0.3.0-rc.2", false, exe),
                release("v0.2.9", true, exe),
                release("macos-v1.5.0", false, exe),
                release("relay-v10.0.0", false, exe),
                release("v9.0.0", false, "remote-control.apk"),
                release("vv8.0.0", false, exe),
                release("v8.0.0-../evil", false, exe),
                Release { draft: true, ..release("v2.0.0", false, exe) },
            ] {
                consider(&mut best, r, Platform::Windows, channel, "0.1.2");
            }
            let best = best.unwrap();
            assert_eq!(best.version, expected);
            assert_eq!(best.notes, best.tag);
            assert_eq!(best.url(exe), format!("{GITHUB_URL}/releases/download/{}/{exe}", best.tag));
        }
    }

    #[test]
    fn switching_back_never_downgrades_and_final_wins_on_both_channels() {
        for channel in [Channel::Stable, Channel::PreRelease] {
            let mut best = None;
            for tag in ["v0.1.2", "v0.2.0-rc.3+build.2", "v0.2.0-rc.1"] {
                consider(
                    &mut best,
                    release(tag, false, "remote-control.exe"),
                    Platform::Windows,
                    channel,
                    "0.2.0-rc.3",
                );
            }
            assert!(best.is_none());
            consider(
                &mut best,
                release("v0.2.0", false, "remote-control.exe"),
                Platform::Windows,
                channel,
                "0.2.0-rc.3",
            );
            assert_eq!(best.unwrap().version, "0.2.0");
        }
    }

    #[test]
    fn exact_platform_architecture_and_package_flavor() {
        for (platform, tag, name) in [
            (Platform::Mac("arm64"), "macos-v0.2.0", "remote-control-macos-arm64.zip"),
            (Platform::Mac("x86_64"), "v0.2.0", "remote-control-macos-x86_64.zip"),
            (Platform::Linux("arm64", false), "linux-v0.2.0", "remote-control-desktop_0.2.0_arm64.deb"),
            (Platform::Linux("amd64", true), "v0.2.0", "remote-control-desktop_0.2.0_amd64-legacy.deb"),
        ] {
            let mut best = None;
            for other in [
                "remote-control.exe",
                "remote-control-headless_0.2.0_amd64.tar.gz",
                "remote-control-desktop_0.2.0_amd64.deb",
                "remote-control-macos-universal.zip",
            ] {
                consider(&mut best, release(tag, false, other), platform, Channel::Stable, "0.1.2");
                assert!(best.is_none());
            }
            consider(&mut best, release(tag, false, name), platform, Channel::Stable, "0.1.2");
            assert_eq!(best.unwrap().name, name);
        }
    }

    #[test]
    fn versioned_assets_match_the_release_workflow_and_keep_the_download_tag() {
        for (platform, tag, suffix) in [
            (Platform::Windows, "pc-v0.2.0-rc.1", "windows-x64.exe"),
            (Platform::Mac("arm64"), "v0.2.0-rc.1", "macos-arm64.zip"),
            (Platform::Mac("x86_64"), "macos-v0.2.0-rc.1", "macos-x64.zip"),
            (Platform::Linux("arm64", false), "linux-v0.2.0-rc.1", "linux-arm64-desktop.deb"),
            (Platform::Linux("amd64", true), "v0.2.0-rc.1", "linux-amd64-desktop-legacy.deb"),
        ] {
            let name = format!("rcY-v0.2.0-rc.1-{suffix}");
            let mut best = None;
            let mut r = release(tag, true, "rcY-v0.2.0-rc.1-windows-x64-setup.exe");
            r.assets.extend(release(tag, true, &format!("rcY-v0.2.0-{suffix}")).assets);
            r.assets.extend(release(tag, true, "rcY-v0.2.0-rc.1-linux-amd64-desktop.deb").assets);
            consider(&mut best, r, platform, Channel::PreRelease, "0.1.2");
            assert!(best.is_none());

            let mut r = release(tag, true, &platform.packages("0.2.0-rc.1")[1]);
            r.assets.extend(release(tag, true, &name).assets);
            consider(&mut best, r, platform, Channel::PreRelease, "0.1.2");
            let update = best.unwrap();
            assert_eq!(update.url(&update.name), format!("{GITHUB_URL}/releases/download/{tag}/{name}"));
            verify_checksums(&update, format!("{}  {name}\n", update.sha256).as_bytes()).unwrap();
        }
    }

    #[test]
    fn requires_matching_api_digest_and_unique_checksum_for_this_filename() {
        let mut release = sample();
        let line = format!("{}  {}\n", release.sha256, release.name);
        assert!(verify_checksums(&release, line.as_bytes()).is_ok());
        for invalid in [
            String::new(),
            line.repeat(2),
            line.replace(".exe", ".apk"),
            line.replace(&release.sha256, &"f".repeat(64)),
        ] {
            assert!(verify_checksums(&release, invalid.as_bytes()).is_err());
        }
        release.size = MAX_SIZE + 1;
        assert!(verify_checksums(&release, line.as_bytes()).is_err());
        release.size = 3;
        release.sha256.clear();
        assert!(verify_checksums(&release, line.as_bytes()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_deb_checks_package_identity_architecture_and_prerelease_version() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};
        let Platform::Linux(arch, _) = Platform::current()? else { unreachable!() };
        let dir = tempfile::tempdir()?;
        let control = dir.path().join("root/DEBIAN");
        fs::create_dir_all(&control)?;
        fs::set_permissions(&control, fs::Permissions::from_mode(0o755))?;
        let file = dir.path().join("package.deb");
        for (name, cpu, valid) in [
            ("remote-control-desktop", arch, true),
            ("remote-control-headless", arch, false),
            ("remote-control-desktop", "i386", false),
        ] {
            fs::write(
                control.join("control"),
                format!(
                    "Package: {name}\nArchitecture: {cpu}\nVersion: 0.2.0~rc.9\nMaintainer: rcY\nDescription: test package\n"
                ),
            )?;
            let build = Command::new("dpkg-deb").arg("--build").arg(dir.path().join("root")).arg(&file).output()?;
            ensure!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
            assert_eq!(verify_deb(&file, "0.2.0-rc.9").is_ok(), valid);
            assert!(verify_deb(&file, "0.2.0").is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn failed_or_cancelled_downloads_leave_only_the_old_version_and_can_retry() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir()?;
        let current = dir.path().join("installed");
        std::fs::write(&current, "old")?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/asset", listener.local_addr()?);
        let client = client_builder()?.https_only(false).no_proxy().build()?;
        for (body, cancel) in [("ab", false), ("bad", false), ("abcd", false), ("abc", true), ("abc", false)] {
            let reply = async {
                let (mut conn, _) = listener.accept().await?;
                let _ = conn.read(&mut [0; 2048]).await?;
                let msg =
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                conn.write_all(msg.as_bytes()).await
            };
            let (response, sent) = tokio::join!(client.get(&url).send(), reply);
            sent?;
            let result = stage_payload(&sample(), dir.path(), response?, |_| {
                ensure!(!cancel, "cancelled");
                Ok(())
            })
            .await;
            if body == "abc" && !cancel {
                let staged = result?;
                assert_eq!(std::fs::read(&staged)?, b"abc");
            } else {
                assert!(result.is_err());
            }
            assert_eq!(std::fs::read(&current)?, b"old");
            assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }
}
