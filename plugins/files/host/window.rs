//! Standalone dual-pane file browser. Directory scans and file transfers run
//! independently of the UI thread and of the lobby and viewer event loops.
use super::super::browser_bridge::Bridge;
use super::*;
use crate::{
    files::browser::{Action, Entry, Listing, Progress, Request, Response, child, natural_cmp},
    term::protocol,
};
use anyhow::{Result, bail};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, TryRecvError},
    },
};
use tokio::sync::oneshot;

#[path = "pane.rs"]
mod pane;
#[path = "transfers.rs"]
mod transfers;
use pane::Pane;
use transfers::Queue;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
enum Side {
    Local,
    Remote,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Self::Local => tr("本机", "Local"),
            Self::Remote => tr("远端", "Remote"),
        }
    }
}

struct Worker {
    bridge: Bridge,
    peer: EndpointId,
    key: PathBuf,
}

struct Job {
    result: Receiver<Result<Response>>,
    progress: Arc<Progress>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Worker {
    fn start(&self, ctx: &egui::Context, side: Side, dir: &str, extended: bool, action: Action) -> Result<Job> {
        let (tx, result) = std::sync::mpsc::channel();
        let (cancel, cancelled) = oneshot::channel();
        let (peer, dir, key) = (self.peer, dir.to_owned(), self.key.clone());
        let progress = Arc::new(Progress::default());
        let updates = progress.clone();
        let mut access = self.bridge.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("browser-transfer".into())
            .spawn(move || {
                let run = || -> Result<Response> {
                    if side == Side::Local {
                        return action.run_local(dir, &key);
                    }
                    let proxy = access.clone();
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(async {
                            tokio::select! {
                                biased;
                                _ = cancelled => bail!("cancelled"),
                                _ = access.revoked() => bail!("access revoked"),
                                response = async {
                                    let proxy = proxy.proxy().await?;
                                    action.run(&proxy, peer, dir, extended, updates).await
                                } => response,
                            }
                        })
                };
                if tx.send(run()).is_ok() {
                    ctx.request_repaint();
                }
            })?;
        Ok(Job {
            result,
            progress,
            cancel: Some(cancel),
        })
    }
}

impl Job {
    fn poll(&self) -> Option<Result<Response>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(tr("任务中断", "Task interrupted")))),
        }
    }

    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

struct Browser {
    worker: Worker,
    closed: bool,
    local: Pane,
    remote: Pane,
    queue: Queue,
    queue_idle: bool,
    picker: Option<card_files::PickResult>,
}

impl Browser {
    fn new(bridge: Bridge, peer: EndpointId, name: &str, key: &Path) -> Self {
        let local = crate::store::Settings::load_read_only(&crate::store::settings_path(key))
            .unwrap_or_default()
            .shown_name();
        Self {
            worker: Worker {
                bridge,
                peer,
                key: key.to_owned(),
            },
            closed: false,
            local: Pane::new(Side::Local, local),
            remote: Pane::new(
                Side::Remote,
                if name.is_empty() {
                    peer.fmt_short().to_string()
                } else {
                    name.to_owned()
                },
            ),
            queue: Queue::default(),
            queue_idle: true,
            picker: None,
        }
    }

    fn update_jobs(&mut self, ctx: &egui::Context) {
        self.local.update();
        self.remote.update();
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    self.picker = None;
                    match result {
                        Ok(Ok(paths)) => self.queue.upload(paths, &self.remote),
                        Ok(Err(e)) => self.remote.error(e),
                        Err(_) => self.remote.error(anyhow::anyhow!(tr("选择中断", "Picker interrupted"))),
                    }
                }
            }
        }

        self.queue.update(ctx, &self.worker, &mut self.local, &mut self.remote);
        self.queue_idle = self.queue.idle();
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.update_jobs(ctx);
        // Coalesce destination refreshes for batches. A user may have
        // navigated elsewhere while the copy was in flight.
        if self.queue_idle {
            for pane in [&mut self.local, &mut self.remote] {
                if pane.can_refresh() {
                    pane.dirty = false;
                    pane.start(ctx, &self.worker, Action::List(pane.dir.clone()));
                }
            }
        }
    }

    fn content(&mut self, ui: &mut egui::Ui) {
        let bounds = ui.available_rect_before_wrap();
        let gap = 12.;
        let queue_height = (bounds.height() * 0.32).clamp(146., 320.);
        let (top, bottom) = bounds.split_top_bottom_at_y(bounds.bottom() - queue_height);
        let (mut left, mut right) = top.split_left_right_at_x(top.center().x);
        left.max -= vec2(gap / 2., gap);
        right.min.x += gap / 2.;
        right.max.y -= gap;

        let mut section = |id, rect: Rect| {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(id)
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            child.shrink_clip_rect(rect.expand(gap / 2.));
            child.spacing_mut().item_spacing = vec2(6., 6.);
            child
        };

        let ready = self.local.ready() && self.remote.ready() && self.picker.is_none();
        let mut local = section("local", left);
        let mut remote = section("remote", right);
        let mut queue = section("transfers", bottom);
        let send = self.local.header(&mut local, ready, None);
        let fetch = self.remote.header(&mut remote, ready, Some(self.worker.peer));
        if send {
            for entry in self.local.take_selection() {
                self.queue.send(entry, &self.local, &self.remote, Side::Local);
            }
        }
        if fetch {
            for entry in self.remote.take_selection() {
                self.queue.send(entry, &self.local, &self.remote, Side::Remote);
            }
        }
        self.local.show(&mut local, &self.worker, None);
        // The native picker targets the folder visible when it opened.
        remote.add_enabled_ui(self.picker.is_none(), |ui| {
            self.remote.show(ui, &self.worker, Some(&mut self.picker));
        });
        if self.remote.ready() && self.picker.is_none() {
            self.queue.upload(card_files::take_drop(ui, right), &self.remote);
        }
        self.queue.show(&mut queue);
    }
}

pub(crate) fn run_browser(key: PathBuf, peer: EndpointId, name: String) -> Result<()> {
    i18n::init_from_key(&key);
    theme::init_from_key(&key);
    let repaint = Arc::new(std::sync::OnceLock::<egui::Context>::new());
    let window = repaint.clone();
    let bridge = Bridge::start(move || {
        if let Some(ctx) = window.get() {
            ctx.request_repaint();
        }
    })?;
    host::run(
        host::Config {
            title: tr("文件传输 · Remote Control", "File transfer · Remote Control"),
            inner_size: [1160., 740.],
            min_inner_size: [720., 520.],
            hidden: false,
        },
        move |ctx, _| {
            setup(ctx);
            let _ = repaint.set(ctx.clone());
            let mut browser = Browser::new(bridge, peer, &name, &key);
            browser.local.start(ctx, &browser.worker, Action::List(String::new()));
            browser.remote.start(ctx, &browser.worker, Action::List("~".into()));
            browser
        },
    )
}

impl host::LobbyApp for Browser {
    #[cfg(target_os = "macos")]
    const IS_LOBBY: bool = false;
    fn clear_color(&self) -> [f32; 4] {
        window_color()
    }
    fn bg_ambient(&self) -> host::BgAmbient {
        // Background-only frames reuse the most recent UI state.
        window_background(|| self.queue_idle)
    }
    fn on_focus_lost(&mut self) {}
    fn exit_requested(&self) -> bool {
        self.closed || self.worker.bridge.closed()
    }
    fn background_tick(&mut self, ctx: &egui::Context) -> Option<Duration> {
        // Minimized windows receive no UI frames. Keep dispatching queued
        // transfers, leaving directory refreshes for the next visible frame.
        if self.exit_requested() || (self.picker.is_none() && self.queue.idle()) {
            return None;
        }
        self.update_jobs(ctx);
        (!self.queue_idle || self.picker.is_some()).then_some(Duration::from_millis(150))
    }
    fn on_close(&mut self, _ctx: &egui::Context) {
        self.closed = true;
    }
    fn on_exit(&mut self) {
        self.local.job = None;
        if let Some(mut job) = self.remote.job.take() {
            job.cancel();
            let _ = job.result.recv_timeout(Duration::from_millis(250));
        }
        self.queue.close();
    }
    fn ui(&mut self, ui: &mut egui::Ui) {
        if self.exit_requested() {
            return;
        }
        // Apply the lobby snapshot on the UI thread, between frames. The
        // macOS host already sampled the background for this frame.
        let mut changed = false;
        if let Some((mode, axes)) = self.worker.bridge.take_appearance() {
            if theme::set_pref(mode) {
                host::refresh_frame();
                changed = true;
            }
            changed |= theme::set_axes(axes);
        }
        let mode = if theme::light() {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        };
        if changed || ui.ctx().theme() != mode {
            apply_theme(ui.ctx());
            ui.ctx().request_repaint();
        }
        self.update(ui.ctx());
        egui::Panel::top("chrome-title")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(host::CAPTION_H)
            .frame(Frame::NONE)
            .show(ui, chrome_titlebar);
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::symmetric(16, 10)))
            .show(ui, |ui| self.content(ui));
    }
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    group(ui, |ui| {
        Frame::NONE.inner_margin(11).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.shrink_clip_rect(ui.max_rect().expand(4.));
            add(ui);
        });
    });
}

/// Fixed-width cells share a baseline and never expand into another column.
fn cell(ui: &mut egui::Ui, text: &str, width: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 26.), Sense::hover());
    let label = one_line(ui, text, font(13.), color, width - 2.);
    let at = pos2(rect.left(), rect.center().y - label.size().y / 2.);
    ui.painter().galley(at, label, color);
    response.on_hover_text(text)
}
