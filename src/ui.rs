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

use eframe::egui::emath::GuiRounding as _;
use eframe::egui::text::{LayoutJob, TextFormat};

use crate::dig::{self, Dig};
use crate::keys::{self, Changed};
use crate::ops::{self, Entry, GroupBy, SortBy};
use crate::search::{KINDS, Only};
use crate::thumbs::Made;
use crate::update::Update;
use crate::{Act, App, HEADING, name_of};

/// The colours for labels. Kept by their place, so new ones go at the end.
pub const LABELS: [(&str, Color32); 6] = [
    ("Red", Color32::from_rgb(214, 74, 66)), ("Orange", Color32::from_rgb(232, 142, 48)), ("Yellow", Color32::from_rgb(222, 190, 50)),
    ("Green", Color32::from_rgb(76, 166, 92)), ("Blue", Color32::from_rgb(66, 126, 224)), ("Purple", Color32::from_rgb(150, 96, 206)),
];
/// The least a column of the column view needs.
const COLUMN: f32 = 190.0;
const MOST_SQUARES: usize = 150;

const SIDEBAR: f32 = 228.0;
const TITLE: f32 = 50.0;
/// Where the side bar starts, below the name.
const NAME: f32 = 76.0;
const ROW: f32 = 34.0;
const LOW_ROW: f32 = 26.0;
const EDGE: f32 = 8.0;
/// From the edge of the files' panel to what is in it. The tabs and the window's buttons line up with that.
const INSET: f32 = 16.0;
/// The round corners of the big pieces.
const ROUND: f32 = 18.0;
/// How long changing tabs or folders takes.
const PAGE: f32 = 0.32;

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
    /// Laid over the frosted glass.
    base: Color32,
}

/// With a solid panel behind the files.
const PLAIN_LIGHT: Theme = Theme {
    soft: Color32::from_rgb(98, 102, 114),
    hover: Color32::from_rgb(244, 244, 247),
    picked: Color32::from_rgb(230, 232, 238),
    ..LIGHT
};

const PLAIN_DARK: Theme = Theme {
    soft: Color32::from_rgb(164, 168, 180),
    hover: Color32::from_rgb(41, 43, 49),
    picked: Color32::from_rgb(58, 62, 74),
    ..DARK
};

const LIGHT: Theme = Theme {
    panel: Color32::from_rgb(253, 253, 254),
    card: Color32::WHITE,
    ink: Color32::from_rgb(14, 15, 20),
    ink_hover: Color32::from_rgb(58, 61, 70),
    on_ink: Color32::WHITE,
    soft: Color32::from_rgb(28, 30, 38),
    hover: Color32::from_black_alpha(14),
    picked: Color32::from_black_alpha(34),
    base: Color32::from_rgba_premultiplied(56, 56, 56, 56),
};

const DARK: Theme = Theme {
    panel: Color32::from_rgb(29, 30, 34),
    card: Color32::from_rgb(44, 46, 52),
    ink: Color32::from_rgb(246, 247, 250),
    ink_hover: Color32::from_rgb(208, 210, 218),
    on_ink: Color32::from_rgb(24, 25, 29),
    soft: Color32::from_rgb(218, 220, 227),
    hover: Color32::from_rgba_premultiplied(18, 18, 18, 18),
    picked: Color32::from_rgba_premultiplied(42, 42, 42, 42),
    base: Color32::from_rgba_premultiplied(4, 5, 7, 68),
};

/// How dark the colours are, 0 to 255, so that switching can fade.
static DARKNESS: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// Whether the files lie on the glass too, or on a solid panel.
    static GLASS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}


fn blend(light: Color32, dark: Color32) -> Color32 {
    match DARKNESS.load(Ordering::Relaxed) {
        0 => light,
        255 => dark,
        d => light.lerp_to_gamma(dark, d as f32 / 255.0),
    }
}

fn t() -> Theme {
    let (light, dark) = if GLASS.get() { (LIGHT, DARK) } else { (PLAIN_LIGHT, PLAIN_DARK) };
    Theme {
        panel: blend(light.panel, dark.panel),
        card: blend(light.card, dark.card),
        ink: blend(light.ink, dark.ink),
        ink_hover: blend(light.ink_hover, dark.ink_hover),
        on_ink: blend(light.on_ink, dark.on_ink),
        soft: blend(light.soft, dark.soft),
        hover: blend(light.hover, dark.hover),
        picked: blend(light.picked, dark.picked),
        base: blend(light.base, dark.base),
    }
}
/// A tint over the panel that makes something stand out.
fn shade(alpha: u8) -> Color32 {
    blend(Color32::from_black_alpha(alpha), Color32::from_white_alpha(alpha))
}
/// Small words on the glass, where anything can be behind them.
fn glass_soft() -> Color32 {
    blend(LIGHT.soft, DARK.soft)
}
/// The little pictures in the side bar.
fn accent() -> Color32 {
    blend(Color32::from_rgb(0, 98, 224), Color32::from_rgb(92, 172, 255))
}
/// The same over the frosted glass.
fn glass(alpha: u8) -> Color32 {
    blend(Color32::from_white_alpha(alpha), Color32::from_white_alpha(alpha / 7))
}

const TILE: Vec2 = vec2(122.0, 138.0);

const SHADOW: Shadow =
    Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_rgba_premultiplied(0, 0, 0, 26) };
const LENS_SHADOW: Shadow =
    Shadow { offset: [0, 3], blur: 14, spread: 0, color: Color32::from_rgba_premultiplied(0, 0, 0, 30) };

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

pub fn set_theme(ctx: &Context, glass: bool, dark: f32) {
    GLASS.set(glass);
    DARKNESS.store((dark * 255.0) as u8, Ordering::Relaxed);
    let dark = dark > 0.5;
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| {
        s.visuals.override_text_color = Some(t().ink);
        s.visuals.menu_corner_radius = CornerRadius::same(16);
        s.visuals.window_corner_radius = CornerRadius::same(18);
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

/// Behind the place shown in the side bar.
fn side_pill(p: &Painter, rect: Rect, opacity: f32) {
    let mut p = p.clone();
    p.multiply_opacity(opacity);
    lens(&p, rect, 12.0, glass(190));
}

/// What lies on the files' panel: a lens on glass, else the plain colour.
fn plate(p: &Painter, rect: Rect, plain: Color32, clear: Color32) {
    if GLASS.get() {
        lens(p, rect, ROUND, clear);
    } else {
        p.rect_filled(rect, ROUND, plain);
    }
}

/// A piece of clear, thick glass that floats: a soft shadow, and edges that catch the light.
fn lens(p: &Painter, rect: Rect, radius: f32, fill: Color32) {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    p.add(LENS_SHADOW.as_shape(rect, radius));
    p.rect_filled(rect, radius, fill);
    p.rect_stroke(rect, radius, Stroke::new(1.0, blend(Color32::from_black_alpha(16), Color32::from_black_alpha(70))), egui::StrokeKind::Outside);
    let strength = blend(Color32::WHITE, Color32::from_white_alpha(120));
    // How far in from the edge, and how bright there.
    const RINGS: [(f32, f32); 5] = [(0.0, 0.0), (0.6, 1.0), (1.4, 0.45), (3.0, 0.14), (8.0, 0.0)];
    const STEPS: usize = 10;
    let inner = rect.shrink(radius);
    let corners = [(inner.right_bottom(), 0.0), (inner.left_bottom(), 1.0), (inner.left_top(), 2.0), (inner.right_top(), 3.0)];
    let mut mesh = egui::Mesh::default();
    for (center, turn) in corners {
        for step in 0..=STEPS {
            let out = Vec2::angled((turn + step as f32 / STEPS as f32) * TAU / 4.0);
            // From the top left, and out again at the bottom right, as in a real lens.
            let lit = 0.3 + 0.7 * out.dot(vec2(-0.5, -0.866)).abs().powi(2);
            for (deep, bright) in RINGS {
                mesh.colored_vertex(center + out * (radius - deep.min(radius)), strength.gamma_multiply(bright * lit));
            }
        }
    }
    let (rings, all) = (RINGS.len() as u32, mesh.vertices.len() as u32);
    for at in (0..all).filter(|at| at % rings + 1 < rings) {
        let next = (at + rings) % all;
        mesh.add_triangle(at, at + 1, next);
        mesh.add_triangle(at + 1, next, next + 1);
    }
    p.add(mesh);
}

/// One of our own pictures, read only once.
fn our_picture(ctx: &Context, name: &str, png: &[u8]) -> egui::TextureHandle {
    let id = Id::unique(("picture", name));
    ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let png = eframe::icon_data::from_png_bytes(png).expect("our own picture");
        let image = egui::ColorImage::from_rgba_unmultiplied([png.width as usize, png.height as usize], &png.rgba);
        let smooth = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
        let picture = ctx.load_texture(name, image, smooth);
        ctx.data_mut(|d| d.insert_temp(id, picture.clone()));
        picture
    })
}

/// "FROSTY FILES BY ATHARVA" in letters of its own, which are in no font.
fn name(ui: &Ui, at: Pos2) {
    let picture = our_picture(ui.ctx(), "name", include_bytes!("../docs/name.png"));
    // Drawn 4 times as big as it is shown, for sharp screens.
    let rect = Rect::from_min_size(at, picture.resolution_vec2() / 4.0);
    ui.painter().image(picture.id(), rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), t().ink);
}

/// How many shapes are in this layer by now.
fn drawn(ui: &Ui) -> usize {
    ui.ctx().graphics(|g| g.get(ui.layer_id()).map_or(0, |l| l.all_entries().len()))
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
    const FOOT: f32 = EDGE;
    // Between two pixels, a thin line would show between the tab and its feet.
    let rect = rect.round_to_pixels(p.pixels_per_point());
    p.rect_filled(rect, CornerRadius { nw: 17, ne: 17, sw: 0, se: 0 }, color);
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

/// News at the bottom of the side bar; a click does the next step, if there is one.
fn sign(ui: &mut Ui, rect: Rect, title: &str, below: &str, step: Option<(char, Act)>, acts: &mut Vec<Act>) {
    let blue = LABELS[4].1;
    let r = ui.interact(rect, ui.scope_id().with(("sign", title)), if step.is_some() { Sense::click() } else { Sense::hover() });
    let r = named(r, &format!("{title}. {below}"));
    let h = glide(ui.ctx(), r.id.with("hover"), step.is_some() && (r.hovered() || r.has_focus()), 0.12);
    ui.painter().rect_filled(rect, 10, blue.gamma_multiply(0.14 + 0.08 * h));
    line(ui.painter(), rect.left_center() + vec2(12.0, -9.0), rect.width() - 56.0, title, text_font(), t().ink);
    line(ui.painter(), rect.left_center() + vec2(12.0, 9.0), rect.width() - 56.0, below, FontId::proportional(12.0), t().soft);
    let at = rect.right_center() - vec2(24.0, 0.0);
    let Some((c, act)) = step else {
        egui::Spinner::new().size(18.0).color(blue).paint_at(ui, Rect::from_center_size(at, Vec2::splat(18.0)));
        return;
    };
    ui.painter().circle_filled(at, 14.0 + h, blue);
    icon(ui.painter(), at, c, 13.0, Color32::WHITE);
    if r.clicked() {
        acts.push(act);
    }
}

fn icon_button(ui: &mut Ui, rect: Rect, c: char, label: &str, enabled: bool) -> Response {
    turned_button(ui, rect, c, label, enabled, 0.0)
}

fn turned_button(ui: &mut Ui, rect: Rect, c: char, label: &str, enabled: bool, angle: f32) -> Response {
    let r = ui.interact(rect, ui.scope_id().with(label), if enabled { Sense::click() } else { Sense::hover() });
    let h = glide(ui.ctx(), r.id.with("hover"), enabled && (r.hovered() || r.has_focus()), 0.12);
    ui.painter().rect_filled(rect.shrink(3.0 * (1.0 - h)), 16, shade(if r.is_pointer_button_down_on() { 30 } else { 14 }).gamma_multiply(h));
    let color = if enabled { glass_soft().lerp_to_gamma(t().ink, h) } else { shade(60) };
    if angle == 0.0 {
        icon(ui.painter(), rect.center(), c, 13.0, color);
    } else {
        turned_icon(ui.painter(), rect.center(), c, 13.0, color, angle);
    }
    named(r, label).on_hover_text(label)
}

/// Our logo, the frozen folder.
fn folder_icon(p: &Painter, c: Pos2, scale: f32) {
    let small = scale < 1.5;
    let picture = if small { our_picture(p.ctx(), "small", include_bytes!("../docs/small.png")) } else { our_picture(p.ctx(), "ice", include_bytes!("../docs/icon.png")) };
    let size = Vec2::splat(if small { 26.0 * scale } else { 22.0 * scale });
    // On whole pixels, or the small one blurs. Lower, as only the icicles reach the bottom.
    let at = (c - size * vec2(0.5, 0.43)).round_to_pixels(p.pixels_per_point());
    p.image(picture.id(), Rect::from_min_size(at, size), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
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

/// One file or folder in the map.
fn square(p: &Painter, rect: Rect, e: &Entry, hover: f32, on: f32) {
    let color = if e.is_dir { Color32::from_rgb(110, 152, 214) } else { file_icon(&e.lower).1 };
    let fill = t().panel.lerp_to_gamma(color, 0.32 + 0.12 * hover + 0.25 * on);
    p.rect_filled(rect, 5.0f32.min(rect.width().min(rect.height()) / 3.0), fill);
    if on > 0.0 {
        p.rect_stroke(rect, 5, Stroke::new(2.0, color.gamma_multiply(on)), egui::StrokeKind::Inside);
    }
    if rect.width() > 54.0 && rect.height() > 24.0 {
        line(p, rect.min + vec2(8.0, 13.0), rect.width() - 14.0, &e.label, FontId::proportional(12.5), t().ink);
        if rect.height() > 42.0 {
            line(p, rect.min + vec2(8.0, 29.0), rect.width() - 14.0, &ops::human_size(e.size), FontId::proportional(11.0), t().soft);
        }
    }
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

/// The shortcut a command has now.
fn shortcut(ctx: &Context, command: &str) -> String {
    ctx.data(|d| d.get_temp::<Changed>(Id::unique("keys"))).map_or(keys::of(&Changed::new(), command).to_owned(), |k| keys::of(&k, command).to_owned())
}

/// A hint with the shortcut behind it, if there is one.
fn with_keys(ctx: &Context, label: &str, command: &str) -> String {
    let keys = shortcut(ctx, command);
    if keys.is_empty() { label.to_owned() } else { format!("{label} ({keys})") }
}

fn menu_item(ui: &mut Ui, c: char, label: &str, command: &str, enabled: bool) -> bool {
    let keys = &shortcut(ui.ctx(), command);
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

/// A small picture of each theme, to pick one.
fn themes(ui: &mut Ui, now: (bool, bool), acts: &mut Vec<Act>) {
    let row = ui.allocate_exact_size(vec2(214.0, 150.0), Sense::hover()).0;
    line(ui.painter(), row.min + vec2(10.0, 11.0), 120.0, "Theme", FontId::proportional(12.0), t().soft);
    for (i, (label, theme)) in [("Light", (false, false)), ("Dark", (false, true)), ("Glass light", (true, false)), ("Glass dark", (true, true))].into_iter().enumerate() {
        let at = Rect::from_min_size(row.min + vec2(8.0 + (i % 2) as f32 * 102.0, 24.0 + (i / 2) as f32 * 63.0), vec2(96.0, 42.0));
        let r = named(ui.interact(at.with_max_y(at.bottom() + 18.0), ui.scope_id().with(label), Sense::click()), &format!("{label} theme"));
        let p = ui.painter();
        let (clear, dark) = theme;
        // The window in small. Glass shows what is behind it, here a sunset.
        let corners = if dark { [Color32::from_rgb(140, 66, 44), Color32::from_rgb(40, 50, 140)] } else { [Color32::from_rgb(255, 190, 150), Color32::from_rgb(150, 170, 250)] };
        let white = |a: f32| Color32::WHITE.gamma_multiply(a);
        let mut mesh = egui::Mesh::default();
        let ring = at.shrink(8.0);
        mesh.colored_vertex(at.center(), corners[0].lerp_to_gamma(corners[1], 0.5));
        for (n, (center, turn)) in [(ring.right_bottom(), 0.0), (ring.left_bottom(), 1.0), (ring.left_top(), 2.0), (ring.right_top(), 3.0)].into_iter().enumerate() {
            for step in 0..=6 {
                let pos = center + Vec2::angled((turn + step as f32 / 6.0) * TAU / 4.0) * 8.0;
                mesh.colored_vertex(pos, corners[0].lerp_to_gamma(corners[1], (pos.x - at.left()) / at.width()));
                let v = (n * 7 + step) as u32;
                mesh.add_triangle(0, v + 1, (v + 1) % 28 + 1);
            }
        }
        p.add(mesh);
        let page = Rect::from_min_max(at.min + vec2(28.0, 10.0), at.max - vec2(3.0, 3.0));
        if !clear {
            p.rect_filled(page, 4, if dark { DARK.panel } else { LIGHT.panel });
        }
        let ink = if dark { white(0.75) } else { Color32::from_black_alpha(120) };
        for n in 0..3 {
            let y = page.top() + 7.0 + n as f32 * 7.0;
            p.rect_filled(Rect::from_min_size(pos2(at.left() + 7.0, y), vec2(14.0, 2.5)), 1, ink);
            p.rect_filled(Rect::from_min_size(pos2(page.left() + 7.0, y), vec2(46.0 - n as f32 * 9.0, 2.5)), 1, ink);
        }
        p.rect_filled(Rect::from_min_size(at.min + vec2(30.0, 3.0), vec2(28.0, 5.0)), 3, white(if dark { 0.3 } else { 0.7 }));
        let on = theme == now;
        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered() || r.has_focus(), 0.12);
        let edge = if on { Stroke::new(2.0, LABELS[4].1) } else { Stroke::new(1.0 + 0.5 * h, shade(30 + (60.0 * h) as u8)) };
        p.rect_stroke(at, 8, edge, egui::StrokeKind::Outside);
        p.text(at.center_bottom() + vec2(0.0, 10.0), Align2::CENTER_CENTER, label, FontId::proportional(11.5), if on { t().ink } else { t().soft });
        if r.clicked() {
            acts.push(Act::Theme(theme.0, theme.1));
        }
    }
}

fn file_menu(ui: &mut Ui, e: &Entry, full: &std::path::Path, count: usize, pinned: bool, split: bool, packed: bool, acts: &mut Vec<Act>) {
    let one = count == 1;
    if menu_item(ui, '\u{E8E5}', "Open", "Enter", true) { acts.push(Act::Open) }
    if packed {
        if menu_item(ui, '\u{E8C8}', "Copy", "Ctrl C", true) { acts.push(Act::Copy) }
        if split && menu_item(ui, '\u{E8C8}', "Copy to other side", "", true) { acts.push(Act::Across(false)) }
        if menu_item(ui, '\u{E8AC}', "Copy as path", "Ctrl Shift C", true) { acts.push(Act::CopyPath) }
        return;
    }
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
    if split {
        ui.separator();
        if menu_item(ui, '\u{E8C8}', "Copy to other side", "", true) { acts.push(Act::Across(false)) }
        if menu_item(ui, '\u{E8AB}', "Move to other side", "", true) { acts.push(Act::Across(true)) }
        ui.separator();
    }
    if menu_item(ui, '\u{F012}', "Zip", "zip", true) { acts.push(Act::Zip) }
    if menu_item(ui, '\u{F012}', "Make a 7z", "7z", true) { acts.push(Act::Zip7) }
    if !e.is_dir && crate::archive::is_archive(&e.lower) && menu_item(ui, '\u{E8B7}', "Unzip here", "unzip", true) { acts.push(Act::Unzip) }
    if menu_item(ui, '\u{E8AC}', "Rename", "F2", true) { acts.push(Act::Rename) }
    ui.separator();
    let row = ui.allocate_exact_size(vec2(214.0, 28.0), Sense::hover()).0;
    for (i, (name, color)) in LABELS.iter().enumerate() {
        let at = Rect::from_center_size(row.left_center() + vec2(20.0 + i as f32 * 34.0, 0.0), Vec2::splat(24.0));
        let r = named(ui.interact(at, ui.scope_id().with(name), Sense::click()), &format!("{name} label")).on_hover_text(*name);
        ui.painter().circle_filled(at.center(), 6.5 + 2.0 * glide(ui.ctx(), r.id.with("hover"), r.hovered() || r.has_focus(), 0.1), *color);
        if r.clicked() {
            acts.push(Act::Label(i as u8 + 1));
            ui.close();
        }
    }
    if menu_item(ui, '\u{E70B}', "Note…", "note", true) { acts.push(Act::Note) }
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
        ui.data_mut(|d| d.insert_temp(Id::unique("keys"), self.set.keys.clone()));
        let dark = glide(ui.ctx(), Id::unique("dark"), self.set.dark, 0.25);
        if DARKNESS.load(Ordering::Relaxed) != (dark * 255.0) as u8 || GLASS.get() != self.set.glass {
            set_theme(ui.ctx(), self.set.glass, dark);
        }
        ui.painter().rect_filled(full, 0, t().base);
        let panel = Rect::from_min_max(full.min + vec2(SIDEBAR, TITLE), full.max - vec2(EDGE, EDGE));
        // Two don't fit in a small window.
        let other = self.other().filter(|_| panel.width() > 640.0);
        let sides = match other {
            None => vec![(0, self.active, panel)],
            Some(other) => {
                let half = vec2((panel.width() - 8.0) / 2.0, panel.height());
                let right = self.split.is_some_and(|s| s[1] == self.tabs[self.active].id);
                let rects = [Rect::from_min_size(panel.min, half), Rect::from_min_size(panel.max - half, half)];
                if right { vec![(0, other, rects[0]), (1, self.active, rects[1])] } else { vec![(0, self.active, rects[0]), (1, other, rects[1])] }
            }
        };
        // Before anything is drawn, so a click acts on the side it is in. Menus can lie over the other side.
        if let Some(at) = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten())
            && ui.ctx().layer_id_at(at).is_none_or(|l| l.order <= egui::Order::Middle)
            && let Some(side) = sides.iter().find(|s| s.2.contains(at))
        {
            self.active = side.1;
        }
        let front = self.active;
        let mut next = front;
        let front_tab = self.title_bar(ui, full, acts);
        let mut side = Rect::from_min_max(full.min + vec2(EDGE, NAME), pos2(full.left() + SIDEBAR - EDGE, full.bottom() - EDGE - 4.0));
        let update = self.update.as_ref().map(|u| match u {
            Update::Found(v) => (format!("Version {v} is out"), "Download", Some(('\u{E896}', Act::Update))),
            Update::Getting(v) => (format!("Version {v}"), "Downloading…", None),
            Update::Ready(v) => (format!("Version {v} is ready"), "Restart to update", Some(('\u{E72C}', Act::Update))),
            Update::Failed(_) => ("Update failed".to_owned(), "Open the web page", Some(('\u{E774}', Act::Update))),
        });
        let new = self.took_over.then(|| ("Folders open here now".to_owned(), "Go back to Explorer", Some(('\u{E7A7}', Act::Default))));
        for (title, below, step) in update.into_iter().chain(new) {
            side.max.y -= 56.0;
            sign(ui, Rect::from_min_size(pos2(side.left() + 10.0, side.bottom() - 2.0), vec2(side.width() - 20.0, 48.0)), &title, below, step, acts);
        }
        self.sidebar(ui, side, acts);
        for (side, tab, rect) in sides {
            let mut corners = CornerRadius::same(ROUND as u8);
            if !self.set.glass {
                // The foot of the first tab needs more of the edge to stand on.
                let first = follow(ui.ctx(), Id::unique("front tab"), self.active as f32, 0.26).min(1.0);
                let nw = if rect.left() == panel.left() { EDGE + (ROUND - EDGE) * first } else { ROUND };
                corners.nw = nw as u8;
                ui.painter().rect_filled(rect, corners, t().panel);
            }
            (self.side, self.active, self.focused) = (side, tab, tab == front);
            if other.is_some() {
                let on = glide(ui.ctx(), self.own("in use"), self.focused, 0.14);
                ui.painter().rect_stroke(rect, corners, Stroke::new(1.5, Color32::from_rgb(110, 152, 214).gamma_multiply(on)), egui::StrokeKind::Inside);
                if !self.set.glass {
                    // The open tab flows into the panel, so the line stops where it stands.
                    let gap = Rect::from_x_y_ranges(front_tab.expand2(vec2(EDGE, 0.0)).x_range(), rect.top()..=rect.top() + 2.0);
                    ui.painter().rect_filled(gap.intersect(rect), 0, t().panel);
                }
            }
            let before = acts.len();
            ui.scope_builder(UiBuilder::new().id_salt(("side", side)).max_rect(rect.shrink2(vec2(INSET, 0.0))), |ui| {
                self.content(ui, acts);
            });
            // The Tab key also leads to the other side.
            if acts.len() > before {
                next = tab;
            }
        }
        (self.active, self.focused) = (next, true);
        if self.shortcuts.is_some() || self.noting.is_some() || self.renaming.is_some() || self.renaming_many.is_some() {
            self.zones.borrow_mut().areas.clear();
        }
        if let Some(over) = self.zones.borrow().over {
            let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("drop")));
            let a = enter(ui.ctx(), since(ui.ctx(), Id::unique("drop"), format!("{over:?}")), 0.12);
            p.rect(over.expand(4.0 * (1.0 - a)), 9, Color32::from_rgba_unmultiplied(60, 120, 230, 22).gamma_multiply(a), Stroke::new(1.5, Color32::from_rgb(60, 120, 230).gamma_multiply(a)), egui::StrokeKind::Inside);
        }
        self.shortcuts_dialog(ui.ctx());
        self.note_dialog(ui.ctx());
        self.rename_dialog(ui.ctx());
        self.rename_many_dialog(ui.ctx(), acts);
        self.toast(ui, panel);
        resize_edges(ui, full);
    }

    /// An id for this on the side being drawn.
    fn own(&self, what: &str) -> Id {
        Id::unique((what, self.side))
    }

    /// Gives back where the open tab is.
    fn title_bar(&mut self, ui: &mut Ui, full: Rect, acts: &mut Vec<Act>) -> Rect {
        let bar = Rect::from_min_size(full.min, vec2(full.width(), TITLE));
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        // Registered first so tabs and buttons on top of it win the click.
        let drag = ui.interact(bar, ui.scope_id().with("titlebar"), Sense::CLICK | Sense::DRAG);
        if drag.double_clicked() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        name(ui, bar.min + vec2(24.0, 21.0));

        const WIDE: f32 = 40.0;
        let mut x = bar.right() - EDGE - INSET;
        let buttons = Rect::from_min_max(pos2(x - 3.0 * WIDE, bar.top() + EDGE), pos2(x, bar.bottom() - EDGE));
        lens(ui.painter(), buttons, ROUND, glass(96));
        for (c, label, cmd) in [
            ('\u{E8BB}', "Close", ViewportCommand::Close),
            (if maximized { '\u{E923}' } else { '\u{E922}' }, "Maximize", ViewportCommand::Maximized(!maximized)),
            ('\u{E921}', "Minimize", ViewportCommand::Minimized(true)),
        ] {
            x -= WIDE;
            let rect = Rect::from_min_size(pos2(x, buttons.top()), vec2(WIDE, buttons.height()));
            // Up to the edge of the screen, so nobody has to aim.
            let reach = Rect::from_min_max(pos2(x, bar.top()), pos2(if label == "Close" { bar.right() } else { rect.right() }, rect.bottom()));
            let r = named(ui.interact(reach, ui.scope_id().with(label), Sense::click()), label);
            let close = label == "Close";
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(rect.shrink2(vec2(4.0, 3.0)), 14, if close { Color32::from_rgb(200, 50, 45) } else { shade(18) }.gamma_multiply(h));
            icon(ui.painter(), rect.center(), c, 10.0, if close { t().ink.lerp_to_gamma(Color32::WHITE, h) } else { t().ink });
            if r.clicked() {
                ui.ctx().send_viewport_cmd(cmd);
            }
        }

        let left = full.left() + SIDEBAR + INSET;
        // The same space between the tabs and around the plus sign.
        let end = x - 34.0 - 2.0 * EDGE;
        let step = ((end + EDGE - left) / self.tabs.len() as f32).clamp(36.0 + EDGE, 180.0 + EDGE);
        let width = step - EDGE;
        let place = |at: f32| Rect::from_min_size(pos2(left + at * step, bar.top() + EDGE), vec2(width, bar.height() - 2.0 * EDGE));
        let front_at = follow(ui.ctx(), Id::unique("front tab"), self.active as f32, 0.26);
        let front = place(front_at);
        let count = follow(ui.ctx(), Id::unique("tab count"), self.tabs.len() as f32, 0.26);
        if front.right() <= end + 0.5 {
            if self.set.glass {
                lens(ui.painter(), front, ROUND, blend(Color32::from_white_alpha(200), Color32::from_white_alpha(52)));
            } else {
                tab_shape(ui.painter(), front.with_max_y(bar.bottom()), t().panel);
            }
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            let id = Id::unique(("tab", tab.id));
            let new = enter(ui.ctx(), since(ui.ctx(), id.with("new"), ()), 0.18);
            let rect = place(follow(ui.ctx(), id.with("at"), i as f32, 0.26)).translate(vec2(0.0, 12.0 * (1.0 - new)));
            if rect.right() > end + 0.5 {
                break;
            }
            let title = tab.title();
            self.zones.borrow_mut().areas.push((rect, (!tab.inside()).then(|| tab.path.clone())));
            let r = named(ui.interact(rect, ui.scope_id().with(("tab", tab.id)), Sense::click()), &title);
            let on = i == self.active;
            // The one on the other side shows too, so it is marked.
            let beside = self.split.is_some_and(|s| s.contains(&tab.id));
            let h = glide(ui.ctx(), id.with("hover"), (r.hovered() || beside) && !on, 0.12);
            // Each at the back has its own shape, which the one in front takes over as it slides there.
            let back = (i as f32 - front_at).abs().min(1.0) * new;
            ui.painter().rect_filled(rect, ROUND, glass(100 + (80.0 * h) as u8).gamma_multiply(back));
            folder_icon(ui.painter(), rect.left_center() + vec2((width / 2.0).min(23.0), 0.0), 0.8);
            let shown = width > 80.0 && (on || r.contains_pointer());
            let room = width - 49.0 - 20.0 * glide(ui.ctx(), id.with("room"), shown, 0.14);
            let tone = glass_soft().lerp_to_gamma(t().ink, glide(ui.ctx(), id.with("front"), on, 0.2).max(h));
            fading(ui.painter(), rect.left_center() + vec2(40.0, 0.0), room, &title, text_font(), tone);
            let closing = shown && {
                let c = Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), Vec2::splat(20.0));
                let b = named(ui.interact(c, ui.scope_id().with(("close", tab.id)), Sense::click()), "Close tab");
                if b.hovered() {
                    ui.painter().rect_filled(c, 10, shade(16));
                }
                icon(ui.painter(), c.center(), '\u{E711}', 9.0, glass_soft());
                b.clicked()
            };
            r.context_menu(|ui| {
                if menu_item(ui, '\u{E8C8}', "Same folder in new tab", "", true) { acts.push(Act::NewTab(tab.path.clone())) }
                if menu_item(ui, '\u{E8A9}', "Show next to this one", "", i != self.active) { acts.push(Act::Beside(i)) }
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
        let plus = pos2((left + count * step - EDGE).min(end) + EDGE + 17.0, front.center().y);
        lens(ui.painter(), Rect::from_center_size(plus, Vec2::splat(34.0)), ROUND, glass(96));
        if icon_button(ui, Rect::from_center_size(plus, Vec2::splat(26.0)), '\u{E710}', &with_keys(ui.ctx(), "New tab", "Ctrl T"), true).clicked() {
            acts.push(Act::NewTab(self.tabs[self.active].path.clone()));
        }
        front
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
        let mut new = row(&mut y, 32.0);
        let gear = Rect::from_min_max(pos2(new.right() - 32.0, new.top()), new.max);
        new.max.x = gear.left() - 6.0;
        let r = named(ui.interact(new, ui.scope_id().with("new"), Sense::click()), "New");
        let menu = drop_down(&r);
        let open = glide(ui.ctx(), r.id.with("open"), menu.is_open(), 0.15);
        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
        lens(ui.painter(), new, ROUND, glass(110 + (70.0 * h) as u8));
        turned_icon(ui.painter(), new.left_center() + vec2(16.0, 0.0), '\u{E710}', 11.0, t().ink, open * TAU / 4.0);
        line(ui.painter(), new.left_center() + vec2(34.0, 0.0), 100.0, "New", text_font(), t().ink);
        turned_icon(ui.painter(), new.right_center() - vec2(16.0, 0.0), '\u{E70D}', 9.0, glass_soft(), open * TAU / 2.0);
        menu.show(|ui| {
            if menu_item(ui, '\u{E8F4}', "Folder", "Ctrl Shift N", true) { acts.push(Act::NewFolder) }
            if menu_item(ui, '\u{E8A5}', "Text file", "new file", true) { acts.push(Act::NewFile) }
            if menu_item(ui, '\u{E737}', "Tab", "Ctrl T", true) { acts.push(Act::NewTab(self.tabs[self.active].path.clone())) }
            ui.separator();
            if menu_item(ui, '\u{E756}', "Terminal here", "terminal", true) { acts.push(Act::Terminal) }
        });
        lens(ui.painter(), gear, ROUND, glass(110));
        let gear = icon_button(ui, gear, '\u{E713}', "Settings", true);
        // It is taller than a small window.
        let tall = ui.ctx().content_rect().height() - 40.0;
        drop_down(&gear).show(|ui| egui::ScrollArea::vertical().max_height(tall).show(ui, |ui| {
            let mark = |on: bool| if on { '\u{E73E}' } else { ' ' };
            let (grid, columns) = (self.tabs[self.active].view.grid, self.set.columns);
            themes(ui, (self.set.glass, self.set.dark), acts);
            ui.separator();
            if menu_item(ui, mark(!grid && !columns), "List", "Ctrl 1", true) { acts.push(Act::Grid(false)) }
            if menu_item(ui, mark(grid && !columns), "Grid with pictures", "Ctrl 2", true) { acts.push(Act::Grid(true)) }
            if menu_item(ui, mark(columns), "Columns", "Ctrl 3", true) { acts.push(Act::Columns) }
            ui.separator();
            if menu_item(ui, mark(self.split.is_some()), "Two folders", "Ctrl \\", true) { acts.push(Act::Split) }
            if self.split.is_some() && menu_item(ui, ' ', "Select differences", "", true) { acts.push(Act::Compare) }
            if menu_item(ui, mark(self.set.compact), "Small rows", "small rows", true) { acts.push(Act::Compact) }
            if menu_item(ui, mark(self.set.preview), "Preview pane", "Space", true) { acts.push(Act::Preview) }
            if menu_item(ui, mark(self.set.bars), "Size bars", "", true) { acts.push(Act::Bars) }
            if menu_item(ui, mark(self.set.hidden), "Hidden files", "Ctrl H", true) { acts.push(Act::Hidden) }
            ui.separator();
            if menu_item(ui, '\u{E765}', "Shortcuts…", "", true) { acts.push(Act::Shortcuts) }
            if menu_item(ui, mark(self.default), "Open folders from Windows here", "", true) { acts.push(Act::Default) }
            ui.separator();
            if menu_item(ui, '\u{E7E8}', "Quit to File Explorer", "", true) { acts.push(Act::Quit) }
        }));
        y += 8.0;

        let here = &self.tabs[self.active].path;
        let origin = vec2(area.left(), top);
        // The pill of the one shown was placed last time, so that it can glide there under the words.
        let pill_id = Id::unique("side pill");
        let pill = ui.data(|d| d.get_temp::<Option<Rect>>(pill_id)).flatten();
        let seen = glide(ui.ctx(), pill_id.with("seen"), pill.is_some(), 0.18);
        if let Some(to) = pill.or_else(|| ui.data(|d| d.get_temp(pill_id.with("last")))) && seen > 0.0 {
            ui.data_mut(|d| d.insert_temp(pill_id.with("last"), to));
            // The side in front is faster, so it stretches on the way.
            let was = ui.data(|d| d.get_temp::<f32>(pill_id.with("top"))).unwrap_or(to.top());
            let (first, second) = if to.top() > was { (0.4, 0.26) } else { (0.26, 0.4) };
            let go = |part: &str, value: f32, secs: f32| follow(ui.ctx(), pill_id.with(part), value, secs);
            let at = Rect::from_min_max(pos2(go("left", to.left(), 0.3), go("y", to.top(), first)), pos2(go("right", to.right(), 0.3), go("bottom", to.bottom(), second)));
            ui.data_mut(|d| d.insert_temp(pill_id.with("top"), at.top()));
            side_pill(ui.painter(), at.translate(origin), seen);
        }
        let placed = std::cell::Cell::new(None);
        let drive_label = |d: &PathBuf| format!("Drive {}", name_of(d).trim_end_matches(':'));
        let wide = |d| ui.painter().layout_no_wrap(drive_label(d), text_font(), t().ink).size().x;
        let widest = self.drives.iter().map(wide).fold(0.0, f32::max);
        // `top` is the place, pin or drive this is under; the same folder can be under several.
        let item = |ui: &mut Ui, acts: &mut Vec<Act>, rect: Rect, c: char, label: &str, path: &PathBuf, pinned: bool, space: Option<(u64, u64)>, top: Option<&PathBuf>| {
            if !rect.intersects(area) {
                return None;
            }
            let id = ui.scope_id().with(("place", path, pinned, top));
            let sense = if pinned && top.is_none() { Sense::click() | Sense::DRAG } else { Sense::click() };
            let r = named(ui.interact(rect, id, sense), label);
            self.zones.borrow_mut().areas.push((rect.intersect(area), Some(path.clone())));
            let on = glide(ui.ctx(), r.id.with("on"), here == path, 0.18);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(rect, 12, glass(90).gamma_multiply(h * (1.0 - on)));
            // The same folder can be here more than once; the first has the pill that glides.
            if here == path && placed.get().is_none() {
                placed.set(Some(rect.translate(-origin)));
            } else if here == path {
                side_pill(ui.painter(), rect, on);
            }
            let middle = rect.left_center() - vec2(0.0, if space.is_some() { 5.0 } else { 0.0 });
            // The icon turns into an arrow under the mouse, which opens the folder here.
            let is_open = self.tree.contains_key(path);
            let at = middle + vec2(18.0, 0.0);
            let words = format!("{} {label}", if is_open { "Collapse" } else { "Expand" });
            let arrow = named(ui.interact(Rect::from_center_size(at, vec2(26.0, 26.0)), id.with("arrow"), Sense::click()), &words);
            let near = glide(ui.ctx(), id.with("near"), r.contains_pointer() || arrow.has_focus(), 0.12);
            let turn = glide(ui.ctx(), id.with("turn"), is_open, 0.16);
            icon(ui.painter(), at, c, 14.0, accent().gamma_multiply(1.0 - near));
            turned_icon(ui.painter(), at, '\u{E76C}', 10.0, t().ink.gamma_multiply(near), turn * TAU / 4.0);
            let mut room = rect.width() - 46.0;
            if space.is_none() && let Some(&count) = self.counts.get(path).filter(|n| **n > 0) {
                let text = if count > 9999 { "9999+".into() } else { count.to_string() };
                let text = ui.painter().layout_no_wrap(text, FontId::proportional(11.0), glass_soft());
                let pill = Rect::from_center_size(rect.right_center() - vec2(8.0 + text.size().x.max(12.0) / 2.0 + 5.0, 0.0), vec2(text.size().x.max(12.0) + 10.0, 18.0));
                ui.painter().rect_filled(pill, 9, shade(16));
                ui.painter().galley(pill.center() - text.size() / 2.0, text, glass_soft());
                room -= pill.width() + 8.0;
            }
            line(ui.painter(), middle + vec2(38.0, 0.0), room, label, text_font(), t().ink);
            if let Some((free, total)) = space {
                // Letters differ in width; this keeps the texts after them in one column.
                let w = widest;
                line(ui.painter(), middle + vec2(46.0 + w, 0.5), rect.width() - w - 52.0, &format!("{} free", ops::human_size(free)), FontId::proportional(11.0), glass_soft());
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
            Some(r)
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
        ui.painter().rect_filled(bin, 12, glass(90).gamma_multiply(glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12)));
        icon(ui.painter(), bin.left_center() + vec2(18.0, 0.0), '\u{E74D}', 14.0, accent());
        line(ui.painter(), bin.left_center() + vec2(38.0, 0.0), 120.0, "Recycle Bin", text_font(), t().ink);
        if r.clicked() {
            acts.push(Act::RecycleBin);
        }
        let head = |ui: &Ui, y: &mut f32, text: &str| {
            *y += 8.0;
            line(ui.painter(), row(y, 24.0).left_center() + vec2(8.0, 0.0), 150.0, text, FontId::proportional(12.0), glass_soft());
        };
        if !self.set.pins.is_empty() {
            head(ui, &mut y, "Pinned");
        }
        let (mut places, mut moved) = (vec![], None);
        for (i, path) in self.set.pins.iter().enumerate() {
            let rect = row(&mut y, 30.0);
            places.push(rect);
            let r = item(ui, acts, rect, '\u{E718}', &name_of(path), path, true, None, None);
            if r.is_some_and(|r| r.dragged()) {
                moved = Some(i);
            }
            under(ui, acts, &mut y, path, true);
        }
        if let Some(from) = moved
            && let Some(at) = ui.input(|i| i.pointer.interact_pos())
            && let Some(to) = places.iter().position(|p| p.y_range().contains(at.y)).filter(|to| *to != from)
        {
            acts.push(Act::MovePin(from, to));
        }
        head(ui, &mut y, "Drives");
        for d in &self.drives {
            let space = self.space.get(d).copied();
            item(ui, acts, row(&mut y, if space.is_some() { 38.0 } else { 30.0 }), '\u{EDA2}', &drive_label(d), d, false, space, None);
            under(ui, acts, &mut y, d, false);
        }
        let mut used = [0; LABELS.len()];
        for (color, _) in self.set.labels.values().filter(|l| l.0 > 0) {
            if let Some(n) = used.get_mut(*color as usize - 1) { *n += 1 }
        }
        if used.iter().any(|n| *n > 0) {
            head(ui, &mut y, "Labels");
        }
        for (i, (name, color)) in LABELS.iter().enumerate().filter(|l| used[l.0] > 0) {
            let rect = row(&mut y, 28.0);
            let r = named(ui.interact(rect, ui.scope_id().with(("label", i)), Sense::click()), name);
            let on = self.tabs[self.active].digs() == Some(Dig::Label(i as u8 + 1));
            ui.painter().rect_filled(rect, 12, glass(if on { 215 } else { 80 }).gamma_multiply(if on { 1.0 } else { glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12) }));
            ui.painter().circle_filled(rect.left_center() + vec2(18.0, 0.0), 5.5, *color);
            line(ui.painter(), rect.left_center() + vec2(38.0, 0.0), 100.0, name, text_font(), t().ink);
            ui.painter().text(rect.right_center() - vec2(14.0, 0.0), Align2::RIGHT_CENTER, used[i], FontId::proportional(11.0), glass_soft());
            if r.clicked() {
                acts.push(Act::Dig(Dig::Label(i as u8 + 1)));
            }
        }
        self.side_height = y - top + 12.0;
        if placed.get() != pill {
            ui.data_mut(|d| d.insert_temp(pill_id, placed.get()));
            ui.ctx().request_repaint();
        }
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
        if tab.inside() && !tab.space {
            if chip(ui, "Unpack all of it", "Unpack all", false, false).clicked() { acts.push(Act::UnzipAll) }
            line(ui.painter(), pos2(x + 8.0, area.center().y), area.right() - x - 8.0, "Inside an archive. Open, copy or drag files out of it.", FontId::proportional(12.0), t().soft);
            return;
        }
        if let Some(dig) = tab.digs() {
            let what = match dig {
                Dig::Label(color) => format!("Everything with a {} label", LABELS.get(color as usize - 1).map_or(String::new(), |l| l.0.to_lowercase())),
                Dig::Text => format!("Files in {} and below with this text in them", tab.title()),
                Dig::Same => {
                    if chip(ui, "Select extra copies", "Select all but one of each", false, false).clicked() { acts.push(Act::Extras) }
                    let extra = tab.sections.iter().map(|s| tab.entries[tab.visible[s.first]].size * (s.count as u64 - 1)).sum();
                    format!("The extra copies take up {}", ops::human_size(extra))
                }
            };
            if chip(ui, "Close search", "Close", false, false).clicked() { acts.push(Act::Search(false)) }
            line(ui.painter(), pos2(x + 8.0, area.center().y), area.right() - x - 8.0, &what, FontId::proportional(12.0), t().soft);
            return;
        }
        if !tab.search {
            let drive = name_of(tab.root());
            if chip(ui, "Biggest files", &format!("Biggest files on {drive}"), false, false).clicked() { acts.push(Act::Biggest) }
            if chip(ui, "Map", if self.set.map { "Show a list" } else { "Show a map" }, false, false).clicked() { acts.push(Act::Map) }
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
        // Too narrow for all in one line: the search box gets its own.
        let narrow = area.width() < if self.split.is_some() { 520.0 } else { 420.0 };
        self.toolbar(ui, Rect::from_min_size(area.min + vec2(0.0, 10.0), vec2(area.width(), 36.0)), narrow, acts);
        if narrow {
            area.min.y += 42.0;
        }

        let open = glide(ui.ctx(), self.own("preview"), self.set.preview && area.width() > 560.0, 0.2);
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
        let strip = glide(ui.ctx(), self.own("strip"), tab.search || tab.space || tab.inside(), 0.16);
        if tab.search || tab.space || tab.inside() {
            let old = ui.opacity();
            ui.set_opacity(old * strip);
            self.strip(ui, Rect::from_min_size(area.min + vec2(0.0, 52.0), vec2(area.width(), 32.0)), acts);
            ui.set_opacity(old);
        }
        let head = Rect::from_min_size(area.min + vec2(0.0, 56.0 + 32.0 * strip), vec2(area.width(), 28.0));
        // How many columns fit; with fewer than two it is a list as always.
        let columns = if self.set.columns && !tab.search && !tab.space { (area.width() / COLUMN) as usize } else { 0 };
        if columns >= 2 {
            let list = Rect::from_min_max(head.min, area.max - vec2(0.0, 32.0));
            let first = drawn(ui);
            self.columns(ui, list, columns, acts);
            self.turn_page(ui, list, first);
            self.below(ui, area, acts);
            return;
        }
        // Columns, measured from the right edge.
        let size_x = area.right() - 90.0;
        // In a small window the name matters more.
        let type_x = if area.width() < 720.0 { size_x } else { size_x - 150.0 };
        let date_x = if narrow { size_x } else { type_x - 170.0 };
        for (label, by, left, right) in [
            ("Name", SortBy::Name, head.left(), date_x - 10.0),
            ("Modified", SortBy::Modified, date_x, type_x - 10.0),
            ("Type", SortBy::Type, type_x, size_x - 10.0),
            ("Size", SortBy::Size, size_x, head.right()),
        ] {
            if right < left {
                continue;
            }
            let rect = Rect::from_min_max(pos2(left, head.top()), pos2(right, head.bottom()));
            let r = named(ui.interact(rect, ui.scope_id().with(("sort", label)), Sense::click()), &format!("Sort by {label}"));
            // Results start best match first, not in the folder order.
            let on = tab.view.sort == by && !tab.search && !tab.space;
            let color = if on || r.hovered() { t().ink } else { t().soft };
            let w = line(ui.painter(), rect.left_center() + vec2(10.0, 0.0), rect.width(), label, FontId::proportional(12.0), color);
            if on {
                let c = if tab.view.descending { '\u{E70D}' } else { '\u{E70E}' };
                icon(ui.painter(), rect.left_center() + vec2(w + 20.0, 0.0), c, 8.0, t().soft);
            }
            if r.clicked() {
                acts.push(Act::Sort(by));
            }
        }
        ui.painter().hline(area.x_range(), head.bottom(), Stroke::new(1.0, shade(14)));

        let list = Rect::from_min_max(pos2(area.left(), head.bottom() + 4.0), area.max - vec2(0.0, 32.0));
        let first = drawn(ui);
        self.rows(ui, list, Some((date_x, type_x, size_x)), acts);
        self.turn_page(ui, list, first);
        self.below(ui, area, acts);
    }

    /// The page shown last slides away as the next one slides in. It is only its picture: the shapes
    /// it was drawn with, `first` on, are kept for when it is gone.
    fn turn_page(&self, ui: &Ui, area: Rect, first: usize) {
        #[derive(Clone)]
        struct Page {
            key: (u64, u32),
            now: Shapes,
            old: Shapes,
        }
        type Shapes = std::sync::Arc<Vec<egui::epaint::ClippedShape>>;
        let id = self.own("page");
        if !moving(ui.ctx()) {
            return ui.data_mut(|d| d.remove::<Page>(id));
        }
        let tab = &self.tabs[self.active];
        let key = (tab.id, tab.entered);
        let now: Shapes = ui.ctx().graphics(|g| g.get(ui.layer_id()).map(|l| l.all_entries().skip(first).cloned().collect::<Vec<_>>()).unwrap_or_default()).into();
        let last = ui.data(|d| d.get_temp::<Page>(id));
        // Until the next folder is read, which is a blink, the last one stays.
        if tab.loading && tab.entries.is_empty() && !tab.search && let Some(last) = last {
            if since(ui.ctx(), id.with("waits"), &tab.path) < 0.2 {
                for shape in last.now.iter() {
                    ui.painter().with_clip_rect(shape.clip_rect).add(shape.shape.clone());
                }
            }
            return;
        }
        let old = match last {
            Some(last) if last.key == key => last.old,
            Some(last) => last.now,
            None => Shapes::default(),
        };
        let p = enter(ui.ctx(), since(ui.ctx(), id.with("turned"), key), PAGE);
        let gone = (1.0 - p * 1.6).max(0.0);
        if gone > 0.0 && !old.is_empty() {
            let mut painter = ui.painter().with_clip_rect(area.expand2(vec2(8.0, 0.0)));
            painter.multiply_opacity(gone);
            for shape in old.iter() {
                let mut picture = shape.shape.clone();
                picture.translate(-tab.from * p);
                painter.with_clip_rect(shape.clip_rect.intersect(painter.clip_rect())).add(picture);
            }
        }
        let old = if gone > 0.0 { old } else { Shapes::default() };
        ui.data_mut(|d| d.insert_temp(id, Page { key, now, old }));
    }

    /// The folders above, the one shown, and what is in the selected folder.
    fn columns(&mut self, ui: &mut Ui, area: Rect, count: usize, acts: &mut Vec<Act>) {
        let tab = &self.tabs[self.active];
        let mut above: Vec<PathBuf> = tab.path.ancestors().skip(1).take(count - 2).map(Into::into).collect();
        above.reverse();
        let shown = tab.path.clone();
        let picked = tab.row(tab.cursor).filter(|e| e.is_dir && tab.selected.len() == 1 && tab.selected.contains(&e.name)).map(|e| shown.join(&e.name));
        let wide = area.width() / (above.len() + 2) as f32;
        let column = |i: usize| Rect::from_min_size(area.min + vec2(i as f32 * wide, 0.0), vec2(wide, area.height()));
        for i in 1..above.len() + 2 {
            ui.painter().vline(column(i).left(), area.y_range(), Stroke::new(1.0, shade(14)));
        }
        let main = above.len();
        self.rows(ui, column(main).shrink2(vec2(5.0, 0.0)), None, acts);
        let sides = above.into_iter().enumerate().chain(picked.map(|p| (main + 1, p)));
        for (i, folder) in sides {
            self.beside(ui.ctx(), &folder);
            let Some((_, entries)) = self.beside.get(&folder) else { continue };
            let area = column(i).shrink2(vec2(5.0, 0.0));
            // The way to the folder shown.
            let way = entries.iter().position(|e| shown.starts_with(folder.join(&e.name)));
            let height = if self.set.compact { LOW_ROW } else { ROW };
            ui.scope_builder(UiBuilder::new().max_rect(area).id_salt(("column", i)), |ui| {
                ui.set_clip_rect(area.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut scroll = egui::ScrollArea::vertical().id_salt(&folder).auto_shrink(false);
                // Once for each folder that comes up here.
                let key = ui.scope_id().with("came");
                let now = (folder.clone(), way);
                if way.is_some() && ui.data(|d| d.get_temp::<(PathBuf, Option<usize>)>(key)).as_ref() != Some(&now) {
                    scroll = scroll.vertical_scroll_offset((way.unwrap_or(0) as f32 * height - area.height() / 2.0).max(0.0));
                    ui.data_mut(|d| d.insert_temp(key, now));
                }
                scroll.show_rows(ui, height, entries.len(), |ui, range| {
                    for row in range {
                        let e = &entries[row];
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
                        let r = named(r, &e.label);
                        let pill = rect.shrink2(vec2(0.0, 1.0));
                        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.1);
                        ui.painter().rect_filled(pill, 8, if way == Some(row) { t().picked } else { t().hover.gamma_multiply(h) });
                        let at = rect.left_center();
                        if e.is_dir {
                            folder_icon(ui.painter(), at + vec2(23.0, 0.0), 1.0);
                            icon(ui.painter(), rect.right_center() - vec2(12.0, 0.0), '\u{E76C}', 8.0, t().soft);
                        } else {
                            let (c, color) = file_icon(&e.lower);
                            icon(ui.painter(), at + vec2(23.0, 0.0), c, 15.0, color);
                        }
                        let path = folder.join(&e.name);
                        if let Some((_, color)) = self.set.labels.get(&path).and_then(|l| LABELS.get((l.0 as usize).wrapping_sub(1))) {
                            ui.painter().circle(at + vec2(33.0, 7.0), 4.5, *color, Stroke::new(1.5, t().panel));
                        }
                        line(ui.painter(), at + vec2(44.0, 0.0), rect.width() - 66.0, &e.label, text_font(), if e.hidden { t().soft } else { t().ink });
                        if e.is_dir && crate::archive::split(&path).is_none() {
                            self.zones.borrow_mut().areas.push((rect.intersect(area), Some(path.clone())));
                        }
                        if r.double_clicked() {
                            // The first click made it the selected one, and maybe moved the columns.
                            acts.push(Act::Open);
                        } else if r.clicked() {
                            acts.push(Act::Reveal(path));
                        } else if r.middle_clicked() && e.is_dir {
                            acts.push(Act::NewTab(path));
                        }
                    }
                });
            });
        }
    }

    /// The line and the bar at the bottom.
    fn below(&mut self, ui: &mut Ui, area: Rect, acts: &mut Vec<Act>) {
        let tab = &self.tabs[self.active];
        let mut status = match tab.search {
            true if tab.total > tab.visible.len() => format!("Best {} of {} found", tab.visible.len(), tab.total),
            true => format!("{} found", tab.visible.len()),
            false => format!("{} items", tab.visible.len()),
        };
        if !tab.selected.is_empty() {
            status += &format!("  ·  {} selected", tab.selected.len());
        }
        status += &if tab.digs().is_some() && tab.loading { String::new() } else if tab.loading && tab.entries.is_empty() { "  ·  loading…".into() } else { format!("  ·  read in {:.1} ms", tab.took.as_secs_f64() * 1000.0) };
        if (tab.space || self.set.bars) && !tab.search && self.indexing.contains(tab.root()) {
            status += &format!("  ·  reading {}…", name_of(tab.root()));
        }
        if tab.digs().is_some() {
            status += if tab.loading { "  ·  looking…" } else if tab.total >= dig::MOST { "  ·  stopped there, as that is a lot" } else { "" };
        } else if tab.search {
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
            status += "  ·  working on an archive…";
        }
        line(ui.painter(), pos2(area.left() + 10.0, area.bottom() - 16.0), area.width(), &status, FontId::proportional(12.0), t().soft);
        let on = !tab.selected.is_empty();
        let up = glide(ui.ctx(), self.own("action bar"), on, 0.16);
        if up > 0.0 {
            self.action_bar(ui, area, up, on, acts);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, bar: Rect, narrow: bool, acts: &mut Vec<Act>) {
        let tab = &self.tabs[self.active];
        let mut x = bar.left() + 5.0;
        plate(ui.painter(), Rect::from_min_size(bar.min, vec2(6.0 * 32.0 + 8.0, bar.height())), t().hover, glass(150));
        for (c, label, enabled, act) in [
            ('\u{E72B}', "Back", !tab.back.is_empty() || tab.search, Act::Back),
            ('\u{E72A}', "Forward", !tab.forward.is_empty(), Act::Forward),
            ('\u{E74A}', "Up", tab.path.parent().is_some(), Act::Up),
            ('\u{E72C}', "Refresh", true, Act::Refresh),
        ] {
            let rect = Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0));
            let turn = if label == "Refresh" { enter(ui.ctx(), since(ui.ctx(), self.own("refresh"), self.refreshes), 0.5) * TAU } else { 0.0 };
            if turned_button(ui, rect, c, label, enabled, turn).clicked() {
                acts.push(act);
            }
            x += 32.0;
        }
        let sort = icon_button(ui, Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0)), '\u{E8CB}', "Sort", !tab.search);
        x += 32.0;
        let rect = Rect::from_center_size(pos2(x + 15.0, bar.center().y), Vec2::splat(28.0));
        let space = tab.space && !tab.search;
        ui.painter().rect_filled(rect, 14, t().picked.gamma_multiply(glide(ui.ctx(), self.own("space on"), space, 0.16)));
        if icon_button(ui, rect, '\u{EB05}', "What takes up space", !tab.search).clicked() {
            acts.push(Act::Space(!space));
        }
        x += 32.0;
        drop_down(&sort).show(|ui| {
            for (label, by) in [("Name", SortBy::Name), ("Modified", SortBy::Modified), ("Type", SortBy::Type), ("Size", SortBy::Size)] {
                let mark = match tab.view.sort == by {
                    true if tab.view.descending => '\u{E74B}',
                    true => '\u{E74A}',
                    false => ' ',
                };
                if menu_item(ui, mark, label, "", true) { acts.push(Act::Sort(by)) }
            }
            ui.separator();
            if menu_item(ui, '\u{E8CB}', "Reverse order", "", true) { acts.push(Act::Sort(tab.view.sort)) }
            ui.separator();
            for (label, by) in [("No groups", GroupBy::Nothing), ("Group by kind", GroupBy::Kind), ("Group by date", GroupBy::Date), ("Group by size", GroupBy::Size)] {
                if menu_item(ui, if tab.view.group == by { '\u{E73E}' } else { ' ' }, label, "", true) { acts.push(Act::Group(by)) }
            }
            ui.separator();
            if menu_item(ui, '\u{E8B7}', "Same for all folders", "", true) { acts.push(Act::Everywhere) }
        });

        let (filter, end) = if narrow {
            (Rect::from_min_size(bar.left_bottom() + vec2(0.0, 8.0), vec2(bar.width(), 32.0)), bar.right())
        } else {
            let left = bar.right() - (bar.width() * 0.4).min(250.0);
            (Rect::from_min_max(pos2(left, bar.top()), bar.max), left - 10.0)
        };
        let crumbs = Rect::from_min_max(pos2(x + 13.0, bar.top()), pos2(end, bar.bottom()));
        if !self.set.glass {
            ui.painter().add(SHADOW.as_shape(crumbs, ROUND));
        }
        plate(ui.painter(), crumbs, t().card, glass(150));

        // Registered before the folder names, so those win a click.
        let empty = named(ui.interact(crumbs, ui.scope_id().with("type path"), Sense::click()), &with_keys(ui.ctx(), "Type a path", "Ctrl L"));
        if empty.clicked() {
            acts.push(Act::TypePath);
        }
        if self.focused && let Some(mut text) = self.typing_path.take() {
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
            self.zones.borrow_mut().areas.push((rect, tab.packed.is_none().then(|| part.to_path_buf())));
            let r = named(ui.interact(rect, ui.scope_id().with(("crumb", i)), Sense::click()), &label);
            let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
            ui.painter().rect_filled(rect, 13, shade(14).gamma_multiply(h));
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
            ui.painter().rect_filled(arrow, 8, shade(14).gamma_multiply(h));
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
        plate(ui.painter(), filter, t().hover, glass(150));
        icon(ui.painter(), filter.left_center() + vec2(16.0, 0.0), '\u{E721}', 12.0, t().soft);
        let tab = &mut self.tabs[self.active];
        let (all, drive_name) = (self.set.all_drives, name_of(tab.root()));
        let dig = tab.digs();
        let edit = ui.put(
            Rect::from_min_max(filter.min + vec2(32.0, 8.0), filter.max - vec2(98.0, 8.0)),
            egui::TextEdit::singleline(&mut tab.filter).frame(egui::Frame::NONE).font(text_font())
                .hint_text(if dig == Some(Dig::Text) { "Text in the files".into() } else if dig.is_some() { "Filter by name".into() } else if !tab.search { "Filter folder".into() } else if all { "Search all drives".into() } else { format!("Search {drive_name}") }),
        );
        let drive = Rect::from_min_max(pos2(filter.right() - 92.0, filter.top() + 4.0), filter.max - vec2(4.0, 4.0));
        let tip = &with_keys(ui.ctx(), "Where to search", "Ctrl Shift F");
        let r = named(ui.interact(drive, ui.scope_id().with("where"), Sense::click()), "Where to search").on_hover_text(tip);
        let menu = drop_down(&r);
        let open = glide(ui.ctx(), r.id.with("open"), menu.is_open(), 0.15);
        let on = glide(ui.ctx(), r.id.with("on"), tab.search, 0.16);
        let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.12);
        let fill = t().card.lerp_to_gamma(t().picked, h).lerp_to_gamma(t().ink, on);
        let color = t().soft.lerp_to_gamma(t().ink, h).lerp_to_gamma(t().on_ink, on);
        ui.painter().rect_filled(drive, 14, fill);
        let place = if let Some(Dig::Label(_)) = tab.digs() { "Label" } else if tab.digs() == Some(Dig::Text) { "In files" } else if tab.digs().is_some() { "Same files" } else if !tab.search { "Folder" } else if all { "All drives" } else { &drive_name };
        ui.painter().text(drive.center() - vec2(8.0, 0.0), Align2::CENTER_CENTER, place, FontId::proportional(11.5), color);
        turned_icon(ui.painter(), drive.right_center() - vec2(11.0, 0.0), '\u{E70D}', 8.0, color, open * TAU / 2.0);
        menu.show(|ui| {
            let mark = |on: bool, c: char| if on { '\u{E73E}' } else { c };
            if menu_item(ui, mark(!tab.search, '\u{E8B7}'), "This folder", "", true) { acts.push(Act::Scope(None)) }
            if menu_item(ui, mark(tab.search && tab.dig.is_none() && !all, '\u{EDA2}'), &format!("All of {drive_name}"), "", true) { acts.push(Act::Scope(Some(false))) }
            if menu_item(ui, mark(tab.search && tab.dig.is_none() && all, '\u{E774}'), "All drives", "", true) { acts.push(Act::Scope(Some(true))) }
            ui.separator();
            if menu_item(ui, mark(tab.digs() == Some(Dig::Text), '\u{E8A5}'), "Text inside files", "", true) { acts.push(Act::Dig(Dig::Text)) }
            if menu_item(ui, mark(tab.digs() == Some(Dig::Same), '\u{E8C8}'), "Files that are the same", "", true) { acts.push(Act::Dig(Dig::Same)) }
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
        if self.focused && std::mem::take(&mut self.focus_filter) {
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

    /// `ends` is where the date and size go; without them only names are shown.
    fn rows(&mut self, ui: &mut Ui, area: Rect, ends: Option<(f32, f32, f32)>, acts: &mut Vec<Act>) {
        let slim = ends.is_none();
        let (date_x, type_x, size_x) = ends.unwrap_or([area.right() - 12.0; 3].into());
        let cut = if self.cut.1 == ops::clip_version() { &self.cut.0[..] } else { &[] };
        let split = self.split.is_some();
        let list = self.own("list");
        let tab = &mut self.tabs[self.active];
        if !tab.search && !tab.inside() && tab.error.is_none() {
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
            if menu_item(ui, '\u{E8A5}', "New file", "new file", true) { acts.push(Act::NewFile) }
            if menu_item(ui, '\u{E756}', "Open terminal here", "terminal", true) { acts.push(Act::Terminal) }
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
        let dig = tab.digs();
        if tab.visible.is_empty() && (reading || dig.is_some() || !tab.loading) {
            let filtered = tab.only != Only::default();
            let (title, detail) = match &tab.error {
                Some(e) => ("Can't open this folder", e.as_str()),
                None if dig.is_some() && tab.loading => ("Looking into the files", "What is found shows up here right away"),
                None if dig == Some(Dig::Text) && tab.filter.trim().is_empty() => ("Type a text that is in the file", "Looks through this folder and all folders in it"),
                None if dig == Some(Dig::Text) => ("No file here has that text", "Only plain text is looked at, not Word or PDF files"),
                None if matches!(dig, Some(Dig::Label(_))) => ("Nothing has this label", ""),
                None if dig == Some(Dig::Same) => ("No two files here are the same", ""),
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
        let grid = tab.view.grid && !slim && !tab.search && !tab.space;
        let measured = tab.measured && !slim && !tab.search && (tab.space || self.set.bars);
        let map = tab.space && !tab.search && self.set.map && measured;
        let sized = glide(ui.ctx(), Id::unique(("sized", tab.id)), measured, 0.2);
        let whole = tab.entries.iter().map(|e| e.size).sum::<u64>().max(1);
        let shown = since(ui.ctx(), list, (tab.id, tab.entered, grid, map));
        let columns = if grid { ((area.width() / TILE.x) as usize).max(1) } else { 1 };
        let height = if grid { TILE.y } else if self.set.compact { LOW_ROW } else { ROW };
        tab.columns = columns;
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll = egui::ScrollArea::vertical().id_salt(("rows", tab.id)).auto_shrink(false);
            if std::mem::take(&mut tab.scroll_to_cursor) && !map {
                let y = tab.lines(height, 0.0, 0.0).2;
                // The heading above the first files comes along.
                let top = if tab.sections.iter().any(|s| s.first == tab.cursor / columns * columns) { y - HEADING } else { y };
                if top < tab.scroll || tab.cursor == 0 {
                    scroll = scroll.vertical_scroll_offset(top);
                } else if y + height > tab.scroll + area.height() - 56.0 {
                    scroll = scroll.vertical_scroll_offset(y + height + 56.0 - area.height());
                }
            }
            // Empty lines at the end, so the floating bar never covers the last files.
            let spare = if grid { 1.0 } else { 68.0 / height };
            let out = scroll.show_viewport(ui, |ui, view| {
                let (corner, wide) = (ui.max_rect().min, ui.available_width());
                let mut rows = vec![];
                let (mut lines, total, _) = tab.lines(height, view.top(), view.bottom());
                if map {
                    lines.clear();
                    let whole = Rect::from_min_size(corner, vec2(wide, area.height() - 4.0));
                    ui.set_height(whole.height());
                    let mut sizes: Vec<u64> = tab.visible.iter().take(MOST_SQUARES).map(|&i| tab.entries[i].size).collect();
                    let shown_files = sizes.len();
                    let rest = tab.visible.iter().skip(MOST_SQUARES).map(|&i| tab.entries[i].size).sum::<u64>();
                    if rest > 0 {
                        sizes.push(rest);
                    }
                    let p = enter(ui.ctx(), shown, 0.2);
                    for (row, rect) in squares(&sizes, whole).into_iter().enumerate() {
                        if row == shown_files {
                            ui.painter().rect_filled(rect.shrink(1.0), 4, shade(24));
                        } else if rect.width() > 3.0 && rect.height() > 3.0 {
                            rows.push((row, 0, rect, p));
                        }
                    }
                } else {
                    ui.set_height(total + spare * height);
                }
                for (y, line_of) in lines {
                    let strip = Rect::from_min_size(corner + vec2(0.0, y), vec2(wide, height));
                    // Lines come in one shortly after the other, from where the new folder is.
                    let late = ((y - view.top()) / height).clamp(0.0, 14.0) * 0.008;
                    let p = enter(ui.ctx(), shown - late, PAGE);
                    match line_of {
                        Err(name) => line(&ui.painter().clone(), strip.min + vec2(10.0, 18.0) + tab.from * (1.0 - p), wide, &name, FontId::proportional(12.0), t().soft.gamma_multiply(p)),
                        Ok(first) => {
                            let end = tab.sections.iter().map(|s| s.first + s.count).find(|e| *e > first).unwrap_or(tab.visible.len());
                            rows.extend((first..end.min(first + columns)).map(|row| (row, row - first, strip, p)));
                            0.0
                        }
                    };
                }
                let whole_page = ui.opacity();
                for (row, column, strip, p) in rows {
                    ui.set_opacity(whole_page * p);
                    let away = tab.from * (1.0 - p);
                    let rect = if grid { Rect::from_min_size(strip.min + vec2(column as f32 * TILE.x, 0.0), TILE) } else { strip }.translate(away);
                    let (date_x, type_x, size_x) = (date_x + away.x, type_x + away.x, size_x + away.x);
                    let e = &tab.entries[tab.visible[row]];
                    let path = tab.path.join(&e.name);
                    let picked = tab.selected.contains(&e.name);
                    let r = named(ui.interact(rect, ui.scope_id().with(("file", row)), Sense::CLICK | Sense::DRAG), &e.label);
                    let pill = if map { rect.shrink(1.0) } else if grid { rect.shrink(3.0) } else { rect.shrink2(vec2(0.0, 1.0)) };
                    let on = glide(ui.ctx(), r.id.with("on"), picked, 0.1);
                    let h = glide(ui.ctx(), r.id.with("hover"), r.hovered(), 0.1);
                    let label = self.set.labels.get(&path);
                    let note = label.map_or("", |l| &l.1);
                    let r = if map {
                        r.on_hover_text(format!("{}\n{}", e.label, ops::human_size(e.size)))
                    } else if note.is_empty() { r } else { r.on_hover_text(note) };
                    if map {
                        square(ui.painter(), pill, e, h, on);
                    }
                    let (h, on) = if map { (0.0, 0.0) } else { (h, on) };
                    ui.painter().rect_filled(pill, 8, t().hover.gamma_multiply(h * (1.0 - on)));
                    ui.painter().rect_filled(pill, 8, t().picked.gamma_multiply(on));
                    let faded = !cut.is_empty() && cut.contains(&path);
                    let tone = if faded || e.hidden { t().soft } else { t().ink };
                    if map {
                    } else if grid {
                        tile(ui, rect, h, e, &path, tone, &self.thumbs);
                    } else {
                        let at = rect.left_center();
                        let size = if e.is_dir {
                            folder_icon(ui.painter(), at + vec2(23.0, 0.0), 1.0);
                            match self.sizes.get(&path) {
                                _ if measured => ops::human_size(e.size),
                                Some(Some(size)) => ops::human_size(*size),
                                Some(None) => "counting…".into(),
                                None => String::new(),
                            }
                        } else {
                            let (c, color) = file_icon(&e.lower);
                            icon(ui.painter(), at + vec2(23.0, 0.0), c, 15.0, color);
                            ops::human_size(e.size)
                        };
                        if slim && e.is_dir {
                            icon(ui.painter(), rect.right_center() - vec2(12.0, 0.0), '\u{E76C}', 8.0, t().soft);
                        }
                        let size = if slim { "" } else { &*size };
                        line(ui.painter(), pos2(size_x + 10.0, at.y), 78.0, size, FontId::proportional(12.5), t().soft);
                        let mut room = date_x - at.x - 54.0;
                        // In a small window the name matters more.
                        if measured && (tab.space || room > 340.0) {
                            let share = e.size as f32 / whole as f32;
                            let bar = Rect::from_min_size(pos2(date_x - 150.0, at.y - 2.0), vec2(90.0, 6.0));
                            let long = follow(ui.ctx(), r.id.with("share"), share, 0.3) * p * sized;
                            ui.painter().rect_filled(bar, 3, shade(18).gamma_multiply(sized));
                            // From 1% on at least a round dot; less would be a sliver.
                            let long = if share >= 0.005 { (bar.width() * long).max(6.0 * sized) } else { 0.0 };
                            ui.painter().rect_filled(bar.with_max_x(bar.left() + long), 3, Color32::from_rgb(110, 152, 214));
                            ui.painter().text(pos2(bar.right() + 40.0, at.y), Align2::RIGHT_CENTER, format!("{:.0}%", share * 100.0), FontId::proportional(12.0), t().soft.gamma_multiply(sized));
                            room -= 156.0;
                        }
                        if tab.search {
                            let w = line(ui.painter(), at + vec2(44.0, 0.0), room * 0.6, &e.label, text_font(), tone) + 12.0;
                            let folder = match tab.notes.get(&e.name) {
                                Some((_, text)) if !text.is_empty() => text.clone(),
                                _ => path.parent().map_or(String::new(), |p| p.display().to_string()),
                            };
                            line(ui.painter(), at + vec2(44.0 + w, 0.0), room - w, &folder, FontId::proportional(12.0), t().soft);
                        } else {
                            line(ui.painter(), at + vec2(44.0, 0.0), room, &e.label, text_font(), tone);
                        }
                        if type_x < size_x {
                            line(ui.painter(), pos2(type_x + 10.0, at.y), 135.0, &ops::type_of(e), FontId::proportional(12.5), t().soft);
                        }
                        if date_x < size_x {
                            line(ui.painter(), pos2(date_x + 10.0, at.y), 155.0, &ops::date(e.modified), FontId::proportional(12.5), t().soft);
                        }
                    }

                    if let Some((_, color)) = label.and_then(|l| LABELS.get((l.0 as usize).wrapping_sub(1))) {
                        let at = if map { pill.right_top() + vec2(-9.0, 9.0) } else if grid { rect.min + vec2(18.0, 16.0) } else { rect.left_center() + vec2(33.0, 7.0) };
                        ui.painter().circle(at, 4.5, *color, Stroke::new(1.5, t().panel));
                    }
                    if e.is_dir && (tab.search || tab.packed.is_none()) {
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
                    r.context_menu(|ui| file_menu(ui, e, &path, tab.selected.len(), pinned, split, tab.packed.is_some() && !tab.search, acts));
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
        let p = enter(ui.ctx(), since(ui.ctx(), self.own("previewed"), &path), 0.18);
        ui.multiply_opacity(p);
        let inner = pane.shrink(14.0).translate(vec2(0.0, 8.0 * (1.0 - p)));
        let mut facts = vec![ops::type_of(e).to_string(), ops::date(e.modified)];
        match self.sizes.get(&path) {
            Some(Some(size)) => facts.push(ops::human_size(*size)),
            _ if !e.is_dir => facts.push(ops::human_size(e.size)),
            _ => {}
        }
        let name = wrapped(ui.painter(), &e.label, inner.width(), 3, bold(), t().ink, false);
        let mut more: Vec<String> = match self.thumbs.facts(ui.ctx(), &path, e.modified).filter(|_| !e.is_dir) {
            Some(Made::Text(text)) => text.lines().take(6).map(|l| l.replace('\t', "  ")).collect(),
            _ => vec![],
        };
        more.extend(self.set.labels.get(&path).filter(|l| !l.1.is_empty()).map(|l| format!("Note  {}", l.1)));
        let below = Rect::from_min_max(pos2(inner.left(), inner.bottom() - name.size().y - 24.0 - more.len() as f32 * 17.0), inner.max);
        let top = Rect::from_min_max(inner.min, pos2(inner.right(), below.top() - 12.0));
        let under = below.top() + name.size().y + 16.0;
        ui.painter().galley(below.min, name, t().ink);
        for (i, text) in more.iter().enumerate() {
            line(ui.painter(), pos2(below.left(), under + (i + 1) as f32 * 17.0), inner.width(), text, FontId::proportional(12.0), t().soft);
        }
        line(ui.painter(), pos2(below.left(), under), inner.width(), &facts.join("  ·  "), FontId::proportional(12.0), t().soft);
        if e.is_dir {
            folder_icon(ui.painter(), top.center(), 5.0);
        } else if let Some(Made::Text(text)) = self.thumbs.text(ui.ctx(), &path, e.modified) {
            // Made once per file, as it takes longer than a frame should.
            let id = self.own("styled");
            let key = (path.clone(), e.modified, DARKNESS.load(Ordering::Relaxed));
            let kept = ui.data(|d| d.get_temp::<((PathBuf, u64, u8), std::sync::Arc<LayoutJob>)>(id)).filter(|k| k.0 == key);
            let job = kept.map_or_else(|| {
                let job = std::sync::Arc::new(styled(&text, &e.lower, top.width() - 8.0));
                ui.data_mut(|d| d.insert_temp(id, (key, job.clone())));
                job
            }, |k| k.1);
            ui.scope_builder(UiBuilder::new().max_rect(top), |ui| {
                egui::ScrollArea::vertical().id_salt(&path).auto_shrink(false).show(ui, |ui| ui.add(egui::Label::new(job).selectable(false)));
            });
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
        egui::Area::new(self.own("actions")).fixed_pos(bar.min).order(egui::Order::Middle).interactable(on).fade_in(false).show(ui.ctx(), |ui| {
            ui.set_opacity(up);
            ui.allocate_rect(bar, Sense::CLICK);
            if !self.set.glass {
                ui.painter().add(SHADOW.as_shape(bar, ROUND));
            }
            plate(ui.painter(), bar, t().card, t().card.gamma_multiply(0.9));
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
            ui.painter().rect_filled(open.expand(h), 16, t().ink.lerp_to_gamma(t().ink_hover, h));
            ui.painter().text(open.center(), Align2::CENTER_CENTER, "Open", bold(), t().on_ink);
            if r.clicked() {
                acts.push(Act::Open);
            }
        });
    }

    fn shortcuts_dialog(&mut self, ctx: &Context) {
        let Some((waits, said)) = &mut self.shortcuts else { return };
        let was_waiting = waits.is_some();
        let mut close = false;
        let modal = egui::Modal::new(Id::unique("shortcuts")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18)).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(egui::RichText::new("Shortcuts").font(bold()));
            let hint = if !said.is_empty() { &**said } else if was_waiting { "Press the new keys. Backspace for none, Esc to keep the old ones." } else { "Click one to change it." };
            ui.label(egui::RichText::new(hint).font(FontId::proportional(12.0)).color(t().soft));
            ui.add_space(8.0);
            let high = (ui.ctx().content_rect().height() - 220.0).clamp(120.0, 420.0);
            egui::ScrollArea::vertical().max_height(high).auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (command, label, _) in keys::ALL {
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width() - 12.0, 28.0), Sense::click());
                    let r = named(r, label);
                    let on = *waits == Some(command);
                    let h = glide(ui.ctx(), r.id.with("hover"), on || r.hovered() || r.has_focus(), 0.1);
                    ui.painter().rect_filled(rect, 8, t().hover.gamma_multiply(h));
                    line(ui.painter(), rect.left_center() + vec2(10.0, 0.0), 240.0, label, text_font(), t().ink);
                    let now = keys::of(&self.set.keys, command);
                    let text = if on { "press keys…" } else if now.is_empty() { "none" } else { now };
                    let color = if self.set.keys.contains_key(command) || on { t().ink } else { t().soft };
                    ui.painter().text(rect.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, text, FontId::proportional(12.5), color);
                    if r.clicked() {
                        (*waits, *said) = (Some(command), String::new());
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                close = ui.button("Done").clicked();
                if ui.add_enabled(!self.set.keys.is_empty(), egui::Button::new("Back to the usual ones")).clicked() {
                    self.set.keys.clear();
                    (*waits, *said) = (None, String::new());
                }
            });
        });
        if close || modal.should_close() {
            self.shortcuts = None;
        }
    }

    fn note_dialog(&mut self, ctx: &Context) {
        let Some((paths, note)) = &mut self.noting else { return };
        let mut finish = None;
        let modal = egui::Modal::new(Id::unique("note")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18)).show(ctx, |ui| {
            ui.set_width(320.0);
            let of = if let [one] = &paths[..] { name_of(one) } else { format!("{} items", paths.len()) };
            ui.add(egui::Label::new(egui::RichText::new(format!("Note on {of}")).font(bold())).truncate());
            ui.add_space(8.0);
            let edit = ui.add(egui::TextEdit::singleline(note).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() || enter {
                    finish = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    finish = Some(false);
                }
            });
        });
        if finish == Some(true) {
            let (paths, note) = (std::mem::take(paths), note.trim().to_owned());
            for path in paths {
                self.set.labels.entry(path).or_default().1 = note.clone();
            }
            self.set.labels.retain(|_, l| *l != (0, String::new()));
            self.remember();
        }
        if finish.is_some() || modal.should_close() {
            self.noting = None;
        }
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
                    self.tabs[self.active].renamed(path, &new);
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
        let Some((paths, naming)) = &mut self.renaming_many else { return };
        let mut finish = None;
        let modal = egui::Modal::new(Id::unique("rename many")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(18)).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new(format!("Rename {} items", paths.len())).font(bold()));
            ui.add_space(4.0);
            let mut switched = false;
            ui.horizontal(|ui| {
                switched |= ui.selectable_value(&mut naming.replace, false, "New names").clicked();
                switched |= ui.selectable_value(&mut naming.replace, true, "Find and replace").clicked();
            });
            ui.add_space(4.0);
            let mut field = |text: &mut String, hint: &str| ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
            let edits = if naming.replace {
                vec![field(&mut naming.find, "Find"), field(&mut naming.with, "Replace with (empty takes it out)")]
            } else {
                vec![field(&mut naming.pattern, "New name")]
            };
            let enter = edits.iter().any(|e| e.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
            if switched || ui.memory(|m| m.focused()).is_none() && !enter {
                edits[0].request_focus();
            }
            let names = ops::new_names(paths, naming);
            let hint = if naming.replace { format!("{} of {} change. Endings like .jpg stay.", names.len(), paths.len()) } else { "* is the old name, # is a number".into() };
            ui.label(egui::RichText::new(hint).font(FontId::proportional(12.0)).color(t().soft));
            ui.add_space(6.0);
            for (path, new) in names.iter().take(5) {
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
            acts.push(Act::RenameMany(naming.clone()));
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

/// Rectangles in `area` as big as their share, close to squares. Biggest first looks best.
fn squares(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let total: u64 = sizes.iter().sum();
    let scale = area.area() as f64 / total.max(1) as f64;
    let (mut left, mut out, mut at) = (area, Vec::with_capacity(sizes.len()), 0);
    while at < sizes.len() {
        // One row along the shorter side, with as many as make it less stretched.
        let side = left.width().min(left.height()).max(1.0) as f64;
        let worst = |sum: f64, big: f64, small: f64| (side * side * big / (sum * sum)).max(sum * sum / (side * side * small));
        let first = (sizes[at] as f64 * scale).max(1e-6);
        let (mut sum, mut small, mut big, mut end) = (first, first, first, at + 1);
        while end < sizes.len() {
            let next = (sizes[end] as f64 * scale).max(1e-6);
            if worst(sum + next, big.max(next), small.min(next)) > worst(sum, big, small) {
                break;
            }
            (sum, small, big, end) = (sum + next, small.min(next), big.max(next), end + 1);
        }
        let thick = (sum / side) as f32;
        let upright = left.width() >= left.height();
        let mut along = if upright { left.top() } else { left.left() };
        for size in &sizes[at..end] {
            let long = ((*size as f64 * scale).max(1e-6) / sum * side) as f32;
            out.push(if upright {
                Rect::from_min_size(pos2(left.left(), along), vec2(thick, long))
            } else {
                Rect::from_min_size(pos2(along, left.top()), vec2(long, thick))
            });
            along += long;
        }
        if upright { left.min.x += thick } else { left.min.y += thick }
        at = end;
    }
    out
}

/// Text for the preview: code in colours, Markdown as it is meant to look.
fn styled(text: &str, lower: &str, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let dark = DARKNESS.load(Ordering::Relaxed) > 127;
    let tone = |light: [u8; 3], night: [u8; 3]| { let [r, g, b] = if dark { night } else { light }; Color32::from_rgb(r, g, b) };
    let ext = lower.rsplit_once('.').map_or("", |x| x.1);
    if ext == "md" {
        let mut code = false;
        for l in text.lines() {
            let plain = l.trim_start();
            if plain.starts_with("```") {
                code = !code;
                continue;
            }
            let marks = plain.chars().take_while(|c| *c == '#').count();
            if code {
                job.append(l, 0.0, TextFormat::simple(FontId::monospace(10.5), t().soft));
            } else if (1..=6).contains(&marks) && plain[marks..].starts_with(' ') {
                job.append(plain[marks..].trim(), 0.0, TextFormat::simple(FontId::new([17.0, 15.0, 13.5][marks.min(3) - 1], bold().family), t().ink));
            } else {
                let point = plain.strip_prefix("- ").or(plain.strip_prefix("* "));
                if point.is_some() {
                    job.append("•  ", (l.len() - plain.len()) as f32 * 4.0, TextFormat::simple(FontId::proportional(12.0), t().soft));
                }
                for (i, part) in point.unwrap_or(plain).split("**").enumerate() {
                    let font = if i % 2 == 1 { FontId::new(12.0, bold().family) } else { FontId::proportional(12.0) };
                    job.append(&part.replace('`', ""), 0.0, TextFormat::simple(font, t().ink));
                }
            }
            job.append("\n", 0.0, TextFormat::default());
        }
        return job;
    }
    let mut put = |text: &str, color| job.append(text, 0.0, TextFormat::simple(FontId::monospace(10.5), color));
    let is_code = crate::search::kind_of(lower, false).is_some_and(|k| KINDS[k].name == "Code") || matches!(ext, "bat" | "cmd" | "ps1" | "ini" | "xml" | "rb" | "php" | "lua" | "kt" | "swift");
    if !is_code {
        put(text, t().ink);
        return job;
    }
    // shortcut: the same words for every language, and no strings over several lines; use a real highlighter if that looks wrong
    const WORDS: &[&str] = &[
        "as", "async", "await", "bool", "break", "case", "catch", "char", "class", "const", "continue", "def", "default", "do", "elif", "else", "enum",
        "except", "export", "extends", "extern", "false", "False", "finally", "fn", "for", "from", "func", "function", "if", "impl", "import", "in", "int",
        "interface", "lambda", "let", "loop", "match", "mod", "move", "mut", "new", "None", "null", "package", "private", "pub", "public", "raise", "ref",
        "return", "self", "Self", "static", "string", "struct", "super", "switch", "this", "throw", "trait", "true", "True", "try", "type", "unsafe", "use",
        "using", "var", "void", "where", "while", "with", "yield",
    ];
    let mark = match ext {
        "py" | "toml" | "yaml" | "yml" | "sh" | "ps1" | "rb" => "#",
        "sql" | "lua" => "--",
        "ini" => ";",
        _ => "//",
    };
    let (word, quote, number) = (tone([150, 60, 170], [200, 150, 230]), tone([40, 125, 70], [140, 200, 140]), tone([180, 95, 20], [230, 175, 110]));
    let mut inside = false;
    for l in text.split_inclusive('\n') {
        let mut rest = l;
        while let Some(c) = rest.chars().next() {
            let (end, color) = if inside || (mark == "//" && rest.starts_with("/*")) {
                let end = rest.find("*/").map(|i| i + 2);
                inside = end.is_none();
                (end.unwrap_or(rest.len()), t().soft)
            } else if rest.starts_with(mark) {
                (rest.len(), t().soft)
            } else if c == '"' || (c == '\'' && mark != "//") {
                let mut escaped = false;
                let end = rest.char_indices().skip(1).find(|(_, x)| {
                    let found = *x == c && !escaped;
                    escaped = *x == '\\' && !escaped;
                    found
                });
                (end.map_or(rest.len(), |e| e.0 + 1), quote)
            } else if c.is_alphanumeric() || c == '_' {
                let end = rest.find(|x: char| !x.is_alphanumeric() && x != '_').unwrap_or(rest.len());
                (end, if c.is_ascii_digit() { number } else if WORDS.contains(&&rest[..end]) { word } else { t().ink })
            } else {
                // At least this letter, up to where one of the above may start.
                let next = rest.char_indices().skip(1).find(|(i, x)| x.is_alphanumeric() || matches!(x, '_' | '"' | '\'') || rest[*i..].starts_with(mark) || rest[*i..].starts_with("/*"));
                (next.map_or(rest.len(), |n| n.0), t().ink)
            };
            put(&rest[..end], color);
            rest = &rest[end..];
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_fills_its_area() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        let sizes = [6_000_000_000, 6_000_000, 4_000_000, 3, 0, 9_000_000_000];
        let all = squares(&sizes, area);
        let total: u64 = sizes.iter().sum();
        for (rect, size) in all.iter().zip(sizes) {
            assert!((rect.area() - 240_000.0 * size as f32 / total as f32).abs() < 1.0, "{rect:?}");
            assert!(area.expand(0.5).contains_rect(*rect), "{rect:?}");
        }
        let even = squares(&[1; 6], area);
        assert!(even.iter().all(|r| r.width() / r.height() < 2.1 && r.height() / r.width() < 2.1));
        assert!(squares(&[], area).is_empty());
    }

    #[test]
    fn colours_keep_every_letter() {
        let code = "fn a() { let s = \"x \\\" // no\"; } // yes é\n/* two\nlines */ 12 'q\n";
        for name in ["a.rs", "a.py", "a.sql", "a.txt"] {
            assert_eq!(styled(code, name, 200.0).text, code, "{name}");
        }
        assert_eq!(styled("# Big\n- **one** `two`\n```\n# x\n```", "a.md", 200.0).text, "Big\n•  one two\n# x\n");
    }
}
