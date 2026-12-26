use super::*;
use std::collections::BTreeSet;

#[derive(Copy, Clone, PartialEq)]
enum Column {
    Name,
    Modified,
    Type,
    Size,
}

fn kind(entry: &Entry) -> &str {
    if entry.directory {
        tr("文件夹", "Folder")
    } else {
        Path::new(&entry.name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or(tr("文件", "File"))
    }
}

fn modified(seconds: i64) -> String {
    if seconds > 0
        && let Some(date) = chrono::DateTime::from_timestamp(seconds, 0)
    {
        date.with_timezone(&chrono::Local).format("%Y/%m/%d %H:%M").to_string()
    } else {
        "–".into()
    }
}

pub(super) struct Pane {
    side: Side,
    name: String,
    pub(super) dir: String,
    address: String,
    history: Vec<String>,
    sort: Column,
    reverse: bool,
    listing: Option<Listing>,
    pub(super) selected: BTreeSet<String>,
    filter: String,
    search: String,
    pub(super) confirm: Option<Request>,
    message: String,
    failed: bool,
    retry: Option<Action>,
    pub(super) job: Option<Job>,
    pub(super) dirty: bool,
}

impl Pane {
    pub(super) fn new(side: Side, name: String) -> Self {
        let dir = if side == Side::Local { "" } else { "~" }.to_owned();
        Self {
            side,
            name,
            address: dir.clone(),
            dir,
            history: Vec::new(),
            sort: Column::Name,
            reverse: false,
            listing: None,
            selected: BTreeSet::new(),
            filter: String::new(),
            search: String::new(),
            confirm: None,
            message: String::new(),
            failed: false,
            retry: None,
            job: None,
            dirty: false,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.listing.is_some() && self.job.is_none() && self.confirm.is_none() && self.address == self.dir
    }

    pub(super) fn can_refresh(&self) -> bool {
        self.dirty
            && self.ready()
            && self.selected.is_empty()
            && self.filter.is_empty()
            && self.search.is_empty()
            && !self.failed
    }

    pub(super) fn extended(&self) -> bool {
        self.listing.as_ref().is_some_and(|l| l.extended)
    }

    fn sort(&mut self) {
        if let Some(list) = &mut self.listing {
            list.entries.sort_unstable_by(|a, b| {
                let order = match self.sort {
                    Column::Name => std::cmp::Ordering::Equal,
                    Column::Size => a.size.cmp(&b.size),
                    Column::Modified => a.modified.cmp(&b.modified),
                    Column::Type => natural_cmp(kind(a), kind(b)),
                }
                .then_with(|| natural_cmp(&a.name, &b.name));
                b.directory
                    .cmp(&a.directory)
                    .then(if self.reverse { order.reverse() } else { order })
            });
        }
    }

    pub(super) fn take_selection(&mut self) -> Vec<Entry> {
        let selected = std::mem::take(&mut self.selected);
        self.listing
            .iter()
            .flat_map(|l| &l.entries)
            .filter(|e| selected.contains(&e.name))
            .cloned()
            .collect()
    }

    pub(super) fn start(&mut self, ctx: &egui::Context, worker: &Worker, action: Action) {
        self.confirm = None;
        self.failed = false;
        self.message.clear();
        // Never replay a write after an ambiguous network failure.
        self.retry = match &action {
            Action::List(path) => Some(Action::List(path.clone())),
            Action::Page(after, filter) => Some(Action::Page(after.clone(), filter.clone())),
            _ => None,
        };
        match worker.start(ctx, self.side, &self.dir, self.extended(), action) {
            Ok(job) => self.job = Some(job),
            Err(e) => self.error(e),
        }
    }

    pub(super) fn error(&mut self, e: anyhow::Error) {
        self.failed = true;
        self.message = format!("{e:#}");
        self.address.clone_from(&self.dir);
    }

    fn replace(&mut self, list: Listing) {
        self.selected.clear();
        self.filter.clear();
        self.search.clear();
        self.listing = Some(list);
        self.dirty = false;
        self.sort();
    }

    fn visit(&mut self, dir: String, list: Listing) {
        if self.history.last() == Some(&dir) {
            self.history.pop();
        } else if self.listing.is_some() && self.dir != dir {
            if self.history.len() == 64 {
                self.history.remove(0);
            }
            self.history.push(self.dir.clone());
        }
        self.address.clone_from(&dir);
        self.dir = dir;
        self.replace(list);
    }

    pub(super) fn update(&mut self) {
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return;
        };
        self.job = None;
        let response = match result {
            Ok(response) => response,
            Err(e) => return self.error(e),
        };
        self.retry = None;
        match response {
            Response::List(dir, list) => self.visit(dir, list),
            Response::Page(page, Some(search)) => {
                self.replace(page);
                self.filter.clone_from(&search);
                self.search = search;
            }
            Response::Page(page, None) => {
                if let Some(list) = &mut self.listing {
                    list.entries.extend(page.entries);
                    list.next = page.next;
                    list.truncated = page.truncated;
                    self.sort();
                }
            }
            Response::Changed(message, result) => {
                self.message = message;
                match result {
                    Ok(list) => self.replace(list),
                    Err(e) => {
                        self.failed = true;
                        self.retry = Some(Action::List(self.dir.clone()));
                        self.message = format!("{} · {} · {e:#}", self.message, tr("刷新失败", "Refresh failed"));
                    }
                }
            }
            Response::Transferred(_) => unreachable!(),
        }
    }

    fn parent(&self) -> Option<String> {
        if self.side == Side::Local {
            return Path::new(&self.dir).parent().map(|p| p.display().to_string());
        }
        let (dir, _) = self.dir.trim_end_matches('/').rsplit_once('/')?;
        Some(if dir.ends_with(':') {
            format!("{dir}/")
        } else {
            dir.to_owned()
        })
    }

    pub(super) fn header(&self, ui: &mut egui::Ui, ready: bool, peer: Option<EndpointId>) -> bool {
        let local = self.side == Side::Local;
        let layout = if local {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 40.), layout, |ui| {
            let text = if local {
                tr("发送 →", "Send →")
            } else {
                tr("← 发送", "← Send")
            };
            let send = Btn::new(text)
                .min_width(86.)
                .look(Look::Primary)
                .enabled(ready && !self.selected.is_empty())
                .show(ui)
                .on_hover_text(if local {
                    tr("上传到右侧目录", "Upload to the folder on the right")
                } else {
                    tr("下载到左侧目录", "Download to the folder on the left")
                })
                .clicked();
            let layout = if local {
                Layout::left_to_right(Align::Center)
            } else {
                Layout::right_to_left(Align::Center)
            };
            ui.with_layout(layout, |ui| {
                let c = pal();
                let (avatar, _) = ui.allocate_exact_size(Vec2::splat(40.), Sense::hover());
                ui.painter()
                    .rect(avatar, 10., c.av_tint, Stroke::new(1., c.av_ring), StrokeKind::Inside);
                glyph(ui.painter(), avatar.center(), ic::DESKTOP, 17., c.av_fg);
                ui.add_space(4.);
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.), Sense::hover());
                let name = one_line(ui, &self.name, bold(16.), c.text, rect.width());
                let x = if local {
                    rect.left()
                } else {
                    rect.right() - name.size().x
                };
                ui.painter()
                    .galley(pos2(x, rect.center().y - 9. - name.size().y / 2.), name, c.text);
                let (at, align) = if local {
                    (rect.left_center(), Align2::LEFT_CENTER)
                } else {
                    (rect.right_center(), Align2::RIGHT_CENTER)
                };
                ui.painter()
                    .text(at + vec2(0., 11.), align, self.side.label(), font(12.), c.text2);
                response.on_hover_text(match peer {
                    Some(id) => format!("{} ({})", self.name, id.fmt_short()),
                    None => self.name.clone(),
                });
            });
            send
        })
        .inner
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        worker: &Worker,
        picker: Option<&mut Option<card_files::PickResult>>,
    ) {
        let mut action = None;
        card(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4., 4.);
            if self.job.is_some() || !self.message.is_empty() {
                self.status(ui, &mut action);
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                self.navigate(ui, &mut action);
                if self.listing.is_none() {
                    return;
                }
                if self.address != self.dir {
                    ui.disable();
                }
                if self.confirm.is_some() {
                    self.confirmation(ui, &mut action);
                } else {
                    self.tools(ui, &mut action, picker);
                }
                ui.separator();
                self.rows(ui, &mut action);
            });
        });
        if let Some(action) = action {
            self.start(ui.ctx(), worker, action);
        }
    }

    fn status(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        ui.horizontal(|ui| {
            if self.job.is_some() {
                let reading = self.retry.is_some();
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
                spin(ui, rect.center(), 6., 2., w_accent());
                ui.label(if reading {
                    tr("读取目录中…", "Loading…")
                } else {
                    tr("应用更改中…", "Applying changes…")
                });
                if self.side == Side::Remote
                    && (Btn::new(tr("取消", "Cancel")).height(26.).show(ui).clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape)))
                {
                    self.job = None;
                    self.address.clone_from(&self.dir);
                    self.message = tr("已取消", "Cancelled").into();
                }
                return;
            }
            if self.retry.is_some() && Btn::new(tr("重试", "Retry")).height(26.).show(ui).clicked() {
                *action = self.retry.take();
            }
            if icon_button(ui, ic::COPY, 24., 14., tr("复制详情", "Copy details"), false).clicked() {
                ui.ctx().copy_text(self.message.clone());
            }
            if icon_button(ui, ic::ERR, 24., 14., tr("关闭提示", "Dismiss"), false).clicked() {
                self.message.clear();
                self.failed = false;
                self.retry = None;
            }
            let summary: String = self.message.chars().take(160).collect();
            cell(
                ui,
                &summary.replace(['\n', '\r'], " "),
                ui.available_width(),
                if self.failed { pal().danger } else { pal().text2 },
            );
        });
    }

    fn navigate(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        ui.horizontal(|ui| {
            let parent = self.parent();
            for (label, hint, path) in [
                ("←", tr("后退", "Back"), self.history.last().cloned()),
                ("↑", tr("上级", "Up"), parent),
            ] {
                if Btn::new(label)
                    .height(28.)
                    .look(Look::Ghost)
                    .enabled(path.is_some())
                    .show(ui)
                    .on_hover_text(hint)
                    .clicked()
                {
                    *action = path.map(Action::List);
                }
            }
            if icon_button(ui, ic::REFRESH, 28., 16., tr("刷新", "Refresh"), false).clicked() {
                *action = Some(Action::List(self.dir.clone()));
            }
            if icon_button(ui, ic::PLUS, 28., 16., tr("新建文件夹", "New folder"), false).clicked() && self.ready()
            {
                self.confirm = Some(Request::Mkdir(String::new()));
            }
            let field = set_field(
                ui,
                TextEdit::singleline(&mut self.address),
                vec2(ui.available_width() - 72., 30.),
                7,
                font(13.),
                true,
            )
            .on_hover_text(&self.dir);
            if field.changed() {
                self.confirm = None;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.address.clone_from(&self.dir);
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                *action = Some(Action::List(self.address.clone()));
            }
            let menu = icon_button(ui, ic::CHEVRON_DOWN, 26., 14., tr("常用目录", "Locations"), false);
            egui::Popup::menu(&menu).width(230.).show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let mut jump = |ui: &mut egui::Ui, label: &str, path: &str| {
                    let text = one_line(ui, label, font(13.5), pal().text, ui.available_width() - 50.);
                    let short = text.rows.first().map(|r| r.text()).unwrap_or_default();
                    if menu_item(ui, Some(ic::FOLDER), &short, None, false, false)
                        .on_hover_text(path)
                        .clicked()
                    {
                        *action = Some(Action::List(path.to_owned()));
                        ui.close();
                    }
                };
                for (dir, label) in [
                    ("~", tr("主目录", "Home")),
                    ("~/Desktop", tr("桌面", "Desktop")),
                    ("~/Downloads", tr("下载", "Downloads")),
                    ("~/Documents", tr("文档", "Documents")),
                ] {
                    jump(ui, label, dir);
                }
                if self.parent().is_some() || self.listing.as_ref().is_some_and(|l| !l.drives.is_empty()) {
                    menu_sep(ui);
                    egui::ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                        if let Some(list) = &self.listing {
                            for drive in &list.drives {
                                jump(ui, drive, drive);
                            }
                        }
                        let mut dir = self.dir.as_str();
                        while let Some((parent, _)) = dir.trim_end_matches(['/', '\\']).rsplit_once(['/', '\\']) {
                            let path = if parent.is_empty() || parent.ends_with(':') {
                                format!("{parent}/")
                            } else {
                                parent.to_owned()
                            };
                            jump(ui, &path, &path);
                            dir = parent;
                        }
                    });
                }
            });
            if Btn::new("→")
                .height(26.)
                .look(Look::Ghost)
                .show(ui)
                .on_hover_text(tr("转到", "Go"))
                .clicked()
            {
                *action = Some(Action::List(self.address.clone()));
            }
        });
    }

    fn tools(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<Action>,
        picker: Option<&mut Option<card_files::PickResult>>,
    ) {
        ui.horizontal(|ui| {
            let extended = self.extended();
            let width =
                ui.available_width() - if extended { 104. } else { 32. } - if picker.is_some() { 32. } else { 0. };
            let field = set_field(
                ui,
                TextEdit::singleline(&mut self.filter).hint_text(tr("筛选已加载项目", "Filter loaded items")),
                vec2(width, 28.),
                8,
                font(12.5),
                true,
            );
            if field.changed() {
                self.selected.clear();
            }
            if extended
                && (Btn::new(tr("搜索", "Search"))
                    .height(26.)
                    .show(ui)
                    .on_hover_text(tr("搜索整个目录", "Search whole folder"))
                    .clicked()
                    || field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                *action = Some(Action::Page(None, self.filter.clone()));
            }
            if (!self.filter.is_empty() || !self.search.is_empty())
                && icon_button(ui, ic::ERR, 26., 15., tr("清除搜索", "Clear search"), false).clicked()
            {
                self.filter.clear();
                self.selected.clear();
                if !self.search.is_empty() {
                    *action = Some(Action::List(self.dir.clone()));
                }
            }
            if let Some(picker) = picker {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let more = icon_button(ui, ic::MORE, 28., 18., tr("更多操作", "More actions"), false);
                    egui::Popup::menu(&more).width(200.).show(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        for (folder, label) in [
                            (false, tr("上传文件…", "Upload files…")),
                            (true, tr("上传文件夹…", "Upload folder…")),
                        ] {
                            let icon = if folder { ic::FOLDER } else { ic::FILE };
                            if menu_item(ui, Some(icon), label, None, false, false).clicked() {
                                *picker = Some(card_files::start_picker(ui, folder));
                                ui.close();
                            }
                        }
                        if self.selected.len() == 1
                            && let Some(name) = self.selected.first()
                        {
                            menu_sep(ui);
                            if !extended {
                                ui.weak(tr(
                                    "对端版本不支持删除或重命名",
                                    "Peer does not support delete or rename",
                                ));
                            } else if menu_item(ui, Some(ic::RENAME), tr("重命名…", "Rename…"), None, false, false)
                                .clicked()
                            {
                                self.confirm = Some(Request::Rename {
                                    name: name.clone(),
                                    to: name.clone(),
                                });
                                ui.close();
                            } else if menu_item(ui, Some(ic::DEL), tr("删除…", "Delete…"), None, false, true).clicked()
                            {
                                self.confirm = Some(Request::Delete(name.clone()));
                                ui.close();
                            }
                        }
                    });
                });
            }
        });
    }

    fn confirmation(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let mut ready = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let width = ui.available_width() - 148.;
            match self.confirm.as_mut().unwrap() {
                Request::Delete(name) => {
                    let text = format!("{} {name}?", tr("永久删除", "Permanently delete"));
                    cell(ui, &text, width, pal().danger);
                    ready = Btn::new(tr("永久删除", "Delete"))
                        .look(Look::Danger)
                        .height(26.)
                        .show(ui)
                        .clicked();
                }
                change => {
                    let (target, label, old) = match change {
                        Request::Rename { name, to } => (to, tr("重命名", "Rename"), name.as_str()),
                        Request::Mkdir(name) => (name, tr("创建", "Create"), ""),
                        _ => unreachable!(),
                    };
                    let edit = set_field(
                        ui,
                        TextEdit::singleline(target).hint_text(tr("文件夹名称", "Folder name")),
                        vec2(width, 28.),
                        8,
                        font(13.),
                        true,
                    );
                    let valid = target != old && child("~", target).is_ok();
                    ready = Btn::new(label)
                        .look(Look::Primary)
                        .height(26.)
                        .enabled(valid)
                        .show(ui)
                        .clicked()
                        || valid && edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
            }
            cancel = Btn::new(tr("取消", "Cancel")).height(26.).show(ui).clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape));
        });
        if ready {
            if let Some(Request::Mkdir(name)) = &self.confirm
                && self
                    .listing
                    .as_ref()
                    .is_some_and(|list| list.entries.iter().any(|e| e.name == *name))
            {
                self.error(anyhow::anyhow!(tr(
                    "同名文件或文件夹已存在",
                    "A file or folder with this name already exists"
                )));
                return;
            }
            *action = self.confirm.take().map(Action::Change);
        } else if cancel {
            self.confirm = None;
        }
    }

    fn rows(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let Some(list) = &self.listing else { return };
        let filter = self.filter.to_lowercase();
        let rows: Vec<_> = list
            .entries
            .iter()
            .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
            .collect();
        let width = ui.available_width();
        let modified_width = (width * 0.27).clamp(74., 144.);
        let type_width = (width * 0.13).clamp(38., 74.);
        let size_width = (width * 0.17).clamp(56., 94.);
        let name_width = width - modified_width - type_width - size_width - 46.;
        let mut sort = None;
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().interact_size.y = 26.;
        ui.horizontal(|ui| {
            let mut all = !rows.is_empty() && self.selected.len() == rows.len();
            let partial = !all && !self.selected.is_empty();
            if checkbox(ui, &mut all, partial, !rows.is_empty())
                .on_hover_text(tr("全选当前列表", "Select all visible items"))
                .changed()
            {
                self.confirm = None;
                self.selected.clear();
                if all {
                    self.selected.extend(rows.iter().map(|e| e.name.clone()));
                }
            }
            for (col, label, width) in [
                (Column::Name, tr("名称", "Name"), name_width),
                (Column::Modified, tr("修改日期", "Modified"), modified_width),
                (Column::Type, tr("类型", "Type"), type_width),
                (Column::Size, tr("大小", "Size"), size_width),
            ] {
                let suffix = if col != self.sort {
                    ""
                } else if self.reverse {
                    " ↓"
                } else {
                    " ↑"
                };
                let (rect, r) = ui.allocate_exact_size(vec2(width, 26.), Sense::click());
                let color = if r.hovered() || col == self.sort {
                    pal().accent_text
                } else {
                    pal().text2
                };
                let text = one_line(ui, &format!("{label}{suffix}"), font(12.), color, width);
                ui.painter()
                    .galley(pos2(rect.left(), rect.center().y - text.size().y / 2.), text, color);
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    sort = Some(col);
                }
            }
        });
        let height = (ui.available_height() - 30.).max(26.);
        if rows.is_empty() {
            ui.allocate_ui_with_layout(vec2(width, height), Layout::top_down(Align::Center), |ui| {
                ui.set_min_height(height);
                ui.weak(if filter.is_empty() {
                    tr("空目录", "Empty folder")
                } else {
                    tr("没有匹配项", "No matches")
                });
            });
        } else {
            egui::ScrollArea::vertical()
                .id_salt((self.side, &self.dir, &self.search))
                .max_height(height)
                .min_scrolled_height(26.)
                .auto_shrink([false, false])
                .show_rows(ui, 30., rows.len(), |ui, range| {
                    let layout = Layout::left_to_right(Align::Center);
                    for entry in &rows[range] {
                        ui.allocate_ui_with_layout(vec2(width, 30.), layout, |ui| {
                            let mut selected = self.selected.contains(&entry.name);
                            if selected {
                                ui.painter().rect_filled(ui.max_rect(), 8., w_accent_tint());
                            }
                            let check = checkbox(ui, &mut selected, false, true).on_hover_text(&entry.name);
                            let (rect, response) = ui.allocate_exact_size(vec2(name_width, 30.), Sense::click());
                            let response = response.on_hover_text(&entry.name);
                            if !selected && response.hovered() {
                                ui.painter().rect_filled(rect, 8., w_row_hover());
                            }
                            let (icon, color) = if entry.directory {
                                (ic::FOLDER, w_accent_text())
                            } else {
                                (ic::FILE, pal().text2)
                            };
                            glyph(ui.painter(), pos2(rect.left() + 10., rect.center().y), icon, 16., color);
                            let label = one_line(ui, &entry.name, font(13.), pal().text, name_width - 26.);
                            let at = pos2(rect.left() + 23., rect.center().y - label.size().y / 2.);
                            ui.painter().galley(at, label, pal().text);
                            response.widget_info(|| {
                                WidgetInfo::selected(
                                    WidgetType::SelectableLabel,
                                    ui.is_enabled(),
                                    selected,
                                    &entry.name,
                                )
                            });
                            if check.changed() || response.clicked() {
                                self.confirm = None;
                                if response.clicked() {
                                    let multi = ui.input(|i| i.modifiers.command);
                                    if !multi {
                                        self.selected.clear();
                                    }
                                    selected = !multi || !selected;
                                }
                                if selected {
                                    self.selected.insert(entry.name.clone());
                                } else {
                                    self.selected.remove(&entry.name);
                                }
                            }
                            cell(ui, &modified(entry.modified), modified_width, pal().text2);
                            cell(ui, kind(entry), type_width, pal().text2);
                            if entry.directory {
                                let open = Btn::new(tr("打开", "Open"))
                                    .look(Look::Link)
                                    .min_width(size_width)
                                    .height(26.)
                                    .show(ui);
                                if open.clicked() || response.double_clicked() {
                                    let path = if self.side == Side::Local {
                                        Path::new(&self.dir).join(&entry.name).display().to_string()
                                    } else {
                                        child(&self.dir, &entry.name).expect("validated listing")
                                    };
                                    *action = Some(Action::List(path));
                                }
                            } else {
                                cell(ui, &protocol::size_text(entry.size), size_width, pal().text2);
                            }
                        });
                    }
                });
        }
        ui.horizontal(|ui| {
            if list.truncated {
                if let Some(cursor) = &list.next {
                    if Btn::new(tr("加载更多", "Load more")).height(26.).show(ui).clicked() {
                        *action = Some(Action::Page(Some(cursor.clone()), self.search.clone()));
                    }
                } else {
                    ui.weak(tr("旧版仅显示前 512 项", "First 512 items only"));
                }
            }
            let text = format!(
                "{} {} · {} {}",
                rows.len(),
                tr("项", "items"),
                self.selected.len(),
                tr("已选", "selected")
            );
            cell(ui, &text, ui.available_width(), pal().text2);
        });
        if let Some(col) = sort {
            self.reverse = if col == self.sort {
                !self.reverse
            } else {
                matches!(col, Column::Size | Column::Modified)
            };
            self.sort = col;
            self.sort();
        }
    }
}

fn checkbox(ui: &mut egui::Ui, checked: &mut bool, partial: bool, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        let c = pal();
        let w = &mut ui.visuals_mut().widgets;
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            state.corner_radius = CornerRadius::same(4);
            if *checked || partial {
                state.bg_fill = c.btn_primary;
                state.fg_stroke = Stroke::new(1.75, c.on_accent);
            } else {
                state.bg_fill = c.field;
                state.bg_stroke = Stroke::new(1., c.text3);
            }
        }
        w.hovered.bg_stroke = Stroke::new(1., c.accent);
        w.active.bg_stroke = Stroke::new(1.5, c.accent);
        ui.add_enabled(enabled, egui::Checkbox::without_text(checked).indeterminate(partial))
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::super::host::LobbyApp;
    use super::*;

    #[test]
    fn closing_while_waiting_for_the_lobby_cancels_the_pending_job() {
        let (bridge, requests, _guard) = Bridge::channel();
        let ctx = egui::Context::default();
        let mut browser = Browser::new(
            bridge,
            iroh::SecretKey::generate().public(),
            "peer",
            Path::new("device.key"),
        );
        browser.remote.start(&ctx, &browser.worker, Action::List("~".into()));
        let pending = requests.recv_timeout(Duration::from_secs(2)).unwrap();
        browser.update(&ctx);
        assert!(browser.remote.job.is_some());
        assert!(!pending.is_closed());
        browser.on_close(&ctx);
        assert!(browser.exit_requested());
        browser.on_exit();
        assert!(pending.is_closed());
        assert!(browser.remote.job.is_none());
    }

    #[test]
    fn cancelled_mutations_do_not_offer_automatic_replay() {
        let (bridge, _requests, guard) = Bridge::channel();
        let ctx = egui::Context::default();
        let mut browser = Browser::new(
            bridge,
            iroh::SecretKey::generate().public(),
            "peer",
            Path::new("device.key"),
        );
        browser.remote.start(
            &ctx,
            &browser.worker,
            Action::Change(Request::Delete("report.txt".into())),
        );
        assert!(browser.remote.retry.is_none());
        drop(guard);
        assert!(browser.exit_requested());
        browser.on_exit();
    }

    #[test]
    fn only_loaded_destinations_can_receive_and_navigation_clears_selection() {
        let mut pane = Pane::new(Side::Remote, "peer".into());
        assert!(!pane.ready());
        pane.visit("D:/".into(), Listing::default());
        assert!(pane.ready());
        assert!(pane.parent().is_none());
        pane.address = "D:/Work".into();
        assert!(!pane.ready());
        pane.selected.insert("old.txt".into());
        pane.visit("D:/Work".into(), Listing::default());
        assert_eq!(pane.parent().as_deref(), Some("D:/"));
        assert!(pane.selected.is_empty());
        assert_eq!(pane.history.last().unwrap(), "D:/");
        pane.visit("D:/".into(), Listing::default());
        assert!(pane.history.is_empty());
    }
}
