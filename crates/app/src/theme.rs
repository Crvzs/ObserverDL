//! Observer OS visual language: nocturnal surfaces, sodium accent, hairline
//! borders, zero-radius geometry, and bundled editorial/data typography.
//!
//! Palette tokens and component silhouettes are ported from the MIT-licensed
//! `Crvzs/Audio-Music-Converter` `src/theme.rs` so ObserverDL shares the same
//! visual family.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Margin, Pos2, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

pub use crate::fonts::{display, mono, ui_font, DISPLAY_FAMILY};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

pub const INK_950: Color32 = Color32::from_rgb(0x05, 0x06, 0x05);
pub const INK_900: Color32 = Color32::from_rgb(0x08, 0x0a, 0x08);
pub const INK_850: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x0b);
pub const INK_800: Color32 = Color32::from_rgb(0x0e, 0x11, 0x0e);
pub const INK_700: Color32 = Color32::from_rgb(0x15, 0x19, 0x15);
pub const INK_600: Color32 = Color32::from_rgb(0x1e, 0x23, 0x1e);

pub const BONE_100: Color32 = Color32::from_rgb(0xe9, 0xe3, 0xd3);
pub const BONE_300: Color32 = Color32::from_rgb(0xc9, 0xc1, 0xae);
pub const BONE_500: Color32 = Color32::from_rgb(0x94, 0x8c, 0x7a);
pub const BONE_700: Color32 = Color32::from_rgb(0x8a, 0x82, 0x70);

pub const SODIUM: Color32 = Color32::from_rgb(0xe3, 0xa3, 0x4b);
pub const VERDIGRIS: Color32 = Color32::from_rgb(0x6f, 0x8f, 0x7c);
pub const BLOOD: Color32 = Color32::from_rgb(0xd4, 0x6a, 0x5e);
pub const PAPER: Color32 = Color32::from_rgb(0xe7, 0xdf, 0xc9);
pub const LIME: Color32 = Color32::from_rgb(0xb7, 0xff, 0x3c);
pub const YELLOW: Color32 = Color32::from_rgb(0xff, 0xe4, 0x5c);
pub const CYAN: Color32 = Color32::from_rgb(0x57, 0xe8, 0xe8);
pub const COBALT: Color32 = Color32::from_rgb(0x5b, 0x7c, 0xff);

pub const RAINBOW: [Color32; 8] = [
    LIME,
    YELLOW,
    SODIUM,
    BLOOD,
    Color32::from_rgb(0xff, 0x5b, 0xd1),
    COBALT,
    CYAN,
    VERDIGRIS,
];

/// Translucent version of a palette color.
pub fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// Bone at an alpha, used for every hairline in the app.
pub fn bone(a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(0xe9, 0xe3, 0xd3, a)
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

/// Left navigation rail padding.
pub const RAIL_SIDE_MARGIN: i8 = 16;

pub fn top_strip_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_900)
        .inner_margin(Margin::symmetric(14, 0))
}

pub fn rail_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_900)
        .inner_margin(Margin::symmetric(RAIL_SIDE_MARGIN, 0))
}

pub fn central_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_950)
        .inner_margin(Margin::symmetric(28, 0))
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_900)
        .stroke(Stroke::new(1.0_f32, bone(30)))
        .corner_radius(CornerRadius::same(0))
        .inner_margin(Margin::same(16))
}

pub fn inset_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_950)
        .stroke(Stroke::new(1.0_f32, bone(15)))
        .corner_radius(CornerRadius::same(0))
        .inner_margin(Margin::same(12))
}

pub fn footer_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(INK_900)
        .stroke(Stroke::new(1.0_f32, bone(30)))
        .inner_margin(Margin::symmetric(16, 6))
}

/// Installs fonts and the Observer OS style.
pub fn install(ctx: &egui::Context) {
    crate::fonts::install(ctx);
}

// ---------------------------------------------------------------------------
// Typography helpers
// ---------------------------------------------------------------------------

pub fn micro(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(mono(8.5)).color(BONE_500));
}

pub fn hairline(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0_f32, bone(20)),
    );
}

pub fn elide(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// Buttons & chips
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

/// Draws the keyboard-focus ring around a hand-painted widget.
pub fn focus_ring(ui: &Ui, rect: Rect, focused: bool) {
    if focused {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(0),
            Stroke::new(1.0_f32, SODIUM),
            StrokeKind::Outside,
        );
    }
}

/// Hand-painted Observer OS button. Returns a click response.
pub fn button(ui: &mut Ui, label: &str, kind: ButtonKind, enabled: bool) -> Response {
    let font = ui_font(11.5);
    let measure = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font.clone(), BONE_100));
    let min_width = match kind {
        ButtonKind::Primary => 128.0,
        _ => 78.0,
    };
    let size = Vec2::new((measure.size().x + 30.0).max(min_width), 34.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && response.hovered();

    let (fill, border, fg) = match (kind, enabled, hovered) {
        (_, false, _) => (INK_850, bone(15), BONE_700),
        (ButtonKind::Primary, true, false) => (SODIUM, SODIUM, INK_950),
        (ButtonKind::Primary, true, true) => (Color32::from_rgb(0xf2, 0xb4, 0x5c), YELLOW, INK_950),
        (ButtonKind::Secondary, true, false) => (INK_800, bone(60), BONE_100),
        (ButtonKind::Secondary, true, true) => (INK_700, SODIUM, SODIUM),
        (ButtonKind::Danger, true, false) => (INK_800, alpha(BLOOD, 140), BLOOD),
        (ButtonKind::Danger, true, true) => (BLOOD, BLOOD, INK_950),
    };

    ui.painter().rect(
        rect,
        CornerRadius::same(0),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, fg));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);

    focus_ring(ui, rect, response.has_focus());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));

    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Compact mono action button used for inline row actions.
pub fn small(ui: &mut Ui, label: &str) -> Response {
    let font = mono(9.5);
    let measure = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font.clone(), BONE_300));
    let size = Vec2::new(measure.size().x + 18.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    let (fill, border, fg) = if hovered {
        (INK_700, SODIUM, SODIUM)
    } else {
        (INK_850, bone(30), BONE_300)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(0),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, fg));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);
    focus_ring(ui, rect, response.has_focus());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Compact selectable chip (used for presets, tabs, and quality choices).
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let font = mono(9.5);
    let measure = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font.clone(), BONE_300));
    let size = Vec2::new(measure.size().x + 18.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    let (fill, border, fg) = if selected {
        (SODIUM, SODIUM, INK_950)
    } else if hovered {
        (INK_700, SODIUM, SODIUM)
    } else {
        (INK_850, bone(30), BONE_300)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(0),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, fg));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);
    focus_ring(ui, rect, response.has_focus());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ---------------------------------------------------------------------------
// Painted components
// ---------------------------------------------------------------------------

pub fn section_header(ui: &mut Ui, number: &str, title: &str, meta: &str) -> Rect {
    let top = ui.cursor().min;
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(RichText::new(number).font(mono(10.0)).color(SODIUM));
        ui.add_space(8.0);
        ui.label(RichText::new(title).font(display(24.0)).color(BONE_100));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !meta.is_empty() {
                ui.label(RichText::new(meta).font(mono(9.0)).color(BONE_500));
            }
        });
    });
    ui.add_space(7.0);

    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0_f32, bone(30)),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(
            Pos2::new(rect.left(), rect.top() - 1.0),
            Vec2::new(30.0, 2.0),
        ),
        CornerRadius::same(0),
        SODIUM,
    );

    Rect::from_min_size(top, Vec2::new(width, (rect.bottom() - top.y).max(0.0)))
}

pub fn stat_cell(ui: &mut Ui, label: &str, value: &str, accent: Color32) -> Response {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).font(mono(8.0)).color(BONE_500));
        ui.label(RichText::new(value).font(display(19.0)).color(accent));
    })
    .response
}

pub fn kv_row(ui: &mut Ui, label: &str, value: &str, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 19.0), Sense::hover());
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        mono(8.5),
        BONE_500,
    );
    painter.text(
        Pos2::new(rect.right(), rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        mono(10.5),
        accent,
    );
}

pub fn status_pill(ui: &mut Ui, label: &str, dot: Color32, fg: Color32) -> Response {
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), mono(9.0), fg));
    let size = Vec2::new(galley.size().x + 32.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(2),
        INK_850,
        Stroke::new(1.0_f32, bone(30)),
        StrokeKind::Inside,
    );
    ui.painter()
        .circle_filled(Pos2::new(rect.left() + 10.0, rect.center().y), 3.0, dot);
    ui.painter().galley(
        Pos2::new(rect.left() + 19.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    response
}

pub fn paint_tag(
    painter: &egui::Painter,
    rect: Rect,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) {
    painter.rect(
        rect,
        CornerRadius::same(2),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    painter.text(rect.center(), Align2::CENTER_CENTER, text, mono(8.5), fg);
}

/// Segmented activity bar used for aggregate and per-file progress.
pub fn segmented_bar(ui: &mut Ui, width: f32, progress: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 10.0), Sense::hover());
    paint_segmented(ui.painter(), rect, progress, color);
    response
}

/// Per-segment activity bar displaying each live [`observerdl_core::model::SegmentState`]
/// range proportionally across the bar width, falling back to [`segmented_bar`] when no
/// segment checkpoints exist yet.
pub fn segment_activity_bar(
    ui: &mut Ui,
    width: f32,
    segments: &[observerdl_core::model::SegmentState],
    total_bytes: Option<u64>,
    fallback_progress: f32,
    color: Color32,
) -> Response {
    if segments.is_empty() {
        return segmented_bar(ui, width, fallback_progress, color);
    }
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 10.0), Sense::hover());
    let painter = ui.painter();
    let seg_total: u64 = segments
        .iter()
        .map(|s| s.end_byte.saturating_sub(s.start_byte).saturating_add(1))
        .sum();
    let denom = total_bytes.filter(|t| *t > 0).unwrap_or(seg_total).max(1) as f32;
    let gap = if segments.len() > 1 { 1.5 } else { 0.0 };
    let usable_w = (rect.width() - gap * (segments.len().saturating_sub(1)) as f32).max(1.0);

    let mut cursor_x = rect.left();
    for (idx, seg) in segments.iter().enumerate() {
        let seg_len = seg
            .end_byte
            .saturating_sub(seg.start_byte)
            .saturating_add(1)
            .max(1);
        let seg_w = if idx + 1 == segments.len() {
            (rect.right() - cursor_x).max(2.0)
        } else {
            ((seg_len as f32 / denom) * usable_w).max(2.0)
        };
        let cell = Rect::from_min_size(
            Pos2::new(cursor_x, rect.top()),
            Vec2::new(seg_w.min((rect.right() - cursor_x).max(0.0)), rect.height()),
        );
        painter.rect_filled(cell, CornerRadius::same(0), INK_700);
        let frac = (seg.downloaded_bytes as f32 / seg_len as f32).clamp(0.0, 1.0);
        if frac > 0.0 {
            let fill_color = if seg.done { VERDIGRIS } else { color };
            let fill = Rect::from_min_size(cell.min, Vec2::new(cell.width() * frac, cell.height()));
            painter.rect_filled(fill, CornerRadius::same(0), fill_color);
        }
        cursor_x = cell.right() + gap;
    }
    response
}

/// Crisp vector checkmark painted directly so typography never shows missing-glyph boxes.
pub fn checkmark(ui: &mut Ui, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p1 = Pos2::new(rect.left() + rect.width() * 0.16, rect.top() + rect.height() * 0.54);
    let p2 = Pos2::new(rect.left() + rect.width() * 0.42, rect.top() + rect.height() * 0.78);
    let p3 = Pos2::new(rect.left() + rect.width() * 0.86, rect.top() + rect.height() * 0.24);
    let stroke = Stroke::new(1.75_f32, color);
    ui.painter().line_segment([p1, p2], stroke);
    ui.painter().line_segment([p2, p3], stroke);
    response
}

pub fn paint_segmented(painter: &egui::Painter, rect: Rect, progress: f32, color: Color32) {
    let cells = 10usize;
    let gap = 2.0;
    let cell_w = (rect.width() - gap * (cells - 1) as f32) / cells as f32;
    let filled = progress.clamp(0.0, 1.0) * cells as f32;

    for i in 0..cells {
        let x = rect.left() + i as f32 * (cell_w + gap);
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(cell_w, rect.height()));
        painter.rect_filled(cell, CornerRadius::same(0), INK_700);

        let fraction = (filled - i as f32).clamp(0.0, 1.0);
        if fraction > 0.0 {
            let fill = Rect::from_min_size(cell.min, Vec2::new(cell_w * fraction, cell.height()));
            painter.rect_filled(fill, CornerRadius::same(0), color);
        }
    }
}

pub fn rainbow_rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 3.0), Sense::hover());
    paint_rainbow(ui.painter(), rect);
}

pub fn paint_rainbow(painter: &egui::Painter, rect: Rect) {
    let count = RAINBOW.len() as f32;
    let width = rect.width() / count;
    for (index, color) in RAINBOW.iter().enumerate() {
        let left = rect.left() + index as f32 * width;
        let right = if index + 1 == RAINBOW.len() {
            rect.right()
        } else {
            left + width
        };
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(left, rect.top()), Pos2::new(right, rect.bottom())),
            CornerRadius::same(0),
            *color,
        );
    }
}

// ---------------------------------------------------------------------------
// Brand mark & icon
// ---------------------------------------------------------------------------

/// ObserverDL mark: an "O" and "D" monogram on an ink tile with the rainbow strip.
pub fn logo(ui: &mut Ui, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_logo(ui.painter(), rect);
    response
}

pub fn paint_logo(painter: &egui::Painter, rect: Rect) {
    painter.rect(
        rect,
        CornerRadius::same(0),
        INK_850,
        Stroke::new(1.0_f32, bone(55)),
        StrokeKind::Inside,
    );

    let strip_h = (rect.height() * 0.07).max(2.0);
    let strip = Rect::from_min_max(
        Pos2::new(rect.left() + 1.0, rect.bottom() - 1.0 - strip_h),
        Pos2::new(rect.right() - 1.0, rect.bottom() - 1.0),
    );
    paint_rainbow(painter, strip);

    let glyph = rect.height() * 0.44;
    let center_y = (rect.top() + strip.top()) * 0.5;
    painter.text(
        Pos2::new(rect.left() + rect.width() * 0.34, center_y),
        Align2::CENTER_CENTER,
        "O",
        display(glyph),
        BONE_100,
    );
    painter.text(
        Pos2::new(rect.left() + rect.width() * 0.68, center_y),
        Align2::CENTER_CENTER,
        "D",
        display(glyph),
        SODIUM,
    );
}

/// Window/taskbar/tray icon in the Observer OS family.
pub fn app_icon() -> egui::IconData {
    const SIZE: u32 = 256;
    const SS: u32 = 4;
    let big = SIZE * SS;
    let mut buf = vec![0u8; (big * big * 3) as usize];

    let ink = (INK_850.r(), INK_850.g(), INK_850.b());
    let border = (0x3a_u8, 0x38_u8, 0x31_u8);
    let bone_color = (BONE_100.r(), BONE_100.g(), BONE_100.b());
    let sodium = (SODIUM.r(), SODIUM.g(), SODIUM.b());

    let mut put = |x: u32, y: u32, color: (u8, u8, u8)| {
        let index = ((y * big + x) * 3) as usize;
        buf[index] = color.0;
        buf[index + 1] = color.1;
        buf[index + 2] = color.2;
    };

    for y in 0..big {
        for x in 0..big {
            let edge = x < SS || y < SS || x >= big - SS || y >= big - SS;
            put(x, y, if edge { border } else { ink });
        }
    }

    // Rainbow strip along the bottom edge inset by the border.
    let strip_top = (big as f32 * 0.885) as u32;
    let strip_bottom = (big as f32 * 0.925) as u32;
    for y in strip_top..strip_bottom {
        for x in SS..big - SS {
            let band = ((x - SS) as f32 / (big - 2 * SS) as f32 * RAINBOW.len() as f32)
                .floor()
                .min(RAINBOW.len() as f32 - 1.0) as usize;
            let color = RAINBOW[band];
            put(x, y, (color.r(), color.g(), color.b()));
        }
    }

    // "O": sodium ring left of centre.
    let stroke = 0.060_f32;
    let (cx, cy, radius) = (0.335_f32, 0.455_f32, 0.155_f32);
    let edge = radius + stroke;
    let min_x = (((cx - edge) * big as f32).floor().max(0.0)) as u32;
    let max_x = ((((cx + edge) * big as f32).ceil()) as u32).min(big - 1);
    let min_y = (((cy - edge) * big as f32).floor().max(0.0)) as u32;
    let max_y = ((((cy + edge) * big as f32).ceil()) as u32).min(big - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let nx = (x as f32 + 0.5) / big as f32;
            let ny = (y as f32 + 0.5) / big as f32;
            let distance = ((nx - cx).powi(2) + (ny - cy).powi(2)).sqrt();
            if (distance - radius).abs() <= stroke * 0.5 {
                put(x, y, sodium);
            }
        }
    }

    // Downward download arrow right of centre in bone.
    let arrow = [(0.665_f32, 0.30_f32), (0.665, 0.58)];
    paint_stroke(&mut put, big, arrow[0], arrow[1], 0.058, bone_color);
    paint_stroke(
        &mut put,
        big,
        (0.575, 0.495),
        (0.665, 0.585),
        0.058,
        bone_color,
    );
    paint_stroke(
        &mut put,
        big,
        (0.755, 0.495),
        (0.665, 0.585),
        0.058,
        bone_color,
    );

    // Box-filter down to the final size.
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let samples = SS * SS;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum = [0u32; 3];
            for sy in 0..SS {
                for sx in 0..SS {
                    let index = (((y * SS + sy) * big + (x * SS + sx)) * 3) as usize;
                    sum[0] += buf[index] as u32;
                    sum[1] += buf[index + 1] as u32;
                    sum[2] += buf[index + 2] as u32;
                }
            }
            rgba.extend_from_slice(&[
                (sum[0] / samples) as u8,
                (sum[1] / samples) as u8,
                (sum[2] / samples) as u8,
                255,
            ]);
        }
    }

    egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}

fn paint_stroke(
    put: &mut impl FnMut(u32, u32, (u8, u8, u8)),
    big: u32,
    from: (f32, f32),
    to: (f32, f32),
    thickness: f32,
    color: (u8, u8, u8),
) {
    let (ax, ay) = from;
    let (bx, by) = to;
    let half = thickness * 0.5;
    let min_x = ((ax.min(bx) - half) * big as f32).floor().max(0.0) as u32;
    let max_x = (((ax.max(bx) + half) * big as f32).ceil() as u32).min(big - 1);
    let min_y = ((ay.min(by) - half) * big as f32).floor().max(0.0) as u32;
    let max_y = (((ay.max(by) + half) * big as f32).ceil() as u32).min(big - 1);
    let vx = bx - ax;
    let vy = by - ay;
    let length2 = vx * vx + vy * vy;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = (x as f32 + 0.5) / big as f32;
            let py = (y as f32 + 0.5) / big as f32;
            let t = if length2 <= f32::EPSILON {
                0.0
            } else {
                (((px - ax) * vx + (py - ay) * vy) / length2).clamp(0.0, 1.0)
            };
            let dx = px - (ax + t * vx);
            let dy = py - (ay + t * vy);
            if (dx * dx + dy * dy).sqrt() <= half {
                put(x, y, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_icon_is_opaque_square_with_mark() {
        let icon = app_icon();
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        assert!(icon.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
        let distinct: std::collections::HashSet<&[u8]> = icon.rgba.chunks_exact(4).collect();
        assert!(distinct.len() > 20, "icon should carry the mark");
    }

    #[test]
    fn elide_preserves_short_strings() {
        assert_eq!(elide("short", 10), "short");
        assert_eq!(elide("0123456789", 5), "0123…");
    }
}
