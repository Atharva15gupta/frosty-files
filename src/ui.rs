//! Drawing only: frosted sidebar, tabs in the title bar, white rounded content panel.

use std::f32::consts::TAU;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, Context, CornerRadius, CursorIcon, FontFamily, FontId, Id, Key, Painter, Pos2, Rect,
    ResizeDirection, Response, Sense, Shadow, Stroke, Ui, UiBuilder, Vec2, ViewportCommand, WidgetInfo, Role,
    emath::easing::cubic_out, pos2, vec2,
};

use crate::ops::{self, Entry, SortBy};
use crate::search::{KINDS, Only};
use crate::thumbs::Made;
use crate::{Act, App, name_of};

const SIDEBAR: f32 = 214.0;
const TITLE: f32 = 40.0;
const ROW: f32 = 34.0;
const EDGE: f32 = 6.0;

#[derive(Clone, Copy)]
struct Theme {
    panel: Color32,
    /// Floating pills and fields.
    card: Color32,
    ink: Color32,
    ink_hover: Color32,
    /// Text on something filled with `ink`.
    on_ink: Color32,
    soft: Color32,
    hover: Color32,
    picked: Color32,
    /// Laid over the frosted glass behind the sidebar.
    base: Color32,
}

const LIGHT: Theme = Theme {
    panel: Color32::from_rgb(253, 253, 254),
    card: Color32::WHITE,
    ink: Color32::from_rgb(28, 30, 36),
    ink_hover: Color32::from_rgb(58, 61, 70),
    on_ink: Color32::WHITE,
    soft: Color32::from_rgb(98, 102, 114),
    hover: Color32::from_rgb(244, 244, 247),
    picked: Color32::from_rgb(230, 232, 238),
    base: Color32::from_rgba_premultiplied(118, 118, 118, 118),
};

const DARK: Theme = Theme {
    panel: Color32::from_rgb(29, 30, 34),
    card: Color32::from_rgb(44, 46, 52),
    ink: Color32::from_rgb(234, 235, 240),
    ink_hover: Color32::from_rgb(208, 210, 218),
    on_ink: Color32::from_rgb(24, 25, 29),
    soft: Color32::from_rgb(164, 168, 180),
    hover: Color32::from_rgb(41, 43, 49),
    picked: Color32::from_rgb(58, 62, 74),
    base: Color32::from_rgba_premultiplied(12, 13, 16, 150),
};

/// How dark the colours are, 0 to 255, so that switching can fade.
static DARKNESS: AtomicU8 = AtomicU8::new(0);

fn blend(light: Color32, dark: Color32) -> Color32 {
    match DARKNESS.load(Ordering::Relaxed) {
        0 => light,
        255 => dark,
        d => light.lerp_to_gamma(dark, d as f32 / 255.0),
    }
}

fn t() -> Theme {
    Theme {
        panel: blend(LIGHT.panel, DARK.panel),
        card: blend(LIGHT.card, DARK.card),
        ink: blend(LIGHT.ink, DARK.ink),
        ink_hover: blend(LIGHT.ink_hover, DARK.ink_hover),
        on_ink: blend(LIGHT.on_ink, DARK.on_ink),
        soft: blend(LIGHT.soft, DARK.soft),
        hover: blend(LIGHT.hover, DARK.hover),
        picked: blend(LIGHT.picked, DARK.picked),
        base: blend(LIGHT.base, DARK.base),
    }
}
/// A tint over the panel that makes something stand out.
fn shade(alpha: u8) -> Color32 {
    blend(Color32::from_black_alpha(alpha), Color32::from_white_alpha(alpha))
}
/// The same over the frosted glass.
fn glass(alpha: u8) -> Color32 {
    blend(Color32::from_white_alpha(alpha), Color32::from_white_alpha(alpha / 7))
}

const TILE: Vec2 = vec2(122.0, 138.0);

const SHADOW: Shadow =
    Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_rgba_premultiplied(0, 0, 0, 26) };
const SMALL_SHADOW: Shadow =
    Shadow { offset: [0, 1], blur: 5, spread: 0, color: Color32::from_rgba_premultiplied(0, 0, 0, 28) };

fn text_font() -> FontId {
    FontId::proportional(13.5)
}
fn bold() -> FontId {
    FontId::new(13.5, FontFamily::Name("bold".into()))
}
fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn setup(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let dir = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("Fonts");
    // The second name in each list is the Windows 10 equivalent.
    for (family, files) in [
        (FontFamily::Proportional, ["SegUIVar.ttf", "segoeui.ttf"]),
        (FontFamily::Name("bold".into()), ["seguisb.ttf", "segoeuib.ttf"]),
        (FontFamily::Name("icons".into()), ["SegoeIcons.ttf", "segmdl2.ttf"]),
    ] {
        let mut names = fallback.clone();
        if let Some(bytes) = files.iter().find_map(|f| std::fs::read(dir.join(f)).ok()) {
            let name = format!("{family:?}");
            fonts.font_data.insert(name.clone(), egui::FontData::from_owned(bytes).into());
            names.insert(0, name);
        }
        fonts.families.insert(family, names);
    }
    ctx.set_fonts(fonts);
}

/// Everything that moves goes through the helpers below, so this turns it all on or off.
pub fn set_motion(ctx: &Context, on: bool) {
    ctx.all_styles_mut(|s| s.animation_time = if on { 0.12 } else { 0.0 });
}

fn moving(ctx: &Context) -> bool {
    ctx.global_style().animation_time > 0.0
}

/// 0 to 1 and back, as `on` changes.
fn glide(ctx: &Context, id: Id, on: bool, secs: f32) -> f32 {
    if !moving(ctx) {
        return on as u8 as f32;
    }
    ctx.animate_bool_with_time_and_easing(id, on, secs, cubic_out)
}

/// Follows `value` smoothly.
fn follow(ctx: &Context, id: Id, value: f32, secs: f32) -> f32 {
    if !moving(ctx) {
        return value;
    }
    let now = ctx.input(|i| i.time);
    let (from, to, start) = ctx.data(|d| d.get_temp(id)).unwrap_or((value, value, 0.0));
    let at = from + (to - from) * enter(ctx, (now - start) as f32, secs);
    let next = if to == value { (from, to, start) } else { (at, value, now) };
    ctx.data_mut(|d| d.insert_temp(id, next));
    if to != value {
        ctx.request_repaint();
    }
    at
}

/// Seconds since `key` last changed.
fn since(ctx: &Context, id: Id, key: impl Hash) -> f32 {
    if !moving(ctx) {
        return f32::INFINITY;
    }
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    let (key, now) = (hash.finish(), ctx.input(|i| i.time));
    let start = ctx.data_mut(|d| {
        let last = d.get_temp_mut_or_insert_with(id, || (key, now));
        if last.0 != key {
            *last = (key, now);
        }
        last.1
    });
    // Half a frame ahead, so that the first one already shows something.
    (now - start) as f32 + 0.008
}

/// 0 to 1 in the first `secs`.
fn enter(ctx: &Context, since: f32, secs: f32) -> f32 {
    if since < secs {
        ctx.request_repaint();
    }
    cubic_out((since / secs).clamp(0.0, 1.0))
}

pub fn set_dark(ctx: &Context, dark: f32) {
    DARKNESS.store((dark * 255.0) as u8, Ordering::Relaxed);
    let dark = dark > 0.5;
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| {
        s.visuals.override_text_color = Some(t().ink);
        s.visuals.menu_corner_radius = CornerRadius::same(12);
        s.visuals.window_corner_radius = CornerRadius::same(14);
        s.visuals.popup_shadow = SHADOW;
        s.visuals.window_shadow = SHADOW;
        s.visuals.window_fill = t().panel;
        s.visuals.window_stroke = Stroke::new(1.0, shade(14));
        s.visuals.selection.bg_fill = if dark { Color32::from_rgb(52, 84, 140) } else { Color32::from_rgb(200, 218, 250) };
        s.interaction.selectable_labels = false;
        s.spacing.menu_margin = egui::Margin::same(5);
    });
}

fn turned_icon(p: &Painter, center: Pos2, c: char, size: f32, color: Color32, angle: f32) {
    let galley = p.layout_no_wrap(c.into(), icon_font(size), color);
    let pos = center - galley.size() / 2.0;
    p.add(egui::epaint::TextShape::new(pos, galley, color).with_angle_and_anchor(angle, Align2::CENTER_CENTER));
}

fn icon(p: &Painter, center: Pos2, c: char, size: f32, color: Color32) {
    p.text(center, Align2::CENTER_CENTER, c, icon_font(size), color);
}

/// One line, vertically centred on `left`, ending in "…" when too long. Returns its width.
fn line(p: &Painter, left: Pos2, width: f32, text: &str, font: FontId, color: Color32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    let galley = p.layout_job(job);
    let size = galley.size();
    p.galley(left - vec2(0.0, size.y / 2.0), galley, color);
    size.x
}

/// Like `line`, but a long text fades out at the end.
fn fading(p: &Painter, left: Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let galley = p.layout_no_wrap(text.to_owned(), font, color);
    let size = galley.size();
    let rect = Rect::from_min_size(left - vec2(0.0, size.y / 2.0), vec2(size.x.min(width.max(0.0)), size.y));
    let steps = if size.x > width { 12 } else { 0 };
    let solid = rect.right() - steps as f32 * 2.0;
    let part = |from: f32, to: f32, a: f32| {
        let clip = Rect::from_x_y_ranges(from..=to, rect.y_range()).intersect(p.clip_rect());
        p.with_clip_rect(clip).galley(rect.min, galley.clone(), color.gamma_multiply(a));
    };
    part(rect.left() - 2.0, if steps == 0 { rect.right() + 2.0 } else { solid }, 1.0);
    for i in 0..steps {
        let x = solid + i as f32 * 2.0;
        part(x, x + 2.0, 1.0 - (i + 1) as f32 / (steps + 1) as f32);
    }
}

/// A tab that flows into the panel below it.
fn tab_shape(p: &Painter, rect: Rect, color: Color32) {
    const FOOT: f32 = 10.0;
    p.rect_filled(rect, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, color);
    for side in [-1.0, 1.0] {
        let corner = pos2(if side < 0.0 { rect.left() } else { rect.right() }, rect.bottom());
        let round = corner + vec2(side * FOOT, -FOOT);
        let arc: Vec<Pos2> = (0..=10).map(|i| {
            let a = i as f32 / 10.0 * TAU / 4.0;
            round + vec2(-side * a.cos(), a.sin()) * FOOT
        }).collect();
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(corner, color);
        arc.iter().for_each(|&at| mesh.colored_vertex(at, color));
        (1..arc.len() as u32).for_each(|i| mesh.add_triangle(0, i, i + 1));
        p.add(mesh);
        // Meshes have hard edges; this softens the curve.
        p.line(arc, Stroke::new(0.8, color.gamma_multiply(0.6)));
    }
}

fn named(r: Response, label: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    r
}

fn icon_button(ui: &mut Ui, rect: Rect, c: char, label: &str, enabled: bool) -> Response {
    turned_button(ui, rect, c, label, enabled, 0.0)
}

fn turned_button(ui: &mut Ui, rect: Rect, c: char, label: &str, enabled: bool, angle: f32) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(label), if enabled { Sense::click() } else { Sense::hover() });
    let h = glide(ui.ctx(), r.id.with("hover"), enabled && (r.hovered() || r.has_focus()), 0.12);
    ui.painter().rect_filled(rect.shrink(3.0 * (1.0 - h)), 7, shade(if r.is_pointer_button_down_on() { 30 } else { 14 }).gamma_multiply(h));
    let color = if enabled { t().soft.lerp_to_gamma(t().ink, h) } else { shade(60) };
    if angle == 0.0 {
        icon(ui.painter(), rect.center(), c, 13.0, color);
    } else {
        turned_icon(ui.painter(), rect.center(), c, 13.0, color, angle);
    }
    named(r, label).on_hover_text(label)
}

fn folder_icon(p: &Painter, c: Pos2, scale: f32) {
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(c + vec2(x, y) * scale, vec2(w, h) * scale);
    let round = |r: f32| CornerRadius::same((r * scale) as u8);
    p.rect_filled(at(-9.0, -7.0, 8.0, 5.0), round(2.0), Color32::from_rgb(142, 178, 226));
    p.rect_filled(at(-9.0, -5.0, 18.0, 12.0), round(3.0), Color32::from_rgb(142, 178, 226));
    p.rect_filled(at(-7.0, -3.5, 14.0, 6.0), round(1.0), Color32::WHITE);
    p.rect_filled(at(-9.0, -1.0, 18.0, 8.5), round(3.0), Color32::from_rgb(178, 206, 243));
}

/// Up to `rows` lines, the last ending in "…" when there is more.
fn wrapped(p: &Painter, text: &str, width: f32, rows: usize, font: FontId, color: Color32, center: bool) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = rows;
    job.halign = if center { egui::Align::Center } else { egui::Align::Min };
    p.layout_job(job)
}

/// The file's preview fitted into `area`, or its icon until there is one.
fn picture(ui: &Ui, area: Rect, scale: f32, lower: &str, path: &std::path::Path, modified: u64, thumbs: &crate::thumbs::Thumbs) {
    // In steps, so that resizing doesn't make a new picture for every pixel.
    let pixels = (area.width().max(area.height()) * ui.ctx().pixels_per_point() / 64.0).ceil() as u32 * 64;
    let mut shown = 0.0;
    if let Some(Made::Image(image, made)) = thumbs.image(ui.ctx(), path, modified, pixels) {
        shown = if moving(ui.ctx()) { enter(ui.ctx(), made.elapsed().as_secs_f32(), 0.2) } else { 1.0 };
        let size = image.resolution_vec2();
        let fit = (area.width() / size.x).min(area.height() / size.y).min(1.0 / ui.ctx().pixels_per_point());
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(image.id(), Rect::from_center_size(area.center(), size * fit * scale), whole, Color32::WHITE.gamma_multiply(shown));
    }
    if shown < 1.0 {
        let (c, color) = file_icon(lower);
        icon(ui.painter(), area.center(), c, 40.0, color.gamma_multiply(1.0 - shown));
    }
}

fn tile(ui: &Ui, rect: Rect, hover: f32, e: &Entry, path: &std::path::Path, tone: Color32, thumbs: &crate::thumbs::Thumbs) {
    let area = Rect::from_min_size(rect.min + vec2(13.0, 10.0), vec2(TILE.x - 26.0, 80.0));
    if e.is_dir {
        folder_icon(ui.painter(), area.center(), 3.4 * (1.0 + 0.06 * hover));
    } else {
        picture(ui, area, 1.0 + 0.05 * hover, &e.lower, path, e.modified, thumbs);
    }
    let name = wrapped(ui.painter(), &e.label, TILE.x - 16.0, 2, FontId::proportional(12.5), tone, true);
    ui.painter().galley(pos2(rect.center().x, area.bottom() + 7.0), name, tone);
}

fn file_icon(lower: &str) -> (char, Color32) {
    let ext = lower.rsplit_once('.').map_or("", |x| x.1);
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "heic" => ('\u{E8B9}', Color32::from_rgb(52, 142, 110)),
        "mp4" | "mkv" | "mov" | "avi" | "webm" => ('\u{E714}', Color32::from_rgb(178, 82, 140)),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => ('\u{EC4F}', Color32::from_rgb(198, 98, 60)),
        "zip" | "rar" | "7z" | "gz" | "tar" => ('\u{F012}', Color32::from_rgb(168, 124, 40)),
        "pdf" => ('\u{EA90}', Color32::from_rgb(200, 62, 58)),
        "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "cs" | "java" | "html" | "css" | "json" | "toml" => ('\u{E943}', Color32::from_rgb(70, 104, 190)),
        _ => ('\u{E8A5}', t().soft),
    }
}

fn menu_item(ui: &mut Ui, c: char, label: &str, keys: &str, enabled: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(214.0, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    let h = glide(ui.ctx(), r.id.with("hover"), enabled && (r.hovered() || r.has_focus()), 0.08);
    ui.painter().rect_filled(rect, 8, t().hover.gamma_multiply(h));
    let color = if enabled { t().ink } else { shade(80) };
    icon(ui.painter(), rect.left_center() + vec2(17.0, 0.0), c, 13.0, color);
    line(ui.painter(), rect.left_center() + vec2(36.0, 0.0), if keys.is_empty() { 172.0 } else { 120.0 }, label, text_font(), color);
    ui.painter().text(rect.right_center() - vec2(9.0, 0.0), Align2::RIGHT_CENTER, keys, FontId::proportional(11.5), t().soft);
    let clicked = named(r, label).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn file_menu(ui: &mut Ui, e: &Entry, full: &std::path::Path, count: usize, pinned: bool, acts: &mut Vec<Act>) {
    let one = count == 1;
    if menu_item(ui, '\u{E8E5}', "Open", "Enter", true) { acts.push(Act::Open) }
    if !e.is_dir && menu_item(ui, '\u{E7AC}', "Open with…", "", one) { acts.push(Act::OpenWith) }
    let path = std::path::Path::new(&e.name);
    if path.is_absolute() && menu_item(ui, '\u{E8DA}', "Show in folder", "", one) { acts.push(Act::Reveal(path.to_owned())) }
    if e.is_dir && menu_item(ui, '\u{E710}', "Open in new tab", "", one) { acts.push(Act::NewTab(full.to_owned())) }
    if e.is_dir && menu_item(ui, '\u{E718}', if pinned { "Unpin from sidebar" } else { "Pin to sidebar" }, "", one) { acts.push(Act::Pin(full.to_owned())) }
    if e.is_dir && menu_item(ui, '\u{E9D9}', "Count size", "", true) { acts.push(Act::Measure) }
    ui.separator();
    if menu_item(ui, '\u{E8C6}', "Cut", "Ctrl X", true) { acts.push(Act::Cut) }
    if menu_item(ui, '\u{E8C8}', "Copy", "Ctrl C", true) { acts.push(Act::Copy) }
    if menu_item(ui, '\u{E8AC}', "Copy as path", "Ctrl Shift C", true) { acts.push(Act::CopyPath) }
    if menu_item(ui, '\u{F012}', "Zip", "", true) { acts.push(Act::Zip) }
    if !e.is_dir && crate::archive::is_archive(&e.lower) && menu_item(ui, '\u{E8B7}', "Unzip here", "", true) { acts.push(Act::Unzip) }
    if menu_item(ui, '\u{E8AC}', "Rename", "F2", true) { acts.push(Act::Rename) }
    ui.separator();
    if menu_item(ui, '\u{E74D}', "Move to Recycle Bin", "Del", true) { acts.push(Act::Delete) }
    if menu_item(ui, '\u{E946}', "Properties", "Alt Enter", true) { acts.push(Act::Properties) }
    if menu_item(ui, '\u{E712}', "Windows menu", "", true) { acts.push(Act::FullMenu) }
}

impl App {
    pub fn draw(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let full = ui.ctx().content_rect();
        {
            let mut zones = self.zones.borrow_mut();
            zones.areas.clear();
            zones.scale = ui.ctx().pixels_per_point();
        }
        let dark = glide(ui.ctx(), Id::unique("dark"), self.set.dark, 0.25);
        if DARKNESS.load(Ordering::Relaxed) != (dark * 255.0) as u8 {
            set_dark(ui.ctx(), dark);
        }
        ui.painter().rect_filled(full, 0, t().base);
        self.title_bar(ui, full, acts);
        self.sidebar(ui, Rect::from_min_max(full.min + vec2(0.0, TITLE), pos2(full.left() + SIDEBAR, full.bottom())), acts);
        let panel = Rect::from_min_max(full.min + vec2(SIDEBAR, TITLE), full.max - vec2(EDGE, EDGE));
        ui.painter().rect_filled(panel, 10, t().panel);
        ui.scope_builder(UiBuilder::new().max_rect(panel.shrink2(vec2(16.0, 0.0))), |ui| self.content(ui, acts));
        if self.renaming.is_some() || self.renaming_many.is_some() {
            self.zones.borrow_mut().areas.clear();
        }
        if let Some(over) = self.zones.borrow().over {
            let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("drop")));
            let a = enter(ui.ctx(), since(ui.ctx(), Id::unique("drop"), format!("{over:?}")), 0.12);
            p.rect(over.expand(4.0 * (1.0 - a)), 9, Color32::from_rgba_unmultiplied(60, 120, 230, 22).gamma_multiply(a), Stroke::new(1.5, Color32::from_rgb(60, 120, 230).gamma_multiply(a)), egui::StrokeKind::Inside);
        }
        self.rename_dialog(ui.ctx());
        self.rename_many_dialog(ui.ctx(), acts);
        self.toast(ui, panel);
        resize_edges(ui, full);
    }

    fn title_bar(&mut self, ui: &mut Ui, full: Rect, acts: &mut Vec<Act>) {
        let bar = Rect::from_min_size(full.min, vec2(full.width(), TITLE));
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        // Registered first so tabs and buttons on top of it win the click.
        let drag = ui.interact(bar, ui.scope_id().with("titlebar"), Sense::CLICK | Sense::DRAG);
        if drag.double_clicked() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        line(ui.painter(), bar.left_center() + vec2(20.0, 2.0), 120.0, "Files", bold(), t().ink);

        let gear = Rect::from_center_size(pos2(full.left() + SIDEBAR - 26.0, bar.center().y + 2.0), Vec2::splat(28.0));
        let gear = icon_button(ui, gear, '\u{E713}', "Settings", true);
        drop_down(&gear).show(|ui| {
            let mark = |on: bool| if on { '\u{E73E}' } else { ' ' };
            if menu_item(ui, mark(!self.set.grid), "List", "Ctrl 1", true) { acts.push(Act::Grid(false)) }
            if menu_item(ui, mark(self.set.grid), "Grid with pictures", "Ctrl 2", true) { acts.push(Act::Grid(true)) }
            ui.separator();
            if menu_item(ui, mark(self.set.preview), "Preview pane", "Space", true) { acts.push(Act::Preview) }
            if menu_item(ui, mark(self.set.hidden), "Hidden files", "Ctrl H", true) { acts.push(Act::Hidden) }
            if menu_item(ui, mark(self.set.dark), "Dark mode", "Ctrl D", true) { acts.push(Act::Dark) }
        });

        let mut x = bar.right();
        for (c, label, cmd) in [
            ('\u{E8BB}', "Close", ViewportCommand::Close),
            (if maximized { '\u{E923}' } else { '\u{E922}' }, "Maximize", ViewportCommand::Maximized(!maximized)),
            ('\u{E921}', "Minimize", ViewportCommand::Minimized(true)),
        ] {
            x -= 44.0;
            let rect = Rect::from_min_size(pos2(x, bar.top()), vec2(44.0, 32.0));
            let r = named(ui.interact(rect, ui.scope_id().with(label), Sense::click()), label);
            let close = label == "Close";
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(rect, 0, if close { Color32::from_rgb(200, 50, 45) } else { shade(18) }.gamma_multiply(h));
            icon(ui.painter(), rect.center(), c, 10.0, if close { t().ink.lerp_to_gamma(Color32::WHITE, h) } else { t().ink });
            if r.clicked() {
                ui.ctx().send_viewport_cmd(cmd);
            }
        }

        // Clear of the round corner of the panel.
        let left = full.left() + SIDEBAR + 18.0;
        let width = ((x - 44.0 - left) / self.tabs.len() as f32).clamp(36.0, 180.0);
        let place = |at: f32| Rect::from_min_size(pos2(left + at * width, bar.top() + 7.0), vec2(width, bar.height() - 7.0));
        let front_at = follow(ui.ctx(), Id::unique("front tab"), self.active as f32, 0.26);
        let front = place(front_at);
        if front.right() <= x - 40.0 {
            tab_shape(ui.painter(), front, t().panel);
        }
        let mut last = 0.0;
        for (i, tab) in self.tabs.iter().enumerate() {
            let id = Id::unique(("tab", tab.id));
            let new = enter(ui.ctx(), since(ui.ctx(), id.with("new"), ()), 0.18);
            let rect = place(follow(ui.ctx(), id.with("at"), i as f32, 0.26)).translate(vec2(0.0, 12.0 * (1.0 - new)));
            if rect.right() > x - 40.0 {
                break;
            }
            let title = tab.title();
            self.zones.borrow_mut().areas.push((rect, Some(tab.path.clone())));
            let r = named(ui.interact(rect, ui.scope_id().with(("tab", tab.id)), Sense::click()), &title);
            let on = i == self.active;
            let h = glide(ui.ctx(), id.with("hover"), r.hovered() && !on, 0.12);
            ui.painter().rect_filled(rect.shrink2(vec2(3.0, 4.0)), 9, glass(90).gamma_multiply(h));
            // Lines between the tabs at the back only.
            let apart = (i as f32 - front_at).abs().min((i as f32 - front_at - 1.0).abs()).min(1.0);
            if i > 0 {
                let a = apart * (1.0 - h.max(last)) * new;
                ui.painter().vline(rect.left(), rect.shrink2(vec2(0.0, 9.0)).y_range(), Stroke::new(1.0, shade(44).gamma_multiply(a)));
            }
            last = h;
            folder_icon(ui.painter(), rect.left_center() + vec2(20.0, 0.0), 1.0);
            let shown = width > 80.0 && (on || r.contains_pointer());
            let room = width - 46.0 - 20.0 * glide(ui.ctx(), id.with("room"), shown, 0.14);
            let tone = t().soft.lerp_to_gamma(t().ink, glide(ui.ctx(), id.with("front"), on, 0.2).max(h));
            fading(ui.painter(), rect.left_center() + vec2(37.0, 0.0), room, &title, text_font(), tone);
            let closing = shown && {
                let c = Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), Vec2::splat(20.0));
                let b = named(ui.interact(c, ui.scope_id().with(("close", tab.id)), Sense::click()), "Close tab");
                if b.hovered() {
                    ui.painter().rect_filled(c, 6, shade(16));
                }
                icon(ui.painter(), c.center(), '\u{E711}', 9.0, t().soft);
                b.clicked()
            };
            r.context_menu(|ui| {
                if menu_item(ui, '\u{E8C8}', "Same folder in new tab", "", true) { acts.push(Act::NewTab(tab.path.clone())) }
                ui.separator();
                if menu_item(ui, '\u{E711}', "Close tab", "", true) { acts.push(Act::CloseTab(i)) }
                if menu_item(ui, ' ', "Close other tabs", "", self.tabs.len() > 1) {
                    acts.extend((0..self.tabs.len()).rev().filter(|j| *j != i).map(Act::CloseTab));
                }
            });
            if closing || r.middle_clicked() {
                acts.push(Act::CloseTab(i));
            } else if r.clicked() {
                acts.push(Act::SelectTab(i));
            }
        }
        let count = follow(ui.ctx(), Id::unique("tab count"), self.tabs.len() as f32, 0.26);
        let plus = pos2((left + count * width + 20.0).min(x - 20.0), bar.center().y + 3.0);
        if icon_button(ui, Rect::from_center_size(plus, Vec2::splat(26.0)), '\u{E710}', "New tab (Ctrl T)", true).clicked() {
            acts.push(Act::NewTab(self.tabs[self.active].path.clone()));
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, area: Rect, acts: &mut Vec<Act>) {
        let ui = &mut ui.new_child(UiBuilder::new().max_rect(area));
        ui.set_clip_rect(area);
        if ui.rect_contains_pointer(area) {
            self.side_scroll -= ui.input(|i| i.smooth_scroll_delta().y);
        }
        self.side_scroll = self.side_scroll.clamp(0.0, (self.side_height - area.height()).max(0.0));
        let top = area.top() + 4.0 - self.side_scroll;
        let mut y = top;
        let row = |y: &mut f32, h: f32| {
            let r = Rect::from_min_size(pos2(area.left() + 10.0, *y), vec2(area.width() - 20.0, h));
            *y += h + 2.0;
            r
        };
        let new = row(&mut y, 32.0);
        let r = named(ui.interact(new, ui.scope_id().with("new"), Sense::click()), "New");
        let menu = drop_down(&r);
        let open = glide(ui.ctx(), r.id.with("open"), menu.is_open(), 0.15);
        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
        ui.painter().rect_filled(new, 9, shade(15 + (11.0 * h) as u8));
        turned_icon(ui.painter(), new.left_center() + vec2(16.0, 0.0), '\u{E710}', 11.0, t().ink, open * TAU / 4.0);
        line(ui.painter(), new.left_center() + vec2(34.0, 0.0), 100.0, "New", text_font(), t().ink);
        turned_icon(ui.painter(), new.right_center() - vec2(16.0, 0.0), '\u{E70D}', 9.0, t().soft, open * TAU / 2.0);
        menu.show(|ui| {
            if menu_item(ui, '\u{E8F4}', "Folder", "Ctrl Shift N", true) { acts.push(Act::NewFolder) }
            if menu_item(ui, '\u{E8A5}', "Text file", "", true) { acts.push(Act::NewFile) }
            if menu_item(ui, '\u{E737}', "Tab", "Ctrl T", true) { acts.push(Act::NewTab(self.tabs[self.active].path.clone())) }
            ui.separator();
            if menu_item(ui, '\u{E756}', "Terminal here", "", true) { acts.push(Act::Terminal) }
        });
        y += 8.0;

        let here = &self.tabs[self.active].path;
        // `top` is the place, pin or drive this is under; the same folder can be under several.
        let item = |ui: &mut Ui, acts: &mut Vec<Act>, rect: Rect, c: char, label: &str, path: &PathBuf, pinned: bool, space: Option<(u64, u64)>, top: Option<&PathBuf>| {
            if !rect.intersects(area) {
                return;
            }
            let id = ui.scope_id().with(("place", path, pinned, top));
            let r = named(ui.interact(rect, id, Sense::click()), label);
            self.zones.borrow_mut().areas.push((rect.intersect(area), Some(path.clone())));
            let on = glide(ui.ctx(), r.id.with("on"), here == path, 0.18);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            if on > 0.0 {
                let mut shadow = SMALL_SHADOW;
                shadow.color = shadow.color.gamma_multiply(on);
                ui.painter().add(shadow.as_shape(rect, 9));
            }
            ui.painter().rect_filled(rect, 9, glass(80).gamma_multiply(h * (1.0 - on)));
            ui.painter().rect_filled(rect, 9, glass(215).gamma_multiply(on));
            let middle = rect.left_center() - vec2(0.0, if space.is_some() { 5.0 } else { 0.0 });
            // The icon turns into an arrow under the mouse, which opens the folder here.
            let is_open = self.tree.contains_key(path);
            let at = middle + vec2(18.0, 0.0);
            let words = format!("{} {label}", if is_open { "Collapse" } else { "Expand" });
            let arrow = named(ui.interact(Rect::from_center_size(at, vec2(26.0, 26.0)), id.with("arrow"), Sense::click()), &words);
            let near = glide(ui.ctx(), id.with("near"), r.contains_pointer() || arrow.has_focus(), 0.12);
            let turn = glide(ui.ctx(), id.with("turn"), is_open, 0.16);
            icon(ui.painter(), at, c, 14.0, t().ink.gamma_multiply(1.0 - near));
            turned_icon(ui.painter(), at, '\u{E76C}', 10.0, t().ink.gamma_multiply(near), turn * TAU / 4.0);
            let mut room = rect.width() - 46.0;
            if space.is_none() && let Some(&count) = self.counts.get(path).filter(|n| **n > 0) {
                let text = if count > 9999 { "9999+".into() } else { count.to_string() };
                let text = ui.painter().layout_no_wrap(text, FontId::proportional(11.0), t().soft);
                let pill = Rect::from_center_size(rect.right_center() - vec2(8.0 + text.size().x.max(12.0) / 2.0 + 5.0, 0.0), vec2(text.size().x.max(12.0) + 10.0, 18.0));
                ui.painter().rect_filled(pill, 6, shade(16));
                ui.painter().galley(pill.center() - text.size() / 2.0, text, t().soft);
                room -= pill.width() + 8.0;
            }
            let w = line(ui.painter(), middle + vec2(38.0, 0.0), room, label, text_font(), t().ink);
            if let Some((free, total)) = space {
                line(ui.painter(), middle + vec2(46.0 + w, 0.5), rect.width() - w - 52.0, &format!("{} free", ops::human_size(free)), FontId::proportional(11.0), t().soft);
                let bar = Rect::from_min_size(middle + vec2(38.0, 12.0), vec2(rect.width() - 50.0, 3.0));
                let used = 1.0 - free as f32 / total.max(1) as f32;
                let grown = enter(ui.ctx(), since(ui.ctx(), r.id.with("bar"), ()), 0.6);
                let long = follow(ui.ctx(), r.id.with("used"), used, 0.4) * grown;
                ui.painter().rect_filled(bar, 2, shade(24));
                let color = if used > 0.9 { Color32::from_rgb(205, 70, 60) } else { Color32::from_rgb(110, 152, 214) };
                ui.painter().rect_filled(bar.with_max_x(bar.left() + bar.width() * long), 2, color);
            }
            if r.middle_clicked() {
                acts.push(Act::NewTab(path.clone()));
            } else if arrow.clicked() || (r.clicked() && here == path && !self.tabs[self.active].search) {
                acts.push(Act::Branch(path.clone()));
            } else if r.clicked() {
                acts.push(Act::Go(path.clone()));
            }
            r.context_menu(|ui| {
                if menu_item(ui, '\u{E710}', "Open in new tab", "", true) { acts.push(Act::NewTab(path.clone())) }
                if menu_item(ui, '\u{E9D9}', "What takes up space", "", true) { acts.extend([Act::Go(path.clone()), Act::Space(true)]) }
                if pinned && menu_item(ui, '\u{E77A}', "Unpin", "", true) { acts.push(Act::Pin(path.clone())) }
            });
        };
        // The open folders under one item, with lines that show what is in what.
        let under = |ui: &mut Ui, acts: &mut Vec<Act>, y: &mut f32, top: &PathBuf, pinned: bool| {
            let mut leaves = vec![];
            self.leaves(ui.ctx(), top, &mut vec![], 1.0, &mut leaves);
            let old = ui.opacity();
            for (path, lines, p) in leaves {
                let whole = row(y, 28.0 * p - 2.0 * (1.0 - p));
                if !whole.intersects(area) {
                    continue;
                }
                // Deep folders stay readable, at the price of a few lines.
                let indent = |level: usize| whole.left() + 18.0 + level.min(5) as f32 * 16.0;
                ui.set_opacity(old * p);
                let stroke = Stroke::new(1.0, shade(38));
                for (level, more) in lines.iter().enumerate() {
                    let last = level + 1 == lines.len();
                    if *more || last {
                        ui.painter().vline(indent(level), whole.top() - 3.0..=if *more { whole.bottom() } else { whole.center().y }, stroke);
                    }
                    if last {
                        ui.painter().hline(indent(level)..=indent(level) + 9.0, whole.center().y, stroke);
                    }
                }
                let c = if self.tree.contains_key(path) { '\u{E838}' } else { '\u{E8B7}' };
                item(ui, acts, whole.with_min_x(indent(lines.len() - 1) + 10.0), c, &name_of(path), path, pinned, None, Some(top));
            }
            ui.set_opacity(old);
        };
        for (label, c, path) in &self.places {
            item(ui, acts, row(&mut y, 30.0), *c, label, path, false, None, None);
            under(ui, acts, &mut y, path, false);
        }
        let bin = row(&mut y, 30.0);
        let r = named(ui.interact(bin, ui.scope_id().with("bin"), Sense::click()), "Recycle Bin");
        ui.painter().rect_filled(bin, 9, glass(80).gamma_multiply(glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12)));
        icon(ui.painter(), bin.left_center() + vec2(18.0, 0.0), '\u{E74D}', 14.0, t().ink);
        line(ui.painter(), bin.left_center() + vec2(38.0, 0.0), 120.0, "Recycle Bin", text_font(), t().ink);
        if r.clicked() {
            acts.push(Act::RecycleBin);
        }
        let head = |ui: &Ui, y: &mut f32, text: &str| {
            *y += 8.0;
            line(ui.painter(), row(y, 24.0).left_center() + vec2(8.0, 0.0), 150.0, text, FontId::proportional(12.0), t().soft);
        };
        if !self.set.pins.is_empty() {
            head(ui, &mut y, "Pinned");
        }
        for path in &self.set.pins {
            item(ui, acts, row(&mut y, 30.0), '\u{E718}', &name_of(path), path, true, None, None);
            under(ui, acts, &mut y, path, true);
        }
        head(ui, &mut y, "Drives");
        for d in &self.drives {
            let space = self.space.get(d).copied();
            item(ui, acts, row(&mut y, if space.is_some() { 38.0 } else { 30.0 }), '\u{EDA2}', &format!("Drive {}", name_of(d)), d, false, space, None);
            under(ui, acts, &mut y, d, false);
        }
        self.side_height = y - top + 12.0;
    }

    /// What is open in `dir`, top to bottom: each folder, whether more follow it on each
    /// level, and how far it has unfolded.
    fn leaves<'a>(&'a self, ctx: &Context, dir: &PathBuf, lines: &mut Vec<bool>, shown: f32, out: &mut Vec<(&'a PathBuf, Vec<bool>, f32)>) {
        let Some(inside) = self.tree.get(dir) else { return };
        // Folders arrive a moment after the click, so that is when they start to unfold.
        let p = shown * enter(ctx, since(ctx, Id::unique(("branch", dir)), inside.is_empty()), 0.18);
        for (i, path) in inside.iter().enumerate() {
            lines.push(i + 1 < inside.len());
            out.push((path, lines.clone(), p));
            // Links can lead back up.
            if lines.len() < 40 {
                self.leaves(ctx, path, lines, p, out);
            }
            lines.pop();
        }
    }

    /// Below the toolbar: what a search is narrowed to, or what the space finder shows.
    fn strip(&self, ui: &mut Ui, area: Rect, acts: &mut Vec<Act>) {
        let tab = &self.tabs[self.active];
        let mut x = area.left() + 4.0;
        let mut chip = |ui: &mut Ui, name: &str, label: &str, on: bool, arrow: bool| {
            let color = if on { t().on_ink } else { t().ink };
            let text = ui.painter().layout_no_wrap(label.into(), FontId::proportional(12.5), color);
            let rect = Rect::from_min_size(pos2(x, area.center().y - 13.0), vec2(text.size().x + if arrow { 38.0 } else { 24.0 }, 26.0));
            x = rect.right() + 6.0;
            let r = named(ui.interact(rect, ui.scope_id().with(("chip", name)), Sense::click()), name);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered() || r.has_focus(), 0.12);
            let on = glide(ui.ctx(), r.id.with("on"), on, 0.16);
            ui.painter().rect_filled(rect, 13, t().hover.lerp_to_gamma(t().picked, h).lerp_to_gamma(t().ink, on));
            ui.painter().galley(pos2(rect.left() + 12.0, rect.center().y - text.size().y / 2.0), text, color);
            if arrow {
                icon(ui.painter(), rect.right_center() - vec2(15.0, 0.0), '\u{E70D}', 8.0, color);
            }
            r
        };
        if !tab.search {
            let drive = name_of(tab.root());
            if chip(ui, "Biggest files", &format!("Biggest files on {drive}"), false, false).clicked() { acts.push(Act::Biggest) }
            if chip(ui, "Close space finder", "Close", false, false).clicked() { acts.push(Act::Space(false)) }
            let total = ops::human_size(tab.entries.iter().map(|e| e.size).sum());
            line(ui.painter(), pos2(x + 8.0, area.center().y), area.right() - x - 8.0, &format!("{total} in here, biggest first. Open a folder to look inside."), FontId::proportional(12.0), t().soft);
            return;
        }
        let only = tab.only;
        let mark = |on: bool, c: char| if on { '\u{E73E}' } else { c };
        let r = chip(ui, "Kind", only.kind.map_or("Any kind", |k| k.name), only.kind.is_some(), true);
        drop_down(&r).show(|ui| {
            if menu_item(ui, mark(only.kind.is_none(), ' '), "Any kind", "", true) { acts.push(Act::Only(Only { kind: None, ..only })) }
            for kind in &KINDS {
                if menu_item(ui, mark(only.kind == Some(kind), kind.icon), kind.name, "", true) { acts.push(Act::Only(Only { kind: Some(kind), ..only })) }
            }
        });
        const SIZES: [(&str, u64); 5] = [("Any size", 0), ("Over 1 MB", 1 << 20), ("Over 10 MB", 10 << 20), ("Over 100 MB", 100 << 20), ("Over 1 GB", 1 << 30)];
        const DAYS: [(&str, u32); 5] = [("Any time", 0), ("Last day", 1), ("Last week", 7), ("Last month", 30), ("Last year", 365)];
        let r = chip(ui, "Size filter", SIZES.iter().find(|s| s.1 == only.bigger).map_or("", |s| s.0), only.bigger > 0, true);
        drop_down(&r).show(|ui| for (label, bigger) in SIZES {
            if menu_item(ui, mark(only.bigger == bigger, ' '), label, "", true) { acts.push(Act::Only(Only { bigger, ..only })) }
        });
        let r = chip(ui, "Date filter", DAYS.iter().find(|s| s.1 == only.days).map_or("", |s| s.0), only.days > 0, true);
        drop_down(&r).show(|ui| for (label, days) in DAYS {
            if menu_item(ui, mark(only.days == days, ' '), label, "", true) { acts.push(Act::Only(Only { days, ..only })) }
        });
        if only != Only::default() && chip(ui, "Clear filters", "Clear", false, false).clicked() { acts.push(Act::Only(Only::default())) }
    }

    fn content(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let mut area = ui.max_rect();
        self.toolbar(ui, Rect::from_min_size(area.min + vec2(0.0, 10.0), vec2(area.width(), 36.0)), acts);

        let open = glide(ui.ctx(), Id::unique("preview"), self.set.preview && area.width() > 560.0, 0.2);
        if open > 0.0 {
            let pane = Rect::from_min_max(pos2(area.right() - 250.0, area.top() + 56.0), area.max - vec2(0.0, 12.0));
            let pane = pane.translate(vec2(266.0 * (1.0 - open), 0.0));
            ui.scope_builder(UiBuilder::new().max_rect(pane), |ui| {
                ui.set_clip_rect(area.expand2(vec2(16.0, 0.0)));
                self.preview(ui, pane);
            });
            area.max.x = (pane.left() - 14.0).min(area.max.x);
        }
        let tab = &self.tabs[self.active];
        let strip = glide(ui.ctx(), Id::unique("strip"), tab.search || tab.space, 0.16);
        if tab.search || tab.space {
            let old = ui.opacity();
            ui.set_opacity(old * strip);
            self.strip(ui, Rect::from_min_size(area.min + vec2(0.0, 52.0), vec2(area.width(), 32.0)), acts);
            ui.set_opacity(old);
        }
        let head = Rect::from_min_size(area.min + vec2(0.0, 56.0 + 32.0 * strip), vec2(area.width(), 28.0));
        // Columns, measured from the right edge.
        let (date_x, size_x) = (area.right() - 260.0, area.right() - 90.0);
        for (label, by, left, right) in [
            ("Name", SortBy::Name, head.left(), date_x - 10.0),
            ("Modified", SortBy::Modified, date_x, size_x - 10.0),
            ("Size", SortBy::Size, size_x, head.right()),
        ] {
            let rect = Rect::from_min_max(pos2(left, head.top()), pos2(right, head.bottom()));
            let r = named(ui.interact(rect, ui.scope_id().with(("sort", label)), Sense::click()), &format!("Sort by {label}"));
            // Results start best match first, not in the folder order.
            let on = self.set.sort == by && strip == 0.0;
            let color = if on || r.hovered() { t().ink } else { t().soft };
            let w = line(ui.painter(), rect.left_center() + vec2(10.0, 0.0), rect.width(), label, FontId::proportional(12.0), color);
            if on {
                let c = if self.set.descending { '\u{E70D}' } else { '\u{E70E}' };
                icon(ui.painter(), rect.left_center() + vec2(w + 20.0, 0.0), c, 8.0, t().soft);
            }
            if r.clicked() {
                acts.push(Act::Sort(by));
            }
        }
        ui.painter().hline(area.x_range(), head.bottom(), Stroke::new(1.0, shade(14)));

        let list = Rect::from_min_max(pos2(area.left(), head.bottom() + 4.0), area.max - vec2(0.0, 32.0));
        self.rows(ui, list, date_x, size_x, acts);

        let tab = &self.tabs[self.active];
        let mut status = match tab.search {
            true if tab.total > tab.visible.len() => format!("Best {} of {} found", tab.visible.len(), tab.total),
            true => format!("{} found", tab.visible.len()),
            false => format!("{} items", tab.visible.len()),
        };
        if !tab.selected.is_empty() {
            status += &format!("  ·  {} selected", tab.selected.len());
        }
        status += &if tab.loading && tab.entries.is_empty() { "  ·  loading…".into() } else { format!("  ·  read in {:.1} ms", tab.took.as_secs_f64() * 1000.0) };
        if tab.space && !tab.search && self.indexing.contains(tab.root()) {
            status += &format!("  ·  reading {}…", name_of(tab.root()));
        }
        if tab.search {
            let names = |roots: Vec<&PathBuf>| roots.iter().map(|r| name_of(r)).collect::<Vec<_>>().join(" ");
            let ready: Vec<_> = tab.roots.iter().filter_map(|r| self.indexes.get(r)?.as_ref()).collect();
            status += &format!("  ·  {} files and folders on {}", ready.iter().map(|i| i.len()).sum::<usize>(), names(tab.roots.iter().collect()));
            let denied: usize = ready.iter().map(|i| i.denied()).sum();
            if denied > 0 {
                status += &format!(", {denied} folders locked by Windows");
            }
            let busy: Vec<_> = tab.roots.iter().filter(|r| self.indexing.contains(*r)).collect();
            if !busy.is_empty() {
                status += &format!("  ·  reading {}…", names(busy));
            }
        }
        if self.zipping > 0 {
            status += "  ·  zipping…";
        }
        line(ui.painter(), pos2(area.left() + 10.0, area.bottom() - 16.0), area.width(), &status, FontId::proportional(12.0), t().soft);
        let on = !tab.selected.is_empty();
        let up = glide(ui.ctx(), Id::unique("action bar"), on, 0.16);
        if up > 0.0 {
            self.action_bar(ui, area, up, on, acts);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, bar: Rect, acts: &mut Vec<Act>) {
        let tab = &self.tabs[self.active];
        let mut x = bar.left();
        for (c, label, enabled, act) in [
            ('\u{E72B}', "Back", !tab.back.is_empty() || tab.search, Act::Back),
            ('\u{E72A}', "Forward", !tab.forward.is_empty(), Act::Forward),
            ('\u{E74A}', "Up", tab.path.parent().is_some(), Act::Up),
            ('\u{E72C}', "Refresh", true, Act::Refresh),
        ] {
            let rect = Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0));
            let turn = if label == "Refresh" { enter(ui.ctx(), since(ui.ctx(), Id::unique("refresh"), self.refreshes), 0.5) * TAU } else { 0.0 };
            if turned_button(ui, rect, c, label, enabled, turn).clicked() {
                acts.push(act);
            }
            x += 32.0;
        }
        let sort = icon_button(ui, Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0)), '\u{E8CB}', "Sort", !tab.search);
        x += 32.0;
        let rect = Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0));
        let space = tab.space && !tab.search;
        ui.painter().rect_filled(rect, 7, t().picked.gamma_multiply(glide(ui.ctx(), Id::unique("space on"), space, 0.16)));
        if icon_button(ui, rect, '\u{EB05}', "What takes up space", !tab.search).clicked() {
            acts.push(Act::Space(!space));
        }
        x += 32.0;
        drop_down(&sort).show(|ui| {
            for (label, by) in [("Name", SortBy::Name), ("Modified", SortBy::Modified), ("Size", SortBy::Size)] {
                let mark = match self.set.sort == by {
                    true if self.set.descending => '\u{E74B}',
                    true => '\u{E74A}',
                    false => ' ',
                };
                if menu_item(ui, mark, label, "", true) { acts.push(Act::Sort(by)) }
            }
            ui.separator();
            if menu_item(ui, '\u{E8CB}', "Reverse order", "", true) { acts.push(Act::Sort(self.set.sort)) }
        });

        let filter = Rect::from_min_max(pos2(bar.right() - (bar.width() * 0.4).min(250.0), bar.top() + 2.0), bar.max - vec2(0.0, 2.0));
        let crumbs = Rect::from_min_max(pos2(x + 8.0, bar.top()), pos2(filter.left() - 12.0, bar.bottom()));
        ui.painter().add(SHADOW.as_shape(crumbs, 18));
        ui.painter().rect_filled(crumbs, 18, t().card);

        // Registered before the folder names, so those win a click.
        let empty = named(ui.interact(crumbs, ui.scope_id().with("type path"), Sense::click()), "Type a path (Ctrl L)");
        if empty.clicked() {
            acts.push(Act::TypePath);
        }
        if let Some(mut text) = self.typing_path.take() {
            let id = ui.scope_id().with("path text");
            let first = ui.memory(|m| !m.had_focus_last_frame(id) && !m.has_focus(id)) && !ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape));
            let edit = ui.put(crumbs.shrink2(vec2(16.0, 8.0)), egui::TextEdit::singleline(&mut text).id(id).frame(egui::Frame::NONE).font(text_font()));
            if first {
                edit.request_focus();
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), id);
            }
            if edit.lost_focus() {
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    acts.push(Act::Typed(text));
                }
            } else {
                self.typing_path = Some(text);
            }
            return self.filter_box(ui, filter, acts);
        }

        // Show the deepest folders that fit, so the current one is always visible.
        let mut parts: Vec<_> = tab.path.ancestors().collect();
        let widths: Vec<f32> = parts.iter().map(|p| ui.painter().layout_no_wrap(name_of(p), text_font(), t().ink).size().x.min(220.0) + 26.0).collect();
        let mut room = crumbs.width() - 20.0;
        let fits = widths.iter().take_while(|w| { room -= **w; room >= 0.0 }).count().max(1);
        parts.truncate(fits);
        let mut x = crumbs.left() + 8.0;
        for (i, part) in parts.iter().enumerate().rev() {
            let rect = Rect::from_min_size(pos2(x, crumbs.top() + 5.0), vec2(widths[i] - 10.0, 26.0));
            let label = name_of(part);
            self.zones.borrow_mut().areas.push((rect, Some(part.to_path_buf())));
            let r = named(ui.interact(rect, ui.scope_id().with(("crumb", i)), Sense::click()), &label);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(rect, 8, t().hover.gamma_multiply(h));
            let (font, color) = if i == 0 { (bold(), t().ink) } else { (text_font(), t().soft) };
            line(ui.painter(), rect.left_center() + vec2(7.0, 0.0), rect.width() - 6.0, &label, font, color);
            if r.clicked() {
                acts.push(Act::Go(part.to_path_buf()));
            }
            let arrow = Rect::from_center_size(rect.right_center() + vec2(5.0, 0.0), vec2(16.0, 26.0));
            let r = named(ui.interact(arrow, ui.scope_id().with(("inside", i)), Sense::click()), &format!("Folders in {label}"));
            let menu = drop_down(&r);
            let open = glide(ui.ctx(), r.id.with("open"), menu.is_open(), 0.15);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12).max(open);
            ui.painter().rect_filled(arrow, 6, t().hover.gamma_multiply(h));
            turned_icon(ui.painter(), arrow.center(), '\u{E76C}', 8.0, t().soft.lerp_to_gamma(t().ink, h), open * TAU / 4.0);
            if r.clicked() {
                acts.push(Act::LookInside(part.to_path_buf()));
            }
            menu.show(|ui| {
                ui.set_width(214.0);
                let folders = match &self.inside {
                    (path, Some(folders)) if path == part => folders,
                    _ => return drop(ui.label("Reading…")),
                };
                if folders.is_empty() {
                    ui.label("No folders in here");
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical().max_height(360.0).show_rows(ui, 30.0, folders.len(), |ui, range| {
                    for path in &folders[range] {
                        let on = tab.path.starts_with(path);
                        if menu_item(ui, if on { '\u{E73E}' } else { '\u{E8B7}' }, &name_of(path), "", true) { acts.push(Act::Go(path.clone())) }
                    }
                });
            });
            x += widths[i];
        }

        self.filter_box(ui, filter, acts);
    }

    fn filter_box(&mut self, ui: &mut Ui, filter: Rect, acts: &mut Vec<Act>) {
        ui.painter().rect_filled(filter, 10, t().hover);
        icon(ui.painter(), filter.left_center() + vec2(16.0, 0.0), '\u{E721}', 12.0, t().soft);
        let tab = &mut self.tabs[self.active];
        let (all, drive_name) = (self.set.all_drives, name_of(tab.root()));
        let edit = ui.put(
            Rect::from_min_max(filter.min + vec2(30.0, 6.0), filter.max - vec2(96.0, 6.0)),
            egui::TextEdit::singleline(&mut tab.filter).frame(egui::Frame::NONE).font(text_font())
                .hint_text(if !tab.search { "Filter folder".into() } else if all { "Search all drives".into() } else { format!("Search {drive_name}") }),
        );
        let drive = Rect::from_min_max(pos2(filter.right() - 92.0, filter.top() + 4.0), filter.max - vec2(4.0, 4.0));
        let tip = "Where to search (Ctrl Shift F)";
        let r = named(ui.interact(drive, ui.scope_id().with("where"), Sense::click()), "Where to search").on_hover_text(tip);
        let menu = drop_down(&r);
        let open = glide(ui.ctx(), r.id.with("open"), menu.is_open(), 0.15);
        let on = glide(ui.ctx(), r.id.with("on"), tab.search, 0.16);
        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
        let fill = t().card.lerp_to_gamma(t().picked, h).lerp_to_gamma(t().ink, on);
        let color = t().soft.lerp_to_gamma(t().ink, h).lerp_to_gamma(t().on_ink, on);
        ui.painter().rect_filled(drive, 7, fill);
        let place = if !tab.search { "Folder" } else if all { "All drives" } else { &drive_name };
        ui.painter().text(drive.center() - vec2(8.0, 0.0), Align2::CENTER_CENTER, place, FontId::proportional(11.5), color);
        turned_icon(ui.painter(), drive.right_center() - vec2(11.0, 0.0), '\u{E70D}', 8.0, color, open * TAU / 2.0);
        menu.show(|ui| {
            let mark = |on: bool, c: char| if on { '\u{E73E}' } else { c };
            if menu_item(ui, mark(!tab.search, '\u{E8B7}'), "This folder", "", true) { acts.push(Act::Scope(None)) }
            if menu_item(ui, mark(tab.search && !all, '\u{EDA2}'), &format!("All of {drive_name}"), "", true) { acts.push(Act::Scope(Some(false))) }
            if menu_item(ui, mark(tab.search && all, '\u{E774}'), "All drives", "", true) { acts.push(Act::Scope(Some(true))) }
        });
        if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if tab.search {
                tab.select(0, false, false);
            } else if !tab.filter.is_empty() {
                acts.push(Act::Search(true));
            }
        } else if edit.lost_focus() && tab.search && ui.input(|i| i.key_pressed(Key::Escape)) {
            acts.push(Act::Search(false));
        }
        if std::mem::take(&mut self.focus_filter) {
            edit.request_focus();
        }
        if edit.changed() {
            // Never leave files selected that the filter has just hidden.
            tab.selected.clear();
            (tab.cursor, tab.anchor, tab.scroll_to_cursor) = (0, 0, true);
            if tab.search {
                acts.push(Act::Query);
            } else {
                tab.apply_filter();
            }
        }
    }

    fn rows(&mut self, ui: &mut Ui, area: Rect, date_x: f32, size_x: f32, acts: &mut Vec<Act>) {
        let cut = if self.cut.1 == ops::clip_version() { &self.cut.0[..] } else { &[] };
        let tab = &mut self.tabs[self.active];
        if !tab.search && tab.error.is_none() {
            self.zones.borrow_mut().areas.push((area, Some(tab.path.clone())));
        }
        let background = ui.interact(area, ui.scope_id().with("background"), Sense::CLICK);
        if background.clicked() {
            tab.selected.clear();
        }
        let can_undo = !self.undo.is_empty() && !self.undoing;
        let undo = self.undo.last().map_or("Undo".into(), |u| format!("Undo {}", u.0));
        let can_redo = !self.redo.is_empty() && !self.undoing;
        let redo = self.redo.last().map_or("Redo".into(), |u| format!("Redo {}", u.0));
        let hidden = self.set.hidden;
        background.context_menu(|ui| {
            if menu_item(ui, '\u{E77F}', "Paste", "Ctrl V", ops::clip_has_files()) { acts.push(Act::Paste) }
            if menu_item(ui, '\u{E8F4}', "New folder", "Ctrl Shift N", true) { acts.push(Act::NewFolder) }
            if menu_item(ui, '\u{E8A5}', "New file", "", true) { acts.push(Act::NewFile) }
            if menu_item(ui, '\u{E756}', "Open terminal here", "", true) { acts.push(Act::Terminal) }
            if menu_item(ui, '\u{E8AC}', "Copy folder path", "Ctrl Shift C", true) { acts.push(Act::CopyPath) }
            ui.separator();
            if menu_item(ui, '\u{E7A7}', &undo, "Ctrl Z", can_undo) { acts.push(Act::Undo) }
            if menu_item(ui, '\u{E7A6}', &redo, "Ctrl Y", can_redo) { acts.push(Act::Redo) }
            if menu_item(ui, '\u{E7B3}', if hidden { "Hide hidden files" } else { "Show hidden files" }, "Ctrl H", true) { acts.push(Act::Hidden) }
            if menu_item(ui, '\u{E72C}', "Refresh", "F5", true) { acts.push(Act::Refresh) }
            ui.separator();
            if menu_item(ui, '\u{E946}', "Properties", "Alt Enter", true) { acts.push(Act::Properties) }
            if menu_item(ui, '\u{E712}', "Windows menu", "", true) { acts.push(Act::FullMenu) }
        });
        let reading = tab.search && tab.roots.iter().any(|r| !matches!(self.indexes.get(r), Some(Some(_))));
        if tab.visible.is_empty() && (reading || !tab.loading) {
            let filtered = tab.only != Only::default();
            let (title, detail) = match &tab.error {
                Some(e) => ("Can't open this folder", e.as_str()),
                None if reading => ("Reading your drives", "Only the first search waits. You can type now; files show up as each drive is done."),
                None if tab.search && tab.filter.trim().is_empty() && !filtered => ("Type part of a name", "Or pick a kind, size or date above"),
                None if filtered => ("Nothing found", "Try a wider kind, size or date"),
                None if tab.search => ("No file or folder has that name", "New files show up here by themselves"),
                None if tab.filter.is_empty() => ("This folder is empty", ""),
                None => ("Nothing matches your filter", ""),
            };
            ui.painter().text(area.center(), Align2::CENTER_CENTER, title, bold(), t().ink);
            ui.painter().text(area.center() + vec2(0.0, 22.0), Align2::CENTER_CENTER, detail, text_font(), t().soft);
            return;
        }
        let grid = self.set.grid && !tab.search && !tab.space;
        let measured = tab.space && !tab.search && matches!(self.indexes.get(tab.root()), Some(Some(_)));
        let whole = tab.entries.iter().map(|e| e.size).sum::<u64>().max(1);
        let shown = since(ui.ctx(), Id::unique("list"), (tab.id, tab.entered, grid));
        let columns = if grid { ((area.width() / TILE.x) as usize).max(1) } else { 1 };
        let height = if grid { TILE.y } else { ROW };
        tab.columns = columns;
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll = egui::ScrollArea::vertical().id_salt(("rows", tab.id)).auto_shrink(false);
            if std::mem::take(&mut tab.scroll_to_cursor) {
                let y = (tab.cursor / columns) as f32 * height;
                if y < tab.scroll || tab.cursor == 0 {
                    scroll = scroll.vertical_scroll_offset(y);
                } else if y + height > tab.scroll + area.height() - 56.0 {
                    scroll = scroll.vertical_scroll_offset(y + height + 56.0 - area.height());
                }
            }
            // Empty lines at the end, so the floating bar never covers the last files.
            let spare = if grid { 1 } else { 2 };
            let out = scroll.show_rows(ui, height, tab.visible.len().div_ceil(columns) + spare, |ui, range| {
                let mut strip = Rect::NOTHING;
                let first = range.start;
                for row in range.flat_map(|l| l * columns..(l + 1) * columns) {
                    if row % columns == 0 {
                        strip = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover()).0;
                    }
                    if row >= tab.visible.len() {
                        continue;
                    }
                    // Lines come in one shortly after the other, from where the new folder is.
                    let late = (row / columns - first).min(14) as f32 * 0.006;
                    let p = enter(ui.ctx(), shown - late, 0.16);
                    ui.set_opacity(p);
                    let away = tab.from * (1.0 - p);
                    let rect = if grid { Rect::from_min_size(strip.min + vec2((row % columns) as f32 * TILE.x, 0.0), TILE) } else { strip }.translate(away);
                    let (date_x, size_x) = (date_x + away.x, size_x + away.x);
                    let e = &tab.entries[tab.visible[row]];
                    let path = tab.path.join(&e.name);
                    let picked = tab.selected.contains(&e.name);
                    let r = named(ui.interact(rect, ui.scope_id().with(("file", row)), Sense::CLICK | Sense::DRAG), &e.label);
                    let pill = if grid { rect.shrink(3.0) } else { rect.shrink2(vec2(0.0, 1.0)) };
                    let on = glide(ui.ctx(), r.id.with("on"), picked, 0.1);
                    let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.1);
                    ui.painter().rect_filled(pill, 8, t().hover.gamma_multiply(h * (1.0 - on)));
                    ui.painter().rect_filled(pill, 8, t().picked.gamma_multiply(on));
                    let faded = !cut.is_empty() && cut.contains(&path);
                    let tone = if faded || e.hidden { t().soft } else { t().ink };
                    if grid {
                        tile(ui, rect, h, e, &path, tone, &self.thumbs);
                    } else {
                        let at = rect.left_center();
                        let size = if e.is_dir {
                            folder_icon(ui.painter(), at + vec2(20.0, 0.0), 1.0);
                            match self.sizes.get(&path) {
                                _ if measured => ops::human_size(e.size),
                                Some(Some(size)) => ops::human_size(*size),
                                Some(None) => "counting…".into(),
                                None => String::new(),
                            }
                        } else {
                            let (c, color) = file_icon(&e.lower);
                            icon(ui.painter(), at + vec2(20.0, 0.0), c, 15.0, color);
                            ops::human_size(e.size)
                        };
                        line(ui.painter(), pos2(size_x + 10.0, at.y), 78.0, &size, FontId::proportional(12.5), t().soft);
                        let mut room = date_x - at.x - 50.0;
                        if measured {
                            let share = e.size as f32 / whole as f32;
                            let bar = Rect::from_min_size(pos2(date_x - 150.0, at.y - 3.0), vec2(90.0, 6.0));
                            let long = follow(ui.ctx(), r.id.with("share"), share, 0.3) * p;
                            ui.painter().rect_filled(bar, 3, shade(18));
                            ui.painter().rect_filled(bar.with_max_x(bar.left() + bar.width() * long), 3, Color32::from_rgb(110, 152, 214));
                            line(ui.painter(), pos2(bar.right() + 8.0, at.y), 40.0, &format!("{:.0}%", share * 100.0), FontId::proportional(12.0), t().soft);
                            room -= 156.0;
                        }
                        if tab.search {
                            let w = line(ui.painter(), at + vec2(40.0, 0.0), room * 0.6, &e.label, text_font(), tone) + 12.0;
                            let folder = path.parent().map_or(String::new(), |p| p.display().to_string());
                            line(ui.painter(), at + vec2(40.0 + w, 0.0), room - w, &folder, FontId::proportional(12.0), t().soft);
                        } else {
                            line(ui.painter(), at + vec2(40.0, 0.0), room, &e.label, text_font(), tone);
                        }
                        line(ui.painter(), pos2(date_x + 10.0, at.y), 155.0, &ops::date(e.modified), FontId::proportional(12.5), t().soft);
                    }

                    if e.is_dir {
                        self.zones.borrow_mut().areas.push((rect.intersect(area), Some(path.clone())));
                    }
                    let is_dir = e.is_dir;
                    if r.drag_started_by(egui::PointerButton::Primary) {
                        if !picked {
                            tab.select(row, false, false);
                        }
                        acts.push(Act::Drag);
                    } else if r.double_clicked() {
                        tab.select(row, false, false);
                        acts.push(Act::Open);
                    } else if r.clicked() {
                        // As they were at the click; by the end of a slow frame Shift may be up again.
                        let m = ui.input(|i| i.events.iter().rev().find_map(|e| match e {
                            egui::Event::PointerButton { pressed: false, modifiers, .. } => Some(*modifiers),
                            _ => None,
                        }).unwrap_or(i.modifiers));
                        tab.select(row, m.ctrl, m.shift);
                    } else if r.secondary_clicked() && !picked {
                        tab.select(row, false, false);
                    } else if r.middle_clicked() && is_dir {
                        acts.push(Act::NewTab(path.clone()));
                    }
                    let e = &tab.entries[tab.visible[row]];
                    let pinned = self.set.pins.contains(&path);
                    r.context_menu(|ui| file_menu(ui, e, &path, tab.selected.len(), pinned, acts));
                }
            });
            tab.scroll = out.state.clamped_offset().y;
        });
    }

    /// The pane on the right: what is in the selected file.
    fn preview(&self, ui: &mut Ui, pane: Rect) {
        ui.painter().rect_filled(pane, 12, t().hover);
        let tab = &self.tabs[self.active];
        let picked = tab.row(tab.cursor).filter(|e| tab.selected.len() == 1 && tab.selected.contains(&e.name));
        let Some(e) = picked else {
            let text = if tab.selected.len() > 1 { format!("{} selected", tab.selected.len()) } else { "Select a file to see it here".into() };
            ui.painter().text(pane.center(), Align2::CENTER_CENTER, text, text_font(), t().soft);
            return;
        };
        let path = tab.path.join(&e.name);
        let p = enter(ui.ctx(), since(ui.ctx(), Id::unique("previewed"), &path), 0.18);
        ui.multiply_opacity(p);
        let inner = pane.shrink(14.0).translate(vec2(0.0, 8.0 * (1.0 - p)));
        let mut facts = vec![ops::date(e.modified)];
        match self.sizes.get(&path) {
            Some(Some(size)) => facts.push(ops::human_size(*size)),
            _ if !e.is_dir => facts.push(ops::human_size(e.size)),
            _ => {}
        }
        let name = wrapped(ui.painter(), &e.label, inner.width(), 3, bold(), t().ink, false);
        let below = Rect::from_min_max(pos2(inner.left(), inner.bottom() - name.size().y - 24.0), inner.max);
        let top = Rect::from_min_max(inner.min, pos2(inner.right(), below.top() - 12.0));
        ui.painter().galley(below.min, name, t().ink);
        line(ui.painter(), below.left_bottom() - vec2(0.0, 8.0), inner.width(), &facts.join("  ·  "), FontId::proportional(12.0), t().soft);
        if e.is_dir {
            folder_icon(ui.painter(), top.center(), 5.0);
        } else if let Some(Made::Text(text)) = self.thumbs.text(ui.ctx(), &path, e.modified) {
            let p = ui.painter().with_clip_rect(top.intersect(ui.clip_rect()));
            p.galley(top.min, p.layout(text.to_string(), FontId::monospace(10.5), t().ink, top.width()), t().ink);
        } else {
            picture(ui, top, 1.0, &e.lower, &path, e.modified, &self.thumbs);
        }
    }

    /// The floating bar over the list while something is selected.
    fn action_bar(&self, ui: &mut Ui, area: Rect, up: f32, on: bool, acts: &mut Vec<Act>) {
        let bar = Rect::from_center_size(pos2(area.center().x, area.bottom() - 40.0 - 18.0 * up), vec2(250.0, 44.0));
        if on {
            self.zones.borrow_mut().areas.push((bar, None));
        }
        egui::Area::new(Id::unique("actions")).fixed_pos(bar.min).order(egui::Order::Middle).interactable(on).fade_in(false).show(ui.ctx(), |ui| {
            ui.set_opacity(up);
            ui.allocate_rect(bar, Sense::CLICK);
            ui.painter().add(SHADOW.as_shape(bar, 14));
            ui.painter().rect_filled(bar, 14, t().card);
            let mut x = bar.left() + 24.0;
            for (c, label, enabled, act) in [
                ('\u{E8C6}', "Cut", true, Act::Cut),
                ('\u{E8C8}', "Copy", true, Act::Copy),
                ('\u{E8AC}', "Rename", true, Act::Rename),
                ('\u{E74D}', "Move to Recycle Bin", true, Act::Delete),
            ] {
                if icon_button(ui, Rect::from_center_size(pos2(x, bar.center().y), Vec2::splat(30.0)), c, label, enabled).clicked() {
                    acts.push(act);
                }
                x += 36.0;
            }
            let open = Rect::from_min_max(pos2(bar.right() - 80.0, bar.top() + 7.0), bar.max - vec2(8.0, 7.0));
            let r = named(ui.interact(open, ui.scope_id().with("open"), Sense::click()), "Open");
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(open.expand(h), 9, t().ink.lerp_to_gamma(t().ink_hover, h));
            ui.painter().text(open.center(), Align2::CENTER_CENTER, "Open", bold(), t().on_ink);
            if r.clicked() {
                acts.push(Act::Open);
            }
        });
    }

    fn rename_dialog(&mut self, ctx: &Context) {
        let Some((path, name)) = &mut self.renaming else { return };
        let mut finish = None;
        let modal = egui::Modal::new(Id::unique("rename")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18)).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(egui::RichText::new("Rename").font(bold()));
            ui.add_space(8.0);
            let edit = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Rename").clicked() || enter {
                    finish = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    finish = Some(false);
                }
            });
        });
        if finish == Some(true) {
            if name_of(path) == *name {
                self.renaming = None;
                return;
            }
            match ops::rename(path, name) {
                Ok(new) => {
                    let moves = vec![(path.clone(), new.clone())];
                    self.did("rename", moves);
                    let tab = &mut self.tabs[self.active];
                    // Without this the file would vanish until Windows reports its new name.
                    if tab.search && let Some(Some(index)) = new.ancestors().last().and_then(|r| self.indexes.get(r)) {
                        index.add(new.clone());
                    }
                    let new = if tab.search { Some(new.into_os_string()) } else { new.file_name().map(Into::into) };
                    tab.selected = new.into_iter().collect();
                    self.renaming = None;
                    self.reload_all(ctx);
                }
                // Keep the dialog open so the typed name isn't lost.
                Err(e) => self.say(e.to_string()),
            }
        } else if finish == Some(false) || modal.should_close() {
            self.renaming = None;
        }
    }

    fn rename_many_dialog(&mut self, ctx: &Context, acts: &mut Vec<Act>) {
        let Some((paths, pattern)) = &mut self.renaming_many else { return };
        let mut finish = None;
        let modal = egui::Modal::new(Id::unique("rename many")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18)).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new(format!("Rename {} items", paths.len())).font(bold()));
            ui.label(egui::RichText::new("* is the old name, # is a number").font(FontId::proportional(12.0)).color(t().soft));
            ui.add_space(8.0);
            let edit = ui.add(egui::TextEdit::singleline(pattern).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(6.0);
            for (path, new) in ops::new_names(paths, pattern).iter().take(5) {
                ui.add(egui::Label::new(egui::RichText::new(format!("{}  →  {new}", name_of(path))).font(FontId::proportional(12.0)).color(t().soft)).truncate());
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Rename").clicked() || enter {
                    finish = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    finish = Some(false);
                }
            });
        });
        if finish == Some(true) {
            acts.push(Act::RenameMany(pattern.clone()));
        } else if finish == Some(false) || modal.should_close() {
            self.renaming_many = None;
        }
    }

    fn toast(&mut self, ui: &Ui, panel: Rect) {
        const SHOWN: Duration = Duration::from_secs(5);
        let Some((text, since_when)) = &self.toast else { return };
        let Some(left) = SHOWN.checked_sub(since_when.elapsed()) else {
            self.toast = None;
            return;
        };
        ui.ctx().request_repaint_after(left.saturating_sub(Duration::from_millis(200)));
        let mut p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("toast")));
        let up = enter(ui.ctx(), since(ui.ctx(), Id::unique("toast"), since_when), 0.2);
        let out = if moving(ui.ctx()) { (left.as_secs_f32() / 0.2).min(1.0) } else { 1.0 };
        if out < 1.0 {
            ui.ctx().request_repaint();
        }
        p.set_opacity(up * out);
        let galley = p.layout(text.clone(), text_font(), t().on_ink, 420.0);
        let rect = Rect::from_center_size(pos2(panel.center().x, panel.top() + 80.0 - 14.0 * (1.0 - up * out)), galley.size() + vec2(28.0, 18.0));
        p.rect_filled(rect, 10, t().ink);
        p.galley(rect.min + vec2(14.0, 9.0), galley, t().on_ink);
    }
}

/// A menu that slides out from under what was clicked.
fn drop_down(r: &Response) -> egui::Popup<'_> {
    let menu = egui::Popup::menu(r);
    let out = glide(&r.ctx, r.id.with("out"), menu.is_open(), 0.14);
    menu.gap(4.0 - 10.0 * (1.0 - out))
}

/// The window has no system frame, so its edges must offer resizing themselves.
fn resize_edges(ui: &Ui, full: Rect) {
    if ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let Some(p) = ui.input(|i| i.pointer.hover_pos()) else { return };
    let near = |a: f32, b: f32| (a - b).abs() < 5.0;
    let (l, r, t, b) = (near(p.x, full.left()), near(p.x, full.right()), near(p.y, full.top()), near(p.y, full.bottom()));
    let (dir, cursor) = match (l, r, t, b) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
        (true, ..) => (ResizeDirection::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (ResizeDirection::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeVertical),
        (_, _, _, true) => (ResizeDirection::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ui.ctx().set_cursor_icon(cursor);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}
