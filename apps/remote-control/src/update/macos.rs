//! The release archive contains a complete app. Never write into its signed Contents directory.
use std::{
    ffi::{CString, OsStr, OsString},
    fs,
    io::{self, Read as _},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{MetadataExt as _, PermissionsExt as _},
    },
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use tempfile::TempDir;

use super::file_sha256;
use crate::i18n::tr;

const APP: &str = "Remote Control.app";
const EXE: &str = "Contents/MacOS/remote-control";

#[derive(Debug)]
pub(crate) struct Prepared {
    dir: TempDir,
    target: PathBuf,
    original: (u64, u64),
    binary_sha: String,
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let result = cmd.output().with_context(|| format!("launch {name}"))?;
    ensure!(result.status.success(), "{name}: {} {}", result.status, String::from_utf8_lossy(&result.stderr).trim());
    Ok(result.stdout)
}

fn bundle(exe: &Path) -> Result<&Path> {
    exe.ancestors()
        .nth(3)
        .filter(|app| app.extension().is_some_and(|s| s == "app") && app.join(EXE) == exe)
        .context(tr("请从 Remote Control.app 启动后更新", "Launch Remote Control.app to update"))
}

fn identity(app: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::symlink_metadata(app)?;
    if !meta.is_dir() {
        return Err(io::Error::other("expected an app directory"));
    }
    Ok((meta.dev(), meta.ino()))
}

fn check_plist(app: &Path, version: &str) -> Result<()> {
    let json = run(Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(app.join("Contents/Info.plist")))?;
    validate_metadata(&json, version).with_context(|| format!("read {}", app.display()))
}

fn validate_metadata(json: &[u8], version: &str) -> Result<()> {
    let info: serde_json::Value = serde_json::from_slice(json)?;
    ensure!(
        info["CFBundleIdentifier"] == "com.rc.remote-control"
            && info["CFBundleExecutable"] == "remote-control"
            && info["CFBundlePackageType"] == "APPL"
            && info["RCYFullVersion"] == version,
        "expected rcY {version}"
    );
    Ok(())
}

// release.yml produces separate thin Mach-O executables. An x86_64 executable
// may pass a --version probe under Rosetta on an arm64 Mac.
fn check_mach_header(header: [u8; 16]) -> Result<()> {
    let cpu = if cfg!(target_arch = "aarch64") { 0x0100_000cu32 } else { 0x0100_0007u32 };
    ensure!(
        header[..4] == 0xfeed_facfu32.to_le_bytes()
            && header[4..8] == cpu.to_le_bytes()
            && header[12..16] == 2u32.to_le_bytes(),
        "unexpected macOS executable architecture or format"
    );
    Ok(())
}

fn check_signature(app: &Path) -> Result<()> {
    run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(app))?;
    Ok(())
}

// Only rename the outer bundle in the private staging directory. The
// installed path, signed Contents and legacy archive layout stay unchanged.
fn staged_bundle(dir: &Path, version: &str) -> Result<PathBuf> {
    let versioned = dir.join(format!("rcY-v{version}.app"));
    let app = dir.join(APP);
    if versioned.try_exists()? {
        identity(&versioned)?;
        ensure!(!app.try_exists()?, "ambiguous macOS update");
        fs::rename(versioned, &app)?;
    }
    identity(&app)?;
    Ok(app)
}

/// Called off the UI thread after verifying the release archive's digest.
pub(crate) fn prepare(zip: &Path, version: &str) -> Result<Prepared> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut update = Prepared::new(bundle(&exe)?.to_path_buf())?;
    check_plist(&update.target, super::APP_VERSION)?;
    run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(zip).arg(update.dir.path()))?;
    let app = staged_bundle(update.dir.path(), version)?;
    let bin = app.join(EXE);
    ensure!(bin.canonicalize()? == bin, "unexpected link in macOS update");
    check_plist(&app, version)?;
    let mut header = [0u8; 16];
    fs::File::open(&bin)?.read_exact(&mut header)?;
    check_mach_header(header)?;
    check_signature(&app)?;
    update.binary_sha = file_sha256(&bin)?;
    super::verify_binary_runnable(&bin, Some(version))?;
    Ok(update)
}

// Same atomic directory exchange as macos/make-app.sh. The old bundle stays
// available for rollback until Launch Services accepts the new launch.
fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// Launch Services may give the restarted lobby a different working directory.
fn lobby_options(mut args: impl Iterator<Item = OsString>) -> Result<Vec<OsString>> {
    let mut options = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--view-args" {
            // This value may itself look like a lobby option.
            options.push(arg);
            options.extend(args.next());
        } else if arg == "--key" {
            options.push(arg);
            options.push(std::path::absolute(args.next().context("missing --key path")?)?.into_os_string());
        } else if let Some(key) = arg.as_bytes().strip_prefix(b"--key=") {
            options.push("--key".into());
            options.push(std::path::absolute(OsStr::from_bytes(key))?.into_os_string());
        } else if !arg.as_bytes().starts_with(b"--wait-for-update=") {
            options.push(arg);
        }
    }
    Ok(options)
}

impl Prepared {
    fn new(target: PathBuf) -> Result<Self> {
        let original = identity(&target)?;
        let dir = tempfile::Builder::new()
            .prefix("rcy-update-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(std::env::temp_dir().canonicalize()?)?;
        Ok(Self { dir, target, original, binary_sha: String::new() })
    }

    /// Called only when the lobby can be restarted.
    pub(crate) fn install(self) -> Result<()> {
        let app = self.dir.path().join(APP);
        ensure!(file_sha256(&app.join(EXE))? == self.binary_sha, "staged executable changed");
        check_signature(&app)?;
        let options = lobby_options(std::env::args_os().skip(2))?;
        self.replace(|target| {
            run(Command::new("/usr/bin/open")
                .arg("-n")
                .arg(target)
                .args(["--args", "lobby"])
                .arg(format!("--wait-for-update={}", std::process::id()))
                .args(options))?;
            Ok(())
        })
    }

    fn replace(mut self, launch: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        ensure!(identity(&self.target)? == self.original, "installed app changed during update");
        let staged = self.dir.path().join(APP);
        if let Err(err) = exchange(&staged, &self.target) {
            if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM | libc::EROFS | libc::EXDEV)) {
                // Let Finder handle installation and authentication for protected locations.
                run(Command::new("/usr/bin/open").arg("-R").arg(&staged))?;
                self.dir.disable_cleanup(true);
                let msg = tr(
                    "请退出 rcY，在访达中将已选中的 Remote Control.app 拖入“应用程序”，按系统提示授权后重新打开。",
                    "Quit rcY, drag the selected Remote Control.app into Applications in Finder, approve the replacement and reopen it.",
                );
                std::thread::Builder::new().name("update-prompt".into()).spawn(move || {
                    let _ = Command::new("/usr/bin/osascript")
                        .args([
                            "-e",
                            "on run argv\ndisplay dialog (item 1 of argv) with title \"rcY\" buttons {\"OK\"}\nend run",
                            msg,
                        ])
                        .status();
                })?;
                bail!("{msg}");
            }
            return Err(err).context("install Remote Control.app");
        }
        self.dir.disable_cleanup(true);
        if let Err(err) = launch(&self.target) {
            if let Err(restore) = exchange(&staged, &self.target) {
                bail!("{err:#}; rollback failed ({restore}), previous app at {}", staged.display());
            }
            self.dir.disable_cleanup(false);
            return Err(err).context("launch failed, previous app restored");
        }
        self.dir.disable_cleanup(false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versioned_and_legacy_archives_stage_under_the_same_name() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let versioned = dir.join("rcY-v0.2.0-rc.1.app");
        fs::create_dir(&versioned)?;
        let original = identity(&versioned)?;
        assert!(staged_bundle(dir, "0.2.0").is_err());
        let app = staged_bundle(dir, "0.2.0-rc.1")?;
        assert_eq!(app, dir.join(APP));
        assert_eq!(identity(&app)?, original);
        assert_eq!(staged_bundle(dir, "0.2.0-rc.1")?, app);
        fs::create_dir(&versioned)?;
        assert!(staged_bundle(dir, "0.2.0-rc.1").is_err());
        assert_eq!(identity(&app)?, original);
        Ok(())
    }

    #[test]
    fn relaunch_preserves_device_key_and_lobby_options() -> Result<()> {
        let key = std::env::current_dir()?.join("test directory/device.key").into_os_string();
        for args in [
            vec!["--hidden", "--key", "test directory/device.key"],
            vec!["--hidden", "--key=test directory/device.key", "--wait-for-update=42"],
        ] {
            let options = lobby_options(args.into_iter().map(OsString::from))?;
            assert_eq!(options, [OsString::from("--hidden"), "--key".into(), key.clone()]);
        }
        let args = ["--view-args", "--key=viewer.key", "--key", "/absolute/device.key"];
        assert_eq!(lobby_options(args.into_iter().map(OsString::from))?, args);
        Ok(())
    }

    #[test]
    fn only_updates_the_bundle_containing_the_running_executable() {
        let app = Path::new("/Applications/My rcY.app");
        assert_eq!(bundle(&app.join(EXE)).unwrap(), app);
        assert!(bundle(Path::new("/target/debug/remote-control")).is_err());
        assert!(bundle(&app.join("Contents/Helpers/remote-control")).is_err());
    }

    #[test]
    fn rejects_wrong_architecture_and_non_executables() {
        let mut header = [0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0];
        assert_eq!(check_mach_header(header).is_ok(), cfg!(target_arch = "x86_64"));
        header[4] = 12;
        assert_eq!(check_mach_header(header).is_ok(), cfg!(target_arch = "aarch64"));
        header[12] = 6;
        assert!(check_mach_header(header).is_err());
    }

    #[test]
    fn metadata_must_bind_the_package_and_full_prerelease_version() -> Result<()> {
        let mut info = serde_json::json!({
            "CFBundleIdentifier": "com.rc.remote-control",
            "CFBundlePackageType": "APPL",
            "CFBundleExecutable": "remote-control",
            "CFBundleShortVersionString": "0.2.0",
            "RCYFullVersion": "0.2.0-rc.10"
        });
        validate_metadata(&serde_json::to_vec(&info)?, "0.2.0-rc.10")?;
        assert!(validate_metadata(&serde_json::to_vec(&info)?, "0.2.0").is_err());
        info["CFBundleIdentifier"] = "com.example.app".into();
        assert!(validate_metadata(&serde_json::to_vec(&info)?, "0.2.0-rc.10").is_err());
        Ok(())
    }

    #[test]
    fn changed_executable_is_rejected_before_replacement() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join(APP);
        fs::create_dir(&target)?;
        let mut update = Prepared::new(target.clone())?;
        let original = update.original;
        let bin = update.dir.path().join(APP).join(EXE);
        fs::create_dir_all(bin.parent().unwrap())?;
        fs::write(&bin, "original")?;
        update.binary_sha = file_sha256(&bin)?;
        fs::write(&bin, "changed")?;
        let err = update.install().unwrap_err();
        assert!(err.to_string().contains("staged executable changed"));
        assert_eq!(identity(&target)?, original);
        assert!(!bin.try_exists()?);
        Ok(())
    }

    #[test]
    fn replacement_during_a_busy_session_cancels_the_pending_update() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join(APP);
        fs::create_dir(&target)?;
        let update = Prepared::new(target.clone())?;
        let staged = update.dir.path().join(APP);
        fs::create_dir(&staged)?;
        fs::rename(&target, temp.path().join("old.app"))?;
        fs::create_dir(&target)?;
        fs::write(target.join("version"), "newer")?;
        assert!(update.replace(|_| panic!("stale update launched")).is_err());
        assert_eq!(fs::read_to_string(target.join("version"))?, "newer");
        assert!(!staged.try_exists()?);
        Ok(())
    }

    #[test]
    fn launch_failure_restores_original_and_cleans_the_staging_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join(APP);
        fs::create_dir(&target)?;
        fs::write(target.join("version"), "old")?;
        for fail in [true, false] {
            let update = Prepared::new(target.clone())?;
            let dir = update.dir.path().to_path_buf();
            fs::create_dir(dir.join(APP))?;
            fs::write(dir.join(APP).join("version"), "new")?;
            let result = update.replace(|app| {
                assert_eq!(fs::read_to_string(app.join("version"))?, "new");
                ensure!(!fail, "simulated launch error");
                Ok(())
            });
            assert_eq!(result.is_err(), fail);
            assert_eq!(fs::read_to_string(target.join("version"))?, if fail { "old" } else { "new" });
            assert!(!dir.try_exists()?);
        }
        Ok(())
    }
}
