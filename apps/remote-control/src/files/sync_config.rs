//! Local opt-in tasks. Loading the file never starts a worker.
use super::{Args, Dir, Gitignore, GitignoreBuilder, default_dir, validate};
use crate::i18n::tr;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) fn path(key: &Path) -> PathBuf {
    crate::store::settings_path(key).with_file_name("rcy-sync.json")
}

fn default_rate() -> u32 {
    8192
}
fn default_concurrency() -> u8 {
    2
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    pub device: String,
    pub local_dir: PathBuf,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote_subdir: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_hidden: bool,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default = "default_rate")]
    pub kib_per_sec: u32,
    #[serde(default = "default_concurrency")]
    pub concurrency: u8,
    #[serde(default)]
    pub scan_interval_secs: u32,
}

impl Default for Task {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: false,
            device: String::new(),
            local_dir: PathBuf::new(),
            remote_subdir: String::new(),
            include_hidden: false,
            excludes: Vec::new(),
            kib_per_sec: default_rate(),
            concurrency: default_concurrency(),
            scan_interval_secs: 0,
        }
    }
}

pub(super) fn filters(root: &Path, excludes: &[String]) -> Result<Gitignore> {
    let mut filters = GitignoreBuilder::new(root);
    for pattern in excludes {
        ensure!(
            !pattern.trim().is_empty() && !pattern.contains(['\0', '\n', '\r']),
            "invalid exclusion"
        );
        filters.add_line(None, pattern)?;
    }
    Ok(filters.build()?)
}

pub(super) fn source(root: &Path) -> Result<String> {
    let name = source_name(root)?;
    Dir::open(root, false).with_context(|| format!("open source {}", root.display()))?;
    Ok(name)
}

pub(super) fn destination(name: String, remote: &str) -> Result<String> {
    if remote.is_empty() {
        return Ok(name);
    }
    ensure!(
        remote.split('/').count() <= 64 && super::resolve(Path::new(""), remote).is_ok(),
        "{}",
        tr(
            "远端子目录必须是合法的相对路径",
            "Remote subfolder must be a valid relative path"
        )
    );
    Ok(remote.to_owned())
}

pub(super) fn inbox(home: &Path, custom: &str, create: bool) -> Result<PathBuf> {
    if custom.is_empty() {
        return Ok(default_dir(home, None, create)?.join("Sync"));
    }
    let root = Path::new(custom);
    ensure!(
        root.is_absolute()
            && root.file_name().is_some()
            && root.components().all(|part| match part {
                std::path::Component::Normal(name) => name.to_str().is_some_and(|n| validate(n).is_ok()),
                std::path::Component::RootDir | std::path::Component::Prefix(_) => true,
                _ => false,
            }),
        "{}",
        tr("同步接收目录无效", "Invalid sync receive folder")
    );
    // Fail closed on unavailable drives or links; never silently move the inbox.
    if create && !root.exists() {
        for ancestor in root.ancestors().skip(1).collect::<Vec<_>>().into_iter().rev() {
            Dir::open(ancestor, true)?;
        }
    }
    Ok(root.to_owned())
}

pub(super) fn check_overlap(source: &Path, inbox: &Path) -> Result<()> {
    let normal = |p: &Path| {
        format!(
            "{}/",
            p.components()
                .collect::<PathBuf>()
                .to_string_lossy()
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_lowercase()
        )
    };
    let (src, dst) = (normal(source), normal(inbox));
    ensure!(
        !src.starts_with(&dst) && !dst.starts_with(&src),
        "{}",
        tr("同步源目录与接收目录重叠", "Source overlaps the sync receive folder")
    );
    Ok(())
}

fn source_name(root: &Path) -> Result<String> {
    ensure!(root.is_absolute(), "absolute source directory required");
    let text = root.to_str().context("source path must be UTF-8")?;
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .context("folder name required")?;
    validate(name)?;
    // Both supported platforms commonly use case-insensitive volumes. Also reject
    // descendants and a source containing our own inbox before it has been created.
    let normal = |s: &str| format!("{}/", s.replace('\\', "/").trim_end_matches('/').to_lowercase());
    let inbox = default_dir(&crate::term_proc::home(false)?, None, false)?.join("Sync");
    let inbox = normal(inbox.to_str().context("invalid inbox path")?);
    let source = normal(text);
    ensure!(
        !source.contains("/downloads/remotecontrol/sync/")
            && !inbox.starts_with(&source)
            && !source.starts_with(&inbox),
        "source overlaps the sync receive directory"
    );
    Ok(name.to_owned())
}

impl Task {
    fn validate_fields(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self.id.len() <= 128
                && self
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "invalid task id"
        );
        ensure!(
            !self.device.trim().is_empty() && !self.device.chars().any(char::is_control),
            "invalid device"
        );
        ensure!((1..=8).contains(&self.concurrency), "concurrency must be 1–8");
        ensure!(
            (64..=1048576).contains(&self.kib_per_sec),
            "rate must be 64–1048576 KiB/s"
        );
        destination(source_name(&self.local_dir)?, &self.remote_subdir)?;
        filters(&self.local_dir, &self.excludes)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_fields()?;
        Dir::open(&self.local_dir, false).with_context(|| format!("open source {}", self.local_dir.display()))?;
        Ok(())
    }

    pub fn args(&self, once: bool) -> Result<Args> {
        self.validate()?;
        ensure!(once || self.enabled, "enable the task before watching");
        Ok(Args {
            device: self.device.clone(),
            folders: vec![self.local_dir.clone()],
            remote_subdir: self.remote_subdir.clone(),
            include_hidden: self.include_hidden,
            watch: !once,
            max_files: 10000,
            kib_per_sec: self.kib_per_sec,
            exclude: self.excludes.clone(),
            concurrency: self.concurrency,
            scan_interval_secs: self.scan_interval_secs,
            max_file_mib: 1024,
        })
    }
}

fn validate_tasks(tasks: &[Task]) -> Result<()> {
    let mut ids = HashSet::new();
    let mut targets = HashSet::new();
    for task in tasks {
        // A temporarily offline drive must not prevent removing its task or
        // stopping a different folder. Check existence per row and at launch.
        task.validate_fields()?;
        ensure!(ids.insert(&task.id), "duplicate task id");
        let name = destination(source_name(&task.local_dir)?, &task.remote_subdir)?.to_lowercase();
        ensure!(
            targets.insert((task.device.trim().to_lowercase(), name)),
            "{}",
            tr(
                "目标目录重复，请指定不同的远端子目录",
                "Duplicate destination. Choose a different remote subfolder"
            )
        );
    }
    Ok(())
}

pub(super) fn load(path: &Path) -> Result<Vec<Task>> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let tasks: Vec<Task> = serde_json::from_slice(&bytes)?;
    validate_tasks(&tasks)?;
    Ok(tasks)
}

pub(super) fn save(path: &Path, tasks: &[Task]) -> Result<()> {
    validate_tasks(tasks)?;
    crate::store::write_atomic(path, &serde_json::to_vec_pretty(tasks)?)
}

#[cfg(all(test, win_mac_desktop))]
mod tests {
    use super::super::tests::TestDir;
    use super::*;

    #[test]
    fn folder_tasks_default_to_disabled_and_round_trip() -> Result<()> {
        let dir = TestDir::new()?;
        let path = dir.0.join("rcy-sync.json");
        let mut task: Task = serde_json::from_value(serde_json::json!({
            "id":"test", "device":"peer", "local_dir":dir.0
        }))?;
        assert!(!task.enabled && !task.include_hidden && task.remote_subdir.is_empty());
        let old = serde_json::to_value(&task)?;
        assert!(old.get("remote_subdir").is_none() && old.get("include_hidden").is_none());
        assert!(task.args(false).is_err());
        assert!(!task.args(true)?.watch);
        assert_eq!(
            (task.concurrency, task.kib_per_sec, task.scan_interval_secs),
            (2, 8192, 0)
        );
        save(&path, &[task.clone()])?;
        assert!(!load(&path)?[0].enabled);
        task.enabled = true;
        assert!(task.args(false)?.watch);
        assert!(save(&path, &[task.clone(), task.clone()]).is_err());
        task.concurrency = 9;
        assert!(task.validate().is_err());
        task.concurrency = 1;
        task.kib_per_sec = 63;
        assert!(task.validate().is_err());
        task.kib_per_sec = 64;
        task.local_dir = dir.0.join("missing");
        assert!(task.validate().is_err());
        Ok(())
    }

    #[test]
    fn custom_targets_are_relative_unique_and_cannot_overlap_the_inbox() -> Result<()> {
        let dir = TestDir::new()?;
        let mut tasks = Vec::new();
        for id in ["first", "second"] {
            let source = dir.0.join(id).join("notes");
            fs::create_dir_all(&source)?;
            tasks.push(Task {
                id: id.to_owned(),
                local_dir: source,
                device: "peer".into(),
                ..Default::default()
            });
        }
        assert!(validate_tasks(&tasks).is_err());
        tasks[1].remote_subdir = "Work/Notes".into();
        tasks[1].include_hidden = true;
        validate_tasks(&tasks)?;
        let path = dir.0.join("tasks.json");
        save(&path, &tasks)?;
        let args = load(&path)?[1].args(true)?;
        assert_eq!(args.remote_subdir, "Work/Notes");
        assert!(args.include_hidden);
        for path in ["../notes", "a/./b", "a//b", r"a\b", "/absolute", "C:/tmp", "foo/NUL"] {
            assert!(destination("default".into(), path).is_err(), "{path}");
        }
        assert_eq!(inbox(&dir.0, "", false)?, dir.0.join("Downloads/RemoteControl/Sync"));
        let custom = dir.0.join("Inbox");
        assert_eq!(inbox(&dir.0, custom.to_str().unwrap(), false)?, custom);
        assert!(inbox(&dir.0, "relative", true).is_err());
        assert!(check_overlap(&dir.0, &custom).is_err());
        assert!(check_overlap(&custom.join("notes"), &custom).is_err());
        assert!(check_overlap(&dir.0.join("Inbox-other"), &custom).is_ok());
        Ok(())
    }

    #[test]
    fn source_rejects_receive_directory_and_descendants() -> Result<()> {
        let dir = TestDir::new()?;
        let inbox = dir.0.join("Downloads/RemoteControl/Sync");
        fs::create_dir_all(inbox.join("subfolder"))?;
        assert!(source(&inbox).is_err());
        assert!(source(&inbox.join("subfolder")).is_err());
        Ok(())
    }
}
