use super::*;

#[derive(Default)]
pub(super) struct Queue {
    items: Vec<Transfer>,
    paused: bool,
}

enum State {
    Queued(Action),
    Running(Job),
    Done,
    Failed(String),
    Cancelled,
}

impl State {
    // A peer error can occupy a full protocol frame. Bound each history entry.
    fn failed(error: anyhow::Error) -> Self {
        let mut text = format!("{error:#}");
        if text.len() > 4096 {
            text.truncate(text.floor_char_boundary(4096));
            text.push('…');
        }
        Self::Failed(text)
    }

    fn finished(&self) -> bool {
        matches!(self, Self::Done | Self::Failed(_) | Self::Cancelled)
    }

    fn cancel(&mut self) {
        match self {
            Self::Running(job) => job.cancel(),
            Self::Queued(_) => *self = Self::Cancelled,
            _ => {}
        }
    }
}

struct Transfer {
    from: Side,
    name: String,
    source: String,
    destination: String,
    remote_dir: String,
    extended: bool,
    size: Option<u64>,
    state: State,
}

impl Queue {
    pub(super) fn send(&mut self, entry: Entry, local: &Pane, remote: &Pane, from: Side) {
        let name = entry.name.clone();
        let size = (!entry.directory).then_some(entry.size);
        let (action, source, destination) = match from {
            Side::Local => {
                let path = Path::new(&local.dir).join(&name);
                let source = path.display().to_string();
                (Action::Upload(path), source, remote.dir.clone())
            }
            Side::Remote => {
                let source = child(&remote.dir, &name).expect("validated listing");
                (
                    Action::Download(entry, PathBuf::from(&local.dir)),
                    source,
                    local.dir.clone(),
                )
            }
        };
        self.items.push(Transfer {
            from,
            name,
            source,
            destination,
            size,
            remote_dir: remote.dir.clone(),
            extended: remote.extended(),
            state: State::Queued(action),
        });
    }

    pub(super) fn upload(&mut self, paths: Vec<PathBuf>, remote: &Pane) {
        for path in paths {
            self.items.push(Transfer {
                from: Side::Local,
                name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                source: path.display().to_string(),
                destination: remote.dir.clone(),
                remote_dir: remote.dir.clone(),
                extended: remote.extended(),
                size: None,
                state: State::Queued(Action::Upload(path)),
            });
        }
    }

    pub(super) fn idle(&self) -> bool {
        !self.items.iter().any(|item| {
            matches!(item.state, State::Running(_)) || !self.paused && matches!(item.state, State::Queued(_))
        })
    }

    pub(super) fn close(&mut self) {
        // Allow the worker to drop an unpublished .rcpart before the process exits.
        for item in &mut self.items {
            if let State::Running(job) = &mut item.state {
                job.cancel();
                let _ = job.result.recv_timeout(Duration::from_millis(250));
            }
        }
    }

    pub(super) fn update(&mut self, ctx: &egui::Context, worker: &Worker, local: &mut Pane, remote: &mut Pane) {
        if let Some(item) = self.items.iter_mut().find(|t| matches!(t.state, State::Running(_))) {
            let State::Running(job) = &item.state else {
                unreachable!()
            };
            let Some(result) = job.poll() else {
                ctx.request_repaint_after(Duration::from_millis(150));
                return;
            };
            let destination = if item.from == Side::Local { remote } else { local };
            if destination.dir == item.destination {
                destination.dirty = true;
            }
            let total = job.progress.total.load(Relaxed);
            if total > 0 {
                item.size = Some(total);
            }
            item.state = match result {
                Ok(Response::Transferred(saved)) => {
                    item.destination = saved;
                    item.size = Some(job.progress.bytes.load(Relaxed));
                    State::Done
                }
                Ok(_) => unreachable!(),
                Err(_) if job.cancel.is_none() => State::Cancelled,
                Err(e) => State::failed(e),
            };
        }
        // Each item gets its own grant and file stream. Pause at the stream
        // boundary so neither peer has to keep an idle transfer alive.
        if self.paused || worker.bridge.closed() {
            return;
        }
        if let Some(item) = self.items.iter_mut().find(|t| matches!(t.state, State::Queued(_))) {
            let State::Queued(action) = std::mem::replace(&mut item.state, State::Cancelled) else {
                unreachable!()
            };
            item.state = match worker.start(ctx, Side::Remote, &item.remote_dir, item.extended, action) {
                Ok(job) => State::Running(job),
                Err(e) => State::failed(e),
            };
            ctx.request_repaint();
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        card(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6., 4.);
            let active = self.items.iter().any(|t| !t.state.finished());
            let done = self.items.iter().filter(|t| matches!(t.state, State::Done)).count();
            let finished = self.items.iter().any(|t| t.state.finished());
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("传输列表", "Transfers")).font(bold(16.)));
                ui.label(RichText::new(format!("{done} / {}", self.items.len())).color(pal().text2))
                    .on_hover_text(tr("已完成 / 全部", "Completed / total"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Btn::new(tr("清除已结束", "Clear finished"))
                        .height(28.)
                        .enabled(finished)
                        .show(ui)
                        .clicked()
                    {
                        self.items.retain(|t| !t.state.finished());
                        if self.items.is_empty() {
                            self.paused = false;
                        }
                    }
                    if Btn::new(tr("全部取消", "Cancel all"))
                        .height(28.)
                        .enabled(active)
                        .show(ui)
                        .clicked()
                    {
                        for item in &mut self.items {
                            item.state.cancel();
                        }
                        self.paused = false;
                    }
                    let label = if self.paused {
                        tr("继续队列", "Resume queue")
                    } else {
                        tr("暂停队列", "Pause queue")
                    };
                    if Btn::new(label)
                        .height(28.)
                        .enabled(active || self.paused)
                        .show(ui)
                        .on_hover_text(tr("当前项传完后暂停", "Pause after the current item"))
                        .clicked()
                    {
                        self.paused = !self.paused;
                    }
                });
            });
            if self.items.is_empty() {
                ui.add_space((ui.available_height() * 0.4).max(0.));
                ui.vertical_centered(|ui| {
                    ui.weak(tr(
                        "勾选文件或文件夹后点发送，也可拖到右侧上传",
                        "Select items and click Send, or drop files on the remote pane to upload.",
                    ));
                });
                return;
            }
            ui.separator();
            let width = ui.available_width();
            let name = width * 0.23;
            let status = (width * 0.19).min(200.);
            let size = (width * 0.12).min(110.);
            let path = (width - name - status - size - 74.) / 2.;
            ui.horizontal(|ui| {
                for (title, w) in [
                    (tr("名称", "Name"), name),
                    (tr("状态", "Status"), status),
                    (tr("大小", "Size"), size),
                    (tr("发送路径", "Source"), path),
                    (tr("接收路径", "Destination"), path),
                ] {
                    cell(ui, title, w, pal().text2);
                }
            });
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("jobs")
                .min_scrolled_height(26.)
                .auto_shrink([false, false])
                .show_rows(ui, 28., self.items.len(), |ui, range| {
                    for index in range {
                        let item = &mut self.items[index];
                        ui.horizontal(|ui| {
                            cell(ui, &item.name, name, pal().text);
                            let mut bytes = item.size;
                            match &item.state {
                                State::Queued(_) => {
                                    let label = if self.paused {
                                        tr("已暂停", "Paused")
                                    } else {
                                        tr("排队中", "Queued")
                                    };
                                    cell(ui, label, status, pal().text2);
                                }
                                State::Running(job) => {
                                    let total = job.progress.total.load(Relaxed);
                                    let sent = job.progress.bytes.load(Relaxed);
                                    if job.cancel.is_none() {
                                        cell(ui, tr("正在取消", "Cancelling"), status, pal().text2);
                                    } else if total > 0 {
                                        bytes = Some(total);
                                        let fraction = (sent as f64 / total as f64).min(1.);
                                        ui.scope(|ui| {
                                            ui.visuals_mut().extreme_bg_color = w_accent_tint2();
                                            ui.add(
                                                egui::ProgressBar::new(fraction as f32)
                                                    .fill(pal().btn_primary)
                                                    .desired_height(6.)
                                                    .desired_width(status - 48.),
                                            );
                                            let percent = format!("{}%", (fraction * 100.) as u32);
                                            cell(ui, &percent, 42., w_accent_text());
                                        })
                                        .response
                                        .on_hover_text(format!(
                                            "{} / {}",
                                            protocol::size_text(sent),
                                            protocol::size_text(total)
                                        ));
                                    } else {
                                        let text = format!("{} {}", tr("传输中", "Sending"), protocol::size_text(sent));
                                        cell(ui, &text, status, pal().accent_text);
                                    }
                                }
                                State::Done => {
                                    cell(ui, tr("已发送", "Sent"), status, pal().green);
                                }
                                State::Cancelled => {
                                    cell(ui, tr("已取消", "Cancelled"), status, pal().text2);
                                }
                                State::Failed(err) => {
                                    let text = format!(
                                        "{} · {}",
                                        tr("失败", "Failed"),
                                        err.chars().take(200).collect::<String>()
                                    );
                                    cell(ui, &text, status, pal().danger)
                                        .interact(Sense::click())
                                        .context_menu(|ui| {
                                            ui.set_width(160.);
                                            if menu_item(
                                                ui,
                                                Some(ic::COPY),
                                                tr("复制详情", "Copy details"),
                                                None,
                                                false,
                                                false,
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().copy_text(err.clone());
                                                ui.close();
                                            }
                                        });
                                }
                            }
                            let text = bytes.map(protocol::size_text).unwrap_or_else(|| "–".into());
                            cell(ui, &text, size, pal().text2);
                            let to = if item.from == Side::Local {
                                Side::Remote
                            } else {
                                Side::Local
                            };
                            cell(
                                ui,
                                &format!("{}  {}", item.from.label(), item.source),
                                path,
                                pal().text2,
                            );
                            cell(ui, &format!("{}  {}", to.label(), item.destination), path, pal().text2);
                            if item.state.finished() {
                                if icon_button(ui, ic::DEL, 28., 16., tr("移除记录", "Remove record"), false).clicked()
                                {
                                    remove = Some(index);
                                }
                            } else if icon_button(ui, ic::ERR, 28., 16., tr("取消传输", "Cancel transfer"), true)
                                .clicked()
                            {
                                item.state.cancel();
                            }
                        });
                    }
                });
            if let Some(index) = remove {
                self.items.remove(index);
            }
            if self.paused && self.items.iter().all(|t| t.state.finished()) {
                self.paused = false;
            }
            if !self.idle() {
                ui.ctx().request_repaint_after(Duration::from_millis(150));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::host::LobbyApp;
    use super::*;

    #[test]
    fn long_peer_errors_are_bounded_at_character_boundaries() {
        let State::Failed(text) = State::failed(anyhow::anyhow!("{}", "错".repeat(8192))) else {
            unreachable!()
        };
        assert!(text.len() <= 4099);
        assert!(text.ends_with('…'));
    }

    fn entry() -> Entry {
        Entry {
            name: "note.txt".into(),
            directory: false,
            size: 6,
            modified: 0,
        }
    }

    #[test]
    fn queue_keeps_both_original_paths_when_panes_change_and_can_cancel_before_dispatch() {
        let mut local = Pane::new(Side::Local, "host".into());
        local.dir = "inbox".into();
        let mut remote = Pane::new(Side::Remote, "peer".into());
        remote.dir = "~/Work".into();
        let mut queue = Queue::default();
        queue.send(entry(), &local, &remote, Side::Local);
        queue.send(entry(), &local, &remote, Side::Remote);
        local.dir = "other".into();
        remote.dir = "~/elsewhere".into();
        let up = &queue.items[0];
        assert_eq!(up.remote_dir, "~/Work");
        assert!(
            matches!(&up.state, State::Queued(Action::Upload(path)) if *path == Path::new("inbox").join("note.txt"))
        );
        let down = &queue.items[1];
        assert_eq!(down.source, "~/Work/note.txt");
        assert!(matches!(&down.state, State::Queued(Action::Download(_, path)) if path == Path::new("inbox")));
        queue.paused = true;
        assert!(queue.idle());
        queue.items[0].state.cancel();
        queue.paused = false;
        assert!(!queue.idle());
        queue.items[1].state.cancel();
        assert!(queue.idle());
        assert!(queue.items.iter().all(|t| matches!(t.state, State::Cancelled)));
    }

    #[test]
    fn minimized_window_dispatches_the_next_transfer_without_drawing() {
        let (bridge, requests, _guard) = Bridge::channel();
        let ctx = egui::Context::default();
        let mut browser = Browser::new(
            bridge,
            iroh::SecretKey::generate().public(),
            "peer",
            Path::new("device.key"),
        );
        assert_eq!(browser.background_tick(&ctx), None);
        browser.queue.upload(vec!["one.txt".into(), "two.txt".into()], &browser.remote);
        browser.queue.paused = true;
        assert_eq!(browser.background_tick(&ctx), None);
        assert!(requests.try_recv().is_err());
        browser.queue.paused = false;
        let (tx, result) = std::sync::mpsc::channel();
        let (cancel, _pending) = oneshot::channel();
        browser.queue.items[0].state = State::Running(Job {
            result,
            progress: Arc::new(Progress::default()),
            cancel: Some(cancel),
        });
        assert!(browser.background_tick(&ctx).is_some());
        tx.send(Ok(Response::Transferred("~/one.txt".into()))).unwrap();
        assert!(browser.background_tick(&ctx).is_some());
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(browser.queue.items[0].state, State::Done));
        assert!(matches!(browser.queue.items[1].state, State::Running(_)));
        browser.on_close(&ctx);
        assert_eq!(browser.background_tick(&ctx), None);
        browser.on_exit();
        assert!(request.is_closed());
    }

    #[test]
    fn pause_stops_dispatch_and_completed_rows_keep_the_actual_collision_name() {
        let (bridge, requests, _guard) = Bridge::channel();
        let worker = Worker {
            bridge,
            peer: iroh::SecretKey::generate().public(),
            key: "device.key".into(),
        };
        let ctx = egui::Context::default();
        let mut local = Pane::new(Side::Local, "host".into());
        let mut remote = Pane::new(Side::Remote, "peer".into());
        let mut queue = Queue::default();
        queue.upload(vec!["note.txt".into(), "second.txt".into()], &remote);
        let (tx, result) = std::sync::mpsc::channel();
        let (cancel, _pending) = oneshot::channel();
        let progress = Arc::new(Progress::default());
        progress.bytes.store(6, Relaxed);
        queue.items[0].state = State::Running(Job {
            result,
            progress,
            cancel: Some(cancel),
        });
        queue.paused = true;
        tx.send(Ok(Response::Transferred("~/note (1).txt".into()))).unwrap();
        queue.update(&ctx, &worker, &mut local, &mut remote);
        assert!(remote.dirty);
        assert!(!local.dirty);
        assert!(matches!(queue.items[0].state, State::Done));
        assert_eq!(queue.items[0].size, Some(6));
        assert_eq!(queue.items[0].destination, "~/note (1).txt");
        assert!(matches!(queue.items[1].state, State::Queued(_)));
        assert!(requests.try_recv().is_err());
        queue.paused = false;
        queue.update(&ctx, &worker, &mut local, &mut remote);
        let request = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(queue.items[1].state, State::Running(_)));
        queue.close();
        assert!(request.is_closed());
    }
}
