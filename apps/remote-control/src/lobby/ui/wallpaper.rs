//! Wallpaper paths and pixels stay local to the lobby profile.
use super::*;
use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

use egui::{ColorImage, TextureHandle, TextureOptions};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Preset {
    Original,
    Mist,
    Dusk,
    Dawn,
    Fade,
}

impl Preset {
    const ALL: [Self; 5] = [Self::Original, Self::Mist, Self::Dusk, Self::Dawn, Self::Fade];

    fn opacity(self) -> u8 {
        match self {
            Self::Original => 0,
            Self::Mist => 30,
            Self::Dusk => 45,
            Self::Dawn => 50,
            Self::Fade => 65,
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Settings {
    path: Option<PathBuf>,
    preset: Preset,
    strength: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self { path: None, preset: Preset::Mist, strength: Preset::Mist.opacity() }
    }
}

impl Settings {
    fn load(file: &Path) -> Self {
        let mut settings: Self =
            read_local(file, 256 * 1024).ok().and_then(|file| serde_json::from_reader(file).ok()).unwrap_or_default();
        settings.strength = settings.strength.min(100);
        settings
    }

    fn overlay(&self, base: Color32) -> (Color32, Color32) {
        let alpha = f32::from(self.strength) / 100.0;
        let color = match self.preset {
            Preset::Original => Color32::TRANSPARENT,
            Preset::Mist => base.gamma_multiply(alpha),
            Preset::Dusk => rgba(0x091325, alpha),
            Preset::Dawn => rgba(0xfff8eb, alpha),
            Preset::Fade => return (base.gamma_multiply(alpha), base.gamma_multiply(alpha * 15.0 / 65.0)),
        };
        (color, color)
    }
}

fn read_local(path: &Path, limit: u64) -> anyhow::Result<BufReader<File>> {
    use anyhow::ensure;
    ensure!(path.is_absolute(), "expected an absolute path");
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "expected a local drive"
        );
    }
    ensure!(path.is_file(), "expected a regular file");
    let file = File::open(path)?;
    ensure!(file.metadata()?.len() <= limit, "file too large");
    Ok(BufReader::new(file))
}

/// Prepare the four distinct looks once, off the event loop. Only the selected
/// one is uploaded. Moving the strength slider changes just a pair of colors.
struct Pictures {
    original: Arc<ColorImage>,
    mist: Arc<ColorImage>,
    dusk: Arc<ColorImage>,
    dawn: Arc<ColorImage>,
}

impl Pictures {
    fn get(&self, preset: Preset) -> &Arc<ColorImage> {
        match preset {
            Preset::Original | Preset::Fade => &self.original,
            Preset::Mist => &self.mist,
            Preset::Dusk => &self.dusk,
            Preset::Dawn => &self.dawn,
        }
    }

    fn load(path: &Path, max_side: u32) -> anyhow::Result<Self> {
        use anyhow::ensure;
        // The JPEG decoder buffers the whole input before it can check dimensions.
        let mut reader = ImageReader::new(read_local(path, 64 * 1024 * 1024)?).with_guessed_format()?;
        ensure!(
            matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)),
            "unsupported format"
        );
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(192 * 1024 * 1024);
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        reader.limits(limits.clone());
        let mut decoder = reader.into_decoder()?;
        let (width, height) = decoder.dimensions();
        ensure!(u64::from(width) * u64::from(height) <= 48 * 1024 * 1024, "too many pixels");
        limits.reserve(decoder.total_bytes())?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        // Both resizing and blurring need premultiplied alpha on transparent edges.
        if image.color().has_alpha() {
            let mut pixels = image.into_rgba8();
            for p in pixels.pixels_mut().filter(|p| p[3] != 255) {
                let [r, g, b, a] = p.0;
                p.0 = Color32::from_rgba_unmultiplied(r, g, b, a).to_array();
            }
            image = DynamicImage::ImageRgba8(pixels);
        }
        let side = max_side.min(2048);
        if image.width().max(image.height()) > side {
            image = image.thumbnail(side, side);
        }
        image.apply_orientation(orientation);
        let mut pixels = image.into_rgba8();
        let to_image = |img: &RgbaImage| {
            let size = [img.width() as usize, img.height() as usize];
            Arc::new(ColorImage::from_rgba_premultiplied(size, img.as_raw()))
        };
        let original = to_image(&pixels);
        // Half resolution suffices for the soft variants; keep the same crop.
        let (w, h) = pixels.dimensions();
        let small = image::imageops::thumbnail(&pixels, w.div_ceil(2), h.div_ceil(2));
        let blur = |radius: f32| to_image(&image::imageops::fast_blur(&small, radius / 2.0));
        let mist = blur(8.0);
        let dawn = blur(4.0);
        for p in pixels.pixels_mut() {
            let gray = (54 * u16::from(p[0]) + 183 * u16::from(p[1]) + 19 * u16::from(p[2])) / 256;
            for channel in &mut p.0[..3] {
                *channel = ((7 * u16::from(*channel) + gray) / 8) as u8;
            }
        }
        Ok(Self { original, mist, dusk: to_image(&pixels), dawn })
    }
}

/// Center-crop the longer dimension in texture space, without resampling on resize.
fn cover_uv(image: Vec2, window: Vec2) -> Rect {
    let ratio = window / image;
    Rect::from_center_size(pos2(0.5, 0.5), ratio / ratio.max_elem())
}

fn active(ui: &egui::Ui) -> bool {
    ui.ctx().data(|d| d.get_temp::<bool>(Id::new("lobby-wallpaper"))).unwrap_or(false)
}

/// Match the headings' minimum opacity, even for a nearly clear control
/// (e.g. white connection-code text on a 7.5% white pill in dark mode).
pub(super) fn card_fill(ui: &egui::Ui, fill: Color32) -> Color32 {
    const MIN_ALPHA: u8 = 199; // 78%
    if fill.a() >= MIN_ALPHA || !active(ui) {
        return fill;
    }
    // alpha(over) = alpha(fill) + (1 - alpha(fill)) * alpha(backing)
    let backing = f32::from(MIN_ALPHA - fill.a()) / f32::from(255 - fill.a());
    dev_over(fill, pal().solid.gamma_multiply(backing))
}

pub(super) fn empty_backdrop(ui: &egui::Ui, area: Rect) {
    if active(ui) {
        // Keep the margins clear around the empty-state icon and instructions.
        ui.painter().rect_filled(area.shrink2(vec2(4.0, 54.0)), 18.0, pal().solid.gamma_multiply(0.78));
    }
}

/// Keep the title and its note on one surface when they sit directly on a photo.
pub(super) fn heading(ui: &egui::Ui, left: Pos2, title: Arc<Galley>, note: Option<Arc<Galley>>) {
    let p = ui.painter();
    let c = pal();
    let size = title.size();
    if active(ui) {
        let width = size.x + note.as_ref().map_or(0.0, |n| n.size().x + 8.0);
        let r = Rect::from_min_size(left - vec2(6.0, size.y / 2.0 + 3.0), vec2(width + 12.0, size.y + 6.0));
        p.rect_filled(r, 8.0, c.solid.gamma_multiply(0.78));
    }
    p.galley(left - vec2(0.0, size.y / 2.0), title, c.text);
    if let Some(note) = note {
        let pos = left + vec2(size.x + 8.0, -note.size().y / 2.0);
        p.galley(pos, note, c.text3);
    }
}

#[derive(Default)]
pub(super) struct Wallpaper {
    file: PathBuf,
    settings: Settings,
    picker: Option<card_files::PickResult>,
    loading: Option<Receiver<anyhow::Result<Pictures>>>,
    pictures: Option<Pictures>,
    texture: Option<(Preset, TextureHandle)>,
    dirty: bool,
}

impl Wallpaper {
    pub(super) fn new(key: &Path) -> Self {
        let file = crate::store::data_dir(key).join("wallpaper.json");
        let settings = Settings::load(&file);
        Self { file, settings, ..Self::default() }
    }

    pub(super) fn visible(&self) -> bool {
        self.pictures.is_some()
    }

    pub(super) fn flush(&mut self, backend: &Backend) {
        if std::mem::take(&mut self.dirty) {
            let data = serde_json::to_vec(&self.settings).expect("wallpaper path is UTF-8");
            backend.save_wallpaper(self.file.clone(), data);
        }
    }

    fn select(&mut self, path: Option<PathBuf>) {
        // Dropping the receiver also discards a late result from a previous selection.
        self.picker = None;
        self.loading = None;
        self.texture = None;
        self.pictures = None;
        self.settings.path = path;
        self.dirty = true;
    }

    pub(super) fn update(&mut self, ctx: &egui::Context) -> Result<(), &'static str> {
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Ok(Ok(paths)) => {
                    self.picker = None;
                    if let Some(path) = paths.into_iter().next() {
                        if path.to_str().is_none() {
                            return Err(tr("无法保存该路径", "Unsupported file path"));
                        }
                        self.select(Some(path));
                    }
                }
                Err(TryRecvError::Empty) => {}
                _ => {
                    self.picker = None;
                    return Err(tr("无法打开图片选择器", "Could not open the image picker"));
                }
            }
        }
        if let Some(rx) = &self.loading {
            let result = match rx.try_recv() {
                Err(TryRecvError::Empty) => return Ok(()),
                result => result,
            };
            self.loading = None;
            if let Ok(Ok(pictures)) = result {
                self.pictures = Some(pictures);
            } else {
                self.select(None);
                return Err(tr(
                    "图片读取失败，已恢复默认背景",
                    "Could not load the image. Default background restored.",
                ));
            }
        }
        if self.pictures.is_none()
            && let Some(path) = self.settings.path.clone()
        {
            let (tx, rx) = mpsc::channel();
            let limit = ctx.input(|i| i.max_texture_side) as u32;
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Pictures::load(&path, limit));
                ctx.request_repaint();
            });
            self.loading = Some(rx);
        }
        Ok(())
    }

    pub(super) fn paint(&mut self, ui: &egui::Ui) {
        ui.ctx().data_mut(|d| d.insert_temp(Id::new("lobby-wallpaper"), self.visible()));
        let Some(pictures) = &self.pictures else { return };
        let rect = ui.ctx().content_rect();
        if !rect.is_positive() {
            return;
        }
        let preset = self.settings.preset;
        if self.texture.as_ref().is_none_or(|(current, _)| *current != preset) {
            let texture =
                ui.ctx().load_texture("lobby-wallpaper", pictures.get(preset).clone(), TextureOptions::LINEAR);
            self.texture = Some((preset, texture));
        }
        let texture = &self.texture.as_ref().unwrap().1;
        let uv = cover_uv(pictures.original.source_size, rect.size());
        ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
        let (left, right) = self.settings.overlay(pal().solid);
        if left != Color32::TRANSPARENT {
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(rect.left_top(), left);
            mesh.colored_vertex(rect.right_top(), right);
            mesh.colored_vertex(rect.left_bottom(), left);
            mesh.colored_vertex(rect.right_bottom(), right);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 3, 2);
            ui.painter().add(mesh);
        }
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        let selected = self.settings.path.is_some();
        let busy = self.picker.is_some() || self.loading.is_some();
        let lead = if self.loading.is_some() { Lead::Spin } else { Lead::Icon(ic::FILE) };
        Item::new(lead, tr("大厅壁纸", "Lobby wallpaper"))
            .desc(tr("JPG、PNG 或 WebP · 仅此设备", "JPG, PNG or WebP · This device only"))
            .right_width(194.0)
            .show(ui, |ui| {
                let label =
                    if selected { tr("更换图片", "Change image") } else { tr("选择图片", "Choose image") };
                if Btn::new(label).enabled(!busy).show(ui).clicked() {
                    self.picker = Some(card_files::start_image_picker(ui));
                }
                if selected && Btn::new(tr("移除", "Remove")).look(Look::Ghost).show(ui).clicked() {
                    self.select(None);
                    ui.ctx().request_repaint();
                }
            });
        if self.settings.path.is_none() {
            return;
        }
        Frame::new().inner_margin(Margin { left: 16, right: 16, top: 0, bottom: 14 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = 34.0;
            let labels = [
                tr("原图", "Original"),
                tr("柔雾", "Mist"),
                tr("暮色", "Dusk"),
                tr("晨光", "Dawn"),
                tr("侧边渐隐", "Side fade"),
            ];
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("遮罩", "Mask")).font(font(12.5)).color(pal().text2));
                if let Some(i) = set_seg(ui, &labels, self.settings.preset as usize) {
                    self.settings.preset = Preset::ALL[i];
                    self.settings.strength = self.settings.preset.opacity();
                    self.dirty = true;
                    ui.ctx().request_repaint();
                }
            });
            if self.settings.preset != Preset::Original {
                ui.add_space(8.0);
                let strength = self.settings.strength;
                let c = pal();
                if let Some(v) = theme_gradient_slider(
                    ui,
                    "wallpaper-strength",
                    tr("遮罩强度", "Mask strength"),
                    &format!("{strength}%"),
                    strength as f32,
                    0.0..=100.0,
                    &[],
                    Some((c.accent, c.accent_text)),
                ) {
                    self.settings.strength = v.round() as u8;
                    self.dirty = true;
                    ui.ctx().request_repaint();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rcy-wallpaper-{:x}", getrandom::u64().unwrap()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn cover_is_centered_and_preserves_aspect_on_resize() {
        let source = vec2(1200.0, 800.0);
        for window in [vec2(720.0, 496.0), vec2(800.0, 1200.0), vec2(1920.0, 640.0), source] {
            let uv = cover_uv(source, window);
            assert_eq!(uv.center(), pos2(0.5, 0.5));
            assert!(Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)).contains_rect(uv));
            assert_eq!(uv.size().max_elem(), 1.0);
            let scale = window / (source * uv.size());
            assert!((scale.x - scale.y).abs() < 1e-5);
        }
    }

    #[test]
    fn preset_masks_follow_theme_and_strength() {
        let mut settings = Settings::default();
        let theme = hex(0x385077);
        assert_eq!(settings.preset, Preset::Mist);
        assert_eq!(settings.overlay(theme), (theme.gamma_multiply(0.30), theme.gamma_multiply(0.30)));
        for (preset, expected) in [
            (Preset::Original, Color32::TRANSPARENT),
            (Preset::Dusk, rgba(0x091325, 0.45)),
            (Preset::Dawn, rgba(0xfff8eb, 0.50)),
        ] {
            settings.preset = preset;
            settings.strength = preset.opacity();
            assert_eq!(settings.overlay(theme), (expected, expected));
        }
        settings.preset = Preset::Fade;
        settings.strength = Preset::Fade.opacity();
        assert_eq!(settings.overlay(theme), (theme.gamma_multiply(0.65), theme.gamma_multiply(0.15)));
        settings.strength = 0;
        assert_eq!(settings.overlay(theme), (Color32::TRANSPARENT, Color32::TRANSPARENT));
    }

    #[test]
    fn controls_and_empty_state_get_backing_only_over_a_photo() {
        let ctx = egui::Context::default();
        for visible in [false, true, false] {
            let output = ctx.run_ui(Default::default(), |ui| {
                ui.ctx().data_mut(|d| d.insert_temp(Id::new("lobby-wallpaper"), visible));
                for fill in [rgba(0xffffff, 0.075), DARK.field, LIGHT.green_tint, LIGHT.card, LIGHT.fill_hover] {
                    let backed = card_fill(ui, fill);
                    if !visible || fill.a() >= 199 {
                        assert_eq!(backed, fill);
                    } else {
                        // Even a pure black/white photo can only move each
                        // channel by the remaining 22% of its range.
                        let white = dev_over(backed, Color32::WHITE);
                        let black = dev_over(backed, Color32::BLACK);
                        assert!(white.r() - black.r() <= 57);
                    }
                }
                empty_backdrop(ui, Rect::from_min_size(Pos2::ZERO, vec2(440.0, 280.0)));
            });
            assert_eq!(!output.shapes.is_empty(), visible);
        }
    }

    #[test]
    fn supported_formats_produce_distinct_filters_and_share_the_original() -> anyhow::Result<()> {
        let dir = temp_dir();
        let image = image::RgbImage::from_fn(96, 48, |x, _| image::Rgb(if x < 48 { [255, 0, 0] } else { [0, 0, 0] }));
        for ext in ["jpg", "jpeg", "png", "webp"] {
            let path = dir.join(format!("测试 image.{ext}"));
            image.save(&path)?;
            let pics = Pictures::load(&path, 64)?;
            assert_eq!(pics.original.size, [64, 32]);
            assert!(Arc::ptr_eq(&pics.original, pics.get(Preset::Fade)));
            let red = pics.original[(5, 5)];
            let dusk = pics.dusk[(5, 5)];
            assert!(dusk.r() < red.r() && dusk.g() > red.g());
            assert!(pics.mist[(18, 8)].r() > pics.dawn[(18, 8)].r());
            assert_eq!(pics.original[(40, 16)], Color32::BLACK);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn transparent_pixels_do_not_tint_their_neighbors() -> anyhow::Result<()> {
        let dir = temp_dir();
        let path = dir.join("alpha.png");
        image::RgbaImage::from_fn(32, 16, |x, _| {
            image::Rgba(if x % 2 == 0 { [0, 0, 255, 0] } else { [255, 0, 0, 255] })
        })
        .save(&path)?;
        let pics = Pictures::load(&path, 16)?;
        for preset in [Preset::Original, Preset::Dawn, Preset::Mist] {
            let color = pics.get(preset)[(0, 0)];
            assert_eq!(color.b(), 0);
            assert_eq!(color.r(), color.a());
            assert!((126..=129).contains(&color.a()));
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn profile_round_trip_cancel_and_remove_preserve_source() -> anyhow::Result<()> {
        let dir = temp_dir();
        let key = dir.join("device.key");
        let path = dir.join("自选 壁纸.png");
        let mut wallpaper = Wallpaper::new(&key);
        assert!(!wallpaper.visible());
        image::RgbImage::new(30, 20).save(&path)?;
        wallpaper.select(Some(path.clone()));
        wallpaper.settings.preset = Preset::Fade;
        wallpaper.settings.strength = 77;
        crate::store::write_atomic(&wallpaper.file, &serde_json::to_vec(&wallpaper.settings)?)?;
        let mut restored = Wallpaper::new(&key);
        assert_eq!(restored.settings, wallpaper.settings);
        let (tx, rx) = mpsc::channel();
        restored.picker = Some(rx);
        let (loaded, loading) = mpsc::channel();
        restored.loading = Some(loading);
        tx.send(Ok(Vec::new())).unwrap();
        let ctx = egui::Context::default();
        restored.update(&ctx).unwrap();
        assert_eq!(restored.settings, wallpaper.settings);
        assert!(restored.loading.is_some());
        restored.select(None);
        assert!(loaded.send(Pictures::load(&path, 2048)).is_err());
        restored.update(&ctx).unwrap();
        assert!(!restored.visible() && restored.loading.is_none() && restored.settings.path.is_none());
        assert!(path.is_file());
        assert!(!dir.join("settings.txt").exists());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn resizing_and_adjusting_strength_reuse_the_texture_until_removal() -> anyhow::Result<()> {
        let dir = temp_dir();
        let path = dir.join("wallpaper.webp");
        image::RgbImage::new(48, 32).save(&path)?;
        let mut wallpaper = Wallpaper::new(&dir.join("device.key"));
        wallpaper.select(Some(path.clone()));
        wallpaper.pictures = Some(Pictures::load(&path, 2048)?);
        let ctx = egui::Context::default();
        let frame = |wallpaper: &mut Wallpaper, size| {
            let input =
                egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
            ctx.run_ui(input, |ui| wallpaper.paint(ui))
        };
        let first = frame(&mut wallpaper, vec2(940.0, 624.0));
        let id = wallpaper.texture.as_ref().unwrap().1.id();
        assert!(first.textures_delta.set.iter().any(|(tex, _)| *tex == id));
        wallpaper.settings.strength = 63;
        let second = frame(&mut wallpaper, vec2(720.0, 800.0));
        assert_eq!(wallpaper.texture.as_ref().unwrap().1.id(), id);
        assert!(second.textures_delta.set.iter().all(|(tex, _)| *tex != id));
        wallpaper.select(None);
        let cleared = frame(&mut wallpaper, vec2(720.0, 800.0));
        assert!(cleared.textures_delta.free.contains(&id));
        assert!(cleared.shapes.is_empty());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn broken_or_missing_image_restores_background_and_stops_retrying() -> anyhow::Result<()> {
        let dir = temp_dir();
        let path = dir.join("bad.png");
        let mut wallpaper = Wallpaper::new(&dir.join("key"));
        assert!(Pictures::load(&path, 2048).is_err());
        fs::write(&wallpaper.file, b"invalid json")?;
        assert_eq!(Settings::load(&wallpaper.file), Settings::default());
        fs::write(&path, b"invalid image")?;
        assert!(read_local(&path, 4).is_err());
        let (tx, rx) = mpsc::channel();
        wallpaper.select(Some(path.clone()));
        wallpaper.loading = Some(rx);
        tx.send(Pictures::load(&path, 2048)).unwrap();
        let ctx = egui::Context::default();
        assert!(wallpaper.update(&ctx).is_err());
        wallpaper.update(&ctx).unwrap();
        assert!(wallpaper.loading.is_none() && wallpaper.settings.path.is_none());
        let frame = ctx.run_ui(Default::default(), |ui| wallpaper.paint(ui));
        assert!(frame.shapes.is_empty());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
