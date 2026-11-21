//! MODULE_CONTRACT: Ubuntu GNOME (Libadwaita Dark/Light + Yaru `#E95420`) visual theme definitions, semantic color palette, and procedural RGBA window icon generator for `bmphone-app`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; adapts dynamically to `ThemeMode` (`Dark` / `Light`) without resetting application state; maintains high-contrast legibility across all surfaces.
//! SAFETY_AND_RT: Pure CPU styling structures and deterministic `32x32` RGBA icon synthesis.

use bmphone_core::ThemeMode;
use egui::{
    Color32, Context, CornerRadius, FontId, IconData, Margin, Stroke, Style, TextStyle, Visuals,
};

/// Semantic color palette matching Ubuntu GNOME (Libadwaita + Yaru).
#[derive(Debug, Clone, Copy)]
pub struct GnomeYaruPalette {
    pub bg_window: Color32,
    pub bg_card: Color32,
    pub bg_elevated: Color32,
    pub border: Color32,
    pub fg_primary: Color32,
    pub fg_muted: Color32,
    pub accent_yaru: Color32,
    pub green_online: Color32,
    pub blue_peer: Color32,
    pub amber_warn: Color32,
    pub red_danger: Color32,
}

impl GnomeYaruPalette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg_window: Color32::from_rgb(36, 36, 36),
                bg_card: Color32::from_rgb(48, 48, 48),
                bg_elevated: Color32::from_rgb(58, 58, 58),
                border: Color32::from_rgb(68, 68, 68),
                fg_primary: Color32::from_rgb(246, 245, 244),
                fg_muted: Color32::from_rgb(154, 153, 150),
                accent_yaru: Color32::from_rgb(233, 84, 32),
                green_online: Color32::from_rgb(46, 194, 126),
                blue_peer: Color32::from_rgb(98, 160, 234),
                amber_warn: Color32::from_rgb(245, 194, 17),
                red_danger: Color32::from_rgb(224, 27, 36),
            },
            ThemeMode::Light => Self {
                bg_window: Color32::from_rgb(250, 250, 250),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_elevated: Color32::from_rgb(238, 238, 236),
                border: Color32::from_rgb(220, 218, 214),
                fg_primary: Color32::from_rgb(46, 52, 54),
                fg_muted: Color32::from_rgb(110, 109, 107),
                accent_yaru: Color32::from_rgb(233, 84, 32),
                green_online: Color32::from_rgb(38, 162, 105),
                blue_peer: Color32::from_rgb(53, 132, 228),
                amber_warn: Color32::from_rgb(205, 147, 9),
                red_danger: Color32::from_rgb(192, 28, 40),
            },
        }
    }
}

/// Applies the Ubuntu GNOME Libadwaita + Yaru visual style to an `egui::Context`.
pub fn apply_gnome_yaru_theme(ctx: &Context, mode: ThemeMode) -> GnomeYaruPalette {
    let pal = GnomeYaruPalette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.panel_fill = pal.bg_window;
    visuals.window_fill = pal.bg_card;
    visuals.extreme_bg_color = pal.bg_card;
    visuals.faint_bg_color = pal.bg_elevated;
    visuals.override_text_color = Some(pal.fg_primary);
    visuals.selection.bg_fill = pal.accent_yaru.gamma_multiply(0.32);
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0_f32, pal.border);

    let rounding = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.noninteractive.corner_radius = rounding;

    visuals.widgets.inactive.bg_fill = pal.bg_card;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.inactive.corner_radius = rounding;

    visuals.widgets.hovered.bg_fill = pal.bg_elevated;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_elevated;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.hovered.corner_radius = rounding;

    visuals.widgets.active.bg_fill = pal.accent_yaru;
    visuals.widgets.active.weak_bg_fill = pal.accent_yaru;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = rounding;

    let mut style = Style {
        visuals,
        ..Style::default()
    };
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = Margin::same(10);
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(16.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));

    ctx.set_style(style);
    pal
}

/// Generates a clean `32x32` RGBA rounded Yaru orange badge icon for Wayland/X11 window decorations.
pub fn build_window_icon() -> IconData {
    let side = 32usize;
    let mut rgba = vec![0u8; side * side * 4];
    for y in 0..side {
        for x in 0..side {
            let fx = (x as f32 + 0.5) - 16.0;
            let fy = (y as f32 + 0.5) - 16.0;
            let dist = (fx * fx + fy * fy).sqrt();
            let idx = (y * side + x) * 4;
            if dist <= 14.5 {
                let edge_alpha = ((14.5 - dist) * 255.0).clamp(0.0, 255.0) as u8;
                // Inner white handset-dot motif
                let dot_left = ((fx + 4.5).powi(2) + (fy - 2.0).powi(2)).sqrt();
                let dot_mid = (fx.powi(2) + fy.powi(2)).sqrt();
                let dot_right = ((fx - 4.5).powi(2) + (fy + 2.0).powi(2)).sqrt();
                if dot_left <= 2.4 || dot_mid <= 2.0 || dot_right <= 2.4 {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = edge_alpha;
                } else {
                    rgba[idx] = 233;
                    rgba[idx + 1] = 84;
                    rgba[idx + 2] = 32;
                    rgba[idx + 3] = edge_alpha;
                }
            }
        }
    }
    IconData {
        rgba,
        width: side as u32,
        height: side as u32,
    }
}
