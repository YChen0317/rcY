use super::*;
use crate::update::{
    self,
    github::{self, Candidate, Channel, Prepared},
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    channel: Channel,
    automatic: bool,
    later: Option<(String, u64)>,
}

impl Preferences {
    fn remaining(&self, version: &str, now: u64) -> Option<Duration> {
        let (later, until) = self.later.as_ref()?;
        (version == later && *until > now).then(|| Duration::from_secs((*until - now).min(86400)))
    }

    fn read(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Default)]
enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Arc<Candidate>),
    Downloading {
        release: Arc<Candidate>,
        done: u64,
    },
    Ready(Arc<Candidate>, Prepared),
    #[cfg(target_os = "linux")]
    InstallerOpened(PathBuf),
    Error(String),
}

enum UpdateAction {
    Wait(Option<Duration>),
    Notify(Arc<Candidate>),
    Download(Arc<Candidate>),
    TryInstall,
}

#[derive(Default)]
pub(super) struct SelfUpdate {
    prefs: Preferences,
    path: PathBuf,
    state: Arc<Mutex<UpdatePhase>>,
    notified: bool,
    next_probe: Option<Instant>,
}

impl SelfUpdate {
    fn next_action(&self, phase: &UpdatePhase, visible: bool, now: u64) -> UpdateAction {
        use UpdateAction::*;
        match phase {
            UpdatePhase::Available(release) => {
                if let Some(delay) = self.prefs.remaining(&release.version, now) {
                    Wait(Some(delay))
                } else if self.prefs.automatic {
                    Download(release.clone())
                } else if visible && !self.notified {
                    Notify(release.clone())
                } else {
                    Wait(None)
                }
            }
            UpdatePhase::Ready(..) => TryInstall,
            // Hidden windows skip repaint callbacks. Keep the event loop
            // ticking until the worker has delivered its result.
            UpdatePhase::Checking | UpdatePhase::Downloading { .. } if !visible => Wait(Some(Duration::from_secs(1))),
            _ => Wait(None),
        }
    }

    pub(super) fn new(ctx: &egui::Context, key: &Path) -> Self {
        let mut this = Self { path: crate::store::data_dir(key).join("software-update.json"), ..Self::default() };
        if !backend::PREVIEW {
            match Preferences::read(&this.path) {
                Ok(prefs) => {
                    this.prefs = prefs;
                    this.start_check(ctx);
                }
                Err(e) => this.fail(format!("{e:#}")),
            }
        }
        this
    }

    fn save(&mut self, next: Preferences) -> Result<()> {
        update::write_json_atomic(&self.path, &next)?;
        self.prefs = next;
        self.notified = false;
        Ok(())
    }

    fn fail(&self, msg: String) {
        *self.state.lock().unwrap() = UpdatePhase::Error(msg);
    }

    fn handle_spawn(&self, ctx: &egui::Context, result: std::io::Result<std::thread::JoinHandle<()>>) {
        if let Err(err) = result {
            self.fail(err.to_string());
            ctx.request_repaint();
        }
    }

    // Each request owns a fresh state. Dropping the old state cancels its
    // progress callback, and a late reply can never replace a new channel.
    fn start(
        &mut self,
        ctx: &egui::Context,
        phase: UpdatePhase,
        work: impl FnOnce(std::sync::Weak<Mutex<UpdatePhase>>, &egui::Context) -> Result<UpdatePhase> + Send + 'static,
    ) {
        self.state = Arc::new(Mutex::new(phase));
        self.notified = false;
        self.next_probe = None;
        let state = Arc::downgrade(&self.state);
        let ui = ctx.clone();
        let worker = std::thread::Builder::new().name("software-update".into()).spawn(move || {
            let result = work(state.clone(), &ui);
            if let Some(state) = state.upgrade() {
                *state.lock().unwrap() = result.unwrap_or_else(|e| UpdatePhase::Error(format!("{e:#}")));
                ui.request_repaint();
            }
        });
        self.handle_spawn(ctx, worker);
        ctx.request_repaint();
    }

    fn start_check(&mut self, ctx: &egui::Context) {
        if backend::PREVIEW {
            self.fail(tr("预览版不检查更新", "The preview does not check for updates").into());
            return;
        }
        let channel = self.prefs.channel;
        self.start(ctx, UpdatePhase::Checking, move |_, _| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            Ok(match rt.block_on(github::check(channel))? {
                Some(release) => UpdatePhase::Available(Arc::new(release)),
                None => UpdatePhase::UpToDate,
            })
        });
    }

    fn download(&mut self, ctx: &egui::Context, release: Arc<Candidate>) {
        let dir = self.path.with_file_name("updates");
        self.start(ctx, UpdatePhase::Downloading { release: release.clone(), done: 0 }, move |state, ctx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            let mut last = Instant::now();
            let file = rt.block_on(github::download(&release, &dir, |bytes| {
                let state = state.upgrade().context("cancelled")?;
                if let UpdatePhase::Downloading { done, .. } = &mut *state.lock().unwrap() {
                    *done = bytes;
                }
                if last.elapsed() >= Duration::from_millis(100) {
                    ctx.request_repaint();
                    last = Instant::now();
                }
                Ok(())
            }))?;
            Ok(UpdatePhase::Ready(release, file))
        });
    }

    fn later(&mut self, release: Arc<Candidate>) -> Result<()> {
        let later = Some((release.version.clone(), update::now_unix() + 86400));
        self.save(Preferences { later, ..self.prefs.clone() })?;
        self.state = Arc::new(Mutex::new(UpdatePhase::Available(release)));
        Ok(())
    }

    fn show(&mut self, ui: &mut egui::Ui) -> Result<()> {
        let releases = format!("{}/releases", update::GITHUB_URL);
        let mut open = false;
        set_head_with(ui, tr("软件更新", "Software Update"), None, 0.0, |ui| {
            open = set_head_link(ui, "GitHub Releases", &releases).clicked();
        });
        if open {
            crate::doctor::open_shell_target(&releases)?;
        }
        let mut next = self.prefs.clone();
        let mut check = false;
        let mut install = None;
        let mut later = None;
        let shared = self.state.clone();
        let phase = shared.lock().unwrap();
        let status = match &*phase {
            UpdatePhase::Idle => tr("启动时检查更新", "Check on startup").into(),
            UpdatePhase::Checking => tr("正在检查更新…", "Checking for updates…").into(),
            UpdatePhase::UpToDate => tr("当前通道没有更高版本", "No newer version on this channel").into(),
            UpdatePhase::Available(r) => format!("{} v{}", tr("可用版本", "Available"), r.version),
            UpdatePhase::Downloading { release, done } => format!(
                "{} v{} · {}%",
                tr("正在下载", "Downloading"),
                release.version,
                done * 100 / release.size.max(1)
            ),
            UpdatePhase::Ready(r, _) => format!(
                "v{} · {}",
                r.version,
                tr("已校验，等待会话和传输结束", "Verified · waiting for sessions and transfers")
            ),
            #[cfg(target_os = "linux")]
            UpdatePhase::InstallerOpened(_) => tr("请在系统安装器中完成更新", "Finish in the system installer").into(),
            UpdatePhase::Error(_) => tr("更新失败", "Update failed").into(),
        };
        group(ui, |ui| {
            Item::new(Lead::Icon(ic::INFO), &format!("rcY v{}", update::APP_VERSION)).desc(&status).first(true).show(
                ui,
                |ui| {
                    let busy = matches!(
                        *phase,
                        UpdatePhase::Checking | UpdatePhase::Downloading { .. } | UpdatePhase::Ready(..)
                    );
                    let label = if matches!(*phase, UpdatePhase::Error(_)) {
                        tr("重试", "Retry")
                    } else {
                        tr("检查更新", "Check for Updates")
                    };
                    check = Btn::new(label).enabled(!busy).show(ui).clicked();
                },
            );
            Item::new(Lead::Icon(ic::GLOBE), tr("更新通道", "Channel"))
                .desc(if next.channel == Channel::Stable {
                    tr("仅正式版", "Stable releases only")
                } else {
                    tr("正式版和预发布版", "Stable and pre-release versions")
                })
                .right_width(214.0)
                .show(ui, |ui| {
                    if let Some(i) =
                        set_seg(ui, &["Stable", "Pre-release"], (next.channel == Channel::PreRelease) as usize)
                    {
                        next.channel = [Channel::Stable, Channel::PreRelease][i];
                    }
                });
            Item::new(Lead::Icon(ic::REFRESH), tr("自动更新", "Automatic updates"))
                .desc(tr("自动下载，在空闲时安装", "Download automatically and install when idle"))
                .show(ui, |ui| {
                    switch(ui, &mut next.automatic, true, "auto-update");
                });
            let release = match &*phase {
                UpdatePhase::Available(r) | UpdatePhase::Ready(r, _) | UpdatePhase::Downloading { release: r, .. } => {
                    Some(r)
                }
                _ => None,
            };
            if let Some(r) = release {
                Frame::NONE.inner_margin(Margin::symmetric(18, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if !r.notes.trim().is_empty() {
                        egui::ScrollArea::vertical().max_height(155.0).id_salt(("release-notes", &r.version)).show(
                            ui,
                            |ui| {
                                ui.label(RichText::new(r.notes.trim()).font(font(13.0)).color(pal().text2));
                            },
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        if matches!(*phase, UpdatePhase::Available(_))
                            && Btn::new(tr("立即更新", "Update Now")).look(Look::Primary).show(ui).clicked()
                        {
                            install = Some(r.clone());
                        }
                        if matches!(*phase, UpdatePhase::Available(_))
                            && self.prefs.remaining(&r.version, update::now_unix()).is_some()
                        {
                            ui.label(tr("已推迟提醒", "Reminder postponed"));
                        } else if Btn::new(tr("稍后提醒", "Remind Me Later")).show(ui).clicked() {
                            later = Some(r.clone());
                        }
                    });
                });
            }
            #[cfg(target_os = "linux")]
            if let UpdatePhase::InstallerOpened(path) = &*phase {
                Frame::NONE.inner_margin(Margin::symmetric(18, 10)).show(ui, |ui| {
                    ui.label(path.display().to_string());
                });
            }
            if let UpdatePhase::Error(msg) = &*phase {
                Frame::NONE.inner_margin(Margin::symmetric(18, 10)).show(ui, |ui| {
                    ui.label(RichText::new(msg).font(font(12.0)).color(pal().text2));
                });
            }
        });
        drop(phase);
        if next.channel != self.prefs.channel || next.automatic != self.prefs.automatic {
            self.save(next)?;
            check = true;
        }
        if check {
            self.start_check(ui.ctx());
        } else if let Some(release) = install {
            self.download(ui.ctx(), release);
        } else if let Some(release) = later {
            self.later(release)?;
        }
        Ok(())
    }
}

impl App {
    pub(super) fn software_update(&mut self, ui: &mut egui::Ui) {
        if let Err(e) = self.self_update.show(ui) {
            self.toast(Tone::Err, format!("{e:#}"));
        }
    }

    pub(super) fn poll_update(&mut self, ctx: &egui::Context, snap: &Snap, visible: bool) -> Option<Duration> {
        let updater = &mut self.self_update;
        let shared = updater.state.clone();
        let mut phase = shared.lock().unwrap();
        match updater.next_action(&phase, visible, update::now_unix()) {
            UpdateAction::Wait(delay) => return delay,
            UpdateAction::Download(release) => {
                updater.download(ctx, release);
                return (!visible).then_some(Duration::from_secs(1));
            }
            UpdateAction::Notify(release) => {
                updater.notified = true;
                self.toast(
                    Tone::Info,
                    format!("rcY v{} · {}", release.version, tr("可在设置中更新", "Update available in Settings")),
                );
                return None;
            }
            UpdateAction::TryInstall => {}
        }
        if let Some(next) = updater.next_probe
            && next > Instant::now()
        {
            return Some(next.saturating_duration_since(Instant::now()));
        }
        let retry = Duration::from_secs(2);
        updater.next_probe = Some(Instant::now() + retry);
        if snap.me.is_empty()
            || self.theme_save_due.is_some()
            || snap.hosting.is_some()
            || snap.asking.is_some()
            || snap.files_active
            || !self.b.sessions().is_empty()
            || self.b.busy().is_some()
            || self.b.trouble().is_some()
            || self.b.transferring()
        {
            return Some(retry);
        }
        #[cfg(win_mac_desktop)]
        if crate::rcy::scenes_busy() {
            return Some(retry);
        }
        let outcome = self.b.when_idle(|_service| {
            let UpdatePhase::Ready(release, package) = std::mem::take(&mut *phase) else { unreachable!() };
            drop(phase);
            #[cfg(target_os = "linux")]
            {
                updater.start(ctx, UpdatePhase::Checking, move |_, _| {
                    package.install(&release).map(UpdatePhase::InstallerOpened)
                });
                Ok(())
            }
            #[cfg(win_mac_desktop)]
            package.install(&release, _service)
        });
        match outcome {
            Ok(false) => return Some(retry),
            Err(e) => updater.fail(format!("{e:#}")),
            Ok(true) => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_lobby_keeps_workers_running_and_honors_snooze_without_consuming_notifications() {
        use UpdateAction::*;
        let mut update = SelfUpdate::default();
        let release = Arc::new(github::sample());
        let available = UpdatePhase::Available(release.clone());
        for phase in [UpdatePhase::Checking, UpdatePhase::Downloading { release, done: 1 }] {
            assert!(matches!(update.next_action(&phase, false, 100), Wait(Some(_))));
        }
        assert!(matches!(update.next_action(&available, false, 100), Wait(None)));
        assert!(matches!(update.next_action(&available, true, 100), Notify(_)));
        update.prefs.automatic = true;
        update.prefs.later = Some(("2.0.0".into(), 120));
        assert!(matches!(update.next_action(&available, false, 100), Wait(Some(d)) if d.as_secs() == 20));
        assert!(matches!(update.next_action(&available, false, 120), Download(_)));
    }

    #[test]
    fn failed_update_worker_spawn_leaves_both_busy_phases() {
        let update = SelfUpdate::default();
        let ctx = egui::Context::default();
        for phase in [UpdatePhase::Checking, UpdatePhase::Downloading { release: Arc::new(github::sample()), done: 0 }]
        {
            *update.state.lock().unwrap() = phase;
            update.handle_spawn(&ctx, Err(std::io::Error::other("spawn failed")));
            assert!(matches!(&*update.state.lock().unwrap(), UpdatePhase::Error(msg) if msg == "spawn failed"));
        }
    }

    #[test]
    fn settings_survive_launch_and_reminders_only_snooze_one_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("software-update.json");
        let defaults = Preferences::read(&path)?;
        assert_eq!(defaults.channel, Channel::Stable);
        assert!(!defaults.automatic);
        let mut updater = SelfUpdate { path: path.clone(), ..SelfUpdate::default() };
        updater.save(Preferences { channel: Channel::PreRelease, automatic: true, later: None })?;
        updater.later(Arc::new(github::sample()))?;
        let read = Preferences::read(&path)?;
        assert!(read.automatic);
        assert_eq!(read.channel, Channel::PreRelease);
        let now = update::now_unix();
        assert!(read.remaining("2.0.0", now).is_some());
        assert!(read.remaining("2.0.1", now).is_none());
        assert!(read.remaining("2.0.0", now + 86400).is_none());
        Ok(())
    }

    #[test]
    fn channel_change_discards_slow_worker() {
        let mut updater = SelfUpdate::default();
        let previous = updater.state.clone();
        let ctx = egui::Context::default();
        updater.start(&ctx, UpdatePhase::Checking, |_, _| Ok(UpdatePhase::UpToDate));
        *previous.lock().unwrap() = UpdatePhase::Available(Arc::new(github::sample()));
        assert!(matches!(*updater.state.lock().unwrap(), UpdatePhase::Checking | UpdatePhase::UpToDate));
    }

    #[test]
    fn settings_render_notes_and_click_remind_later() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        setup(&ctx);
        let mut updater = SelfUpdate { path: dir.path().join("software-update.json"), ..SelfUpdate::default() };
        *updater.state.lock().unwrap() = UpdatePhase::Available(Arc::new(github::sample()));
        let mut frame = |events| {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.set_width(520.0);
                updater.show(ui).unwrap();
            })
        };
        let output = frame(vec![]);
        let position = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        position("Release notes for the new version");
        position("Pre-release");
        let pos = position(tr("稍后提醒", "Remind Me Later"));
        for pressed in [true, false] {
            let _ = frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                },
            ]);
        }
        assert!(Preferences::read(&updater.path)?.remaining("2.0.0", update::now_unix()).is_some());
        Ok(())
    }
}
