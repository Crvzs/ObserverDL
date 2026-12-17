//! Bundled Observer OS typography: Fraunces (display), Archivo (UI), Departure Mono (data).
//!
//! Fonts are compiled into the binary with `include_bytes!` so the app renders
//! identically offline with no system font dependencies.

use std::sync::Arc;

use eframe::egui;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Vec2,
};

use crate::theme::{
    bone, BLOOD, BONE_100, BONE_300, BONE_500, INK_600, INK_700, INK_800, INK_850, INK_900,
    INK_950, SODIUM, VERDIGRIS,
};

/// Font family name used for Fraunces display headings.
pub const DISPLAY_FAMILY: &str = "observer-display";

/// Fraunces display font id.
pub fn display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(DISPLAY_FAMILY.into()))
}

/// Archivo UI body font id.
pub fn ui_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Departure Mono data font id.
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Installs bundled fonts and the Observer OS dark visual style on `ctx`.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "observer-archivo".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Archivo-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "observer-fraunces".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Fraunces-Display.ttf"
        ))),
    );
    fonts.font_data.insert(
        "observer-departure".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/DepartureMono-Regular.otf"
        ))),
    );

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "observer-archivo".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "observer-departure".to_owned());
    fonts.families.insert(
        FontFamily::Name(DISPLAY_FAMILY.into()),
        vec![
            "observer-fraunces".to_owned(),
            "observer-archivo".to_owned(),
        ],
    );

    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(TextStyle::Heading, display(24.0));
    style.text_styles.insert(TextStyle::Body, ui_font(13.0));
    style.text_styles.insert(TextStyle::Button, ui_font(12.0));
    style.text_styles.insert(TextStyle::Small, ui_font(10.5));
    style.text_styles.insert(TextStyle::Monospace, mono(10.5));

    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(BONE_300);
    visuals.weak_text_color = Some(BONE_500);
    visuals.panel_fill = INK_950;
    visuals.window_fill = INK_900;
    visuals.extreme_bg_color = INK_950;
    visuals.text_edit_bg_color = Some(INK_950);
    visuals.faint_bg_color = INK_900;
    visuals.code_bg_color = INK_850;
    visuals.window_stroke = Stroke::new(1.0_f32, bone(40));
    visuals.window_corner_radius = CornerRadius::same(0);
    visuals.menu_corner_radius = CornerRadius::same(0);
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.selection.bg_fill = SODIUM;
    visuals.selection.stroke = Stroke::new(1.0_f32, INK_950);
    visuals.hyperlink_color = VERDIGRIS;
    visuals.warn_fg_color = SODIUM;
    visuals.error_fg_color = BLOOD;

    let widget = |fill: Color32, stroke: Color32, fg: Color32| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0_f32, stroke),
        corner_radius: CornerRadius::same(0),
        fg_stroke: Stroke::new(1.0_f32, fg),
        expansion: 0.0,
    };

    visuals.widgets.noninteractive = widget(Color32::TRANSPARENT, bone(20), BONE_300);
    visuals.widgets.inactive = widget(INK_800, bone(40), BONE_100);
    visuals.widgets.hovered = widget(INK_700, SODIUM, BONE_100);
    visuals.widgets.active = widget(INK_600, SODIUM, SODIUM);
    visuals.widgets.open = widget(INK_700, SODIUM, BONE_100);
    style.visuals = visuals;

    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(0);
    style.spacing.menu_margin = Margin::symmetric(8, 6);
    style.spacing.interact_size = Vec2::new(36.0, 28.0);
    style.spacing.indent = 16.0;
    style.spacing.scroll = {
        let mut scroll = egui::style::ScrollStyle::solid();
        scroll.bar_width = 5.0;
        scroll.bar_inner_margin = 4.0;
        scroll.bar_outer_margin = 2.0;
        scroll.handle_min_length = 24.0;
        scroll
    };
    style.animation_time = 0.14;

    ctx.set_style(style);
}
