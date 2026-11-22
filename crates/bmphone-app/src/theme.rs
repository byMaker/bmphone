//! MODULE_CONTRACT: Ubuntu GNOME (Libadwaita Dark/Light + Yaru `#E95420`) visual palette, design tokens (`UiTokens`, `ControlSize`), typography setup (`install_ui_fonts`), `egui::Visuals` integration, and RGBA window icon synthesis.
//! INVARIANTS: `#![forbid(unsafe_code)]`; `widgets.active.fg_stroke` always uses `pal.fg_primary` (never `Color32::WHITE`) so `Visuals::strong_text_color()` maintains full contrast in both Light and Dark themes; `override_text_color` remains `None`.
//! SAFETY_AND_RT: Pure CPU styling structures and deterministic `32x32` RGBA icon synthesis.

use std::sync::Arc;

use bmphone_core::{SystemUiFonts, ThemeMode};
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, IconData,
    Margin, Stroke, Style, TextStyle, Visuals,
};

/// Standardized interactive control size tiers (analogous to component `size="sm" | "md" | "lg"` props).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSize {
    /// Compact chips & secondary header/popover controls (`28 px` tall, `12.5 px` text).
    Sm,
    /// Standard list-row actions & icon buttons (`32 px` tall, `13.5 px` text).
    Md,
    /// Primary form buttons & full-width CTAs (`40 px` tall, `14.5 px` text).
    Lg,
}

impl ControlSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Sm => TOKENS.chip_height,
            Self::Md => TOKENS.row_btn_height,
            Self::Lg => TOKENS.form_btn_height,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            Self::Sm => TOKENS.font_sub,
            Self::Md => 13.5,
            Self::Lg => TOKENS.font_body,
        }
    }
}

/// Centralized design tokens governing geometry, spacing, and typography across all `bmphone-app` components and views.
#[derive(Debug, Clone, Copy)]
pub struct UiTokens {
    pub window_radius: u8,
    pub card_radius: u8,
    pub popover_radius: u8,
    pub badge_radius: u8,
    pub panel_margin: f32,
    pub card_margin: i8,
    pub row_action_gap: f32,
    pub section_gap: f32,
    pub header_btn_size: f32,
    pub input_height: f32,
    pub chip_height: f32,
    pub row_btn_height: f32,
    pub call_pill_height: f32,
    pub form_btn_height: f32,
    pub cta_height: f32,
    pub dialpad_key_height: f32,
    pub bottom_nav_height: f32,
    pub list_row_height: f32,
    pub account_row_height: f32,
    pub font_hero: f32,
    pub font_timer: f32,
    pub font_heading: f32,
    pub font_section: f32,
    pub font_body: f32,
    pub font_sub: f32,
    pub font_tiny: f32,
}

/// Global design token instance shared across all UI components and views.
pub const TOKENS: UiTokens = UiTokens {
    window_radius: 16,
    card_radius: 16,
    popover_radius: 14,
    badge_radius: 14,
    panel_margin: 12.0,
    card_margin: 14,
    row_action_gap: 6.0,
    section_gap: 6.0,
    header_btn_size: 34.0,
    input_height: 42.0,
    chip_height: 28.0,
    row_btn_height: 32.0,
    call_pill_height: 38.0,
    form_btn_height: 40.0,
    cta_height: 44.0,
    dialpad_key_height: 50.0,
    bottom_nav_height: 50.0,
    list_row_height: 38.0,
    account_row_height: 56.0,
    font_hero: 19.5,
    font_timer: 15.5,
    font_heading: 18.5,
    font_section: 15.5,
    font_body: 14.5,
    font_sub: 12.5,
    font_tiny: 11.5,
};

/// Semantic color palette matching Ubuntu GNOME (Libadwaita + Yaru).
#[derive(Debug, Clone, Copy)]
pub struct GnomeYaruPalette {
    pub is_dark: bool,
    pub bg_window: Color32,
    pub bg_card: Color32,
    pub bg_subtle: Color32,
    pub bg_input: Color32,
    pub border: Color32,
    pub fg_primary: Color32,
    pub fg_muted: Color32,
    pub accent_yaru: Color32,
    pub green_online: Color32,
    pub blue_peer: Color32,
    pub amber_warn: Color32,
    pub red_danger: Color32,
    pub shadow_soft: Color32,
}

impl GnomeYaruPalette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                is_dark: true,
                bg_window: Color32::from_rgb(34, 34, 34),
                bg_card: Color32::from_rgb(46, 46, 46),
                bg_subtle: Color32::from_rgb(56, 56, 56),
                bg_input: Color32::from_rgb(37, 37, 37),
                border: Color32::from_rgb(66, 66, 66),
                fg_primary: Color32::from_rgb(244, 244, 242),
                fg_muted: Color32::from_rgb(158, 157, 154),
                accent_yaru: Color32::from_rgb(233, 84, 32),
                green_online: Color32::from_rgb(46, 194, 126),
                blue_peer: Color32::from_rgb(98, 160, 234),
                amber_warn: Color32::from_rgb(245, 194, 17),
                red_danger: Color32::from_rgb(198, 46, 36),
                shadow_soft: Color32::from_black_alpha(52),
            },
            ThemeMode::Light => Self {
                is_dark: false,
                bg_window: Color32::from_rgb(245, 245, 244),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_subtle: Color32::from_rgb(239, 239, 238),
                bg_input: Color32::from_rgb(248, 248, 247),
                border: Color32::from_rgb(227, 226, 223),
                fg_primary: Color32::from_rgb(36, 36, 36),
                fg_muted: Color32::from_rgb(118, 117, 115),
                accent_yaru: Color32::from_rgb(233, 84, 32),
                green_online: Color32::from_rgb(31, 157, 85),
                blue_peer: Color32::from_rgb(43, 125, 233),
                amber_warn: Color32::from_rgb(217, 130, 11),
                red_danger: Color32::from_rgb(179, 38, 30),
                shadow_soft: Color32::from_black_alpha(16),
            },
        }
    }
}

/// Installs pre-validated Linux system fonts (`Ubuntu Sans` / `DejaVu Sans`) ahead of `egui` defaults.
pub fn install_ui_fonts(ctx: &Context, fonts: SystemUiFonts) {
    let mut defs = FontDefinitions::default();
    if let Some(bytes) = fonts.proportional {
        defs.font_data.insert(
            "system-ui".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        if let Some(family) = defs.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "system-ui".to_owned());
        }
    }
    if let Some(bytes) = fonts.monospace {
        defs.font_data.insert(
            "system-mono".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        if let Some(family) = defs.families.get_mut(&FontFamily::Monospace) {
            family.insert(0, "system-mono".to_owned());
        }
    }
    egui_phosphor::add_to_fonts(&mut defs, egui_phosphor::Variant::Regular);
    ctx.set_fonts(defs);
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
    visuals.extreme_bg_color = pal.bg_input;
    visuals.faint_bg_color = pal.bg_subtle;
    visuals.override_text_color = None;
    visuals.selection.bg_fill = pal.accent_yaru.gamma_multiply(0.24);
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.menu_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);

    let rounding = CornerRadius::same(10);
    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.noninteractive.corner_radius = rounding;
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = pal.bg_subtle;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.inactive.corner_radius = rounding;
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = pal.bg_card;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_card;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.hovered.corner_radius = rounding;
    visuals.widgets.hovered.expansion = 0.0;

    let active_tint = if pal.is_dark {
        Color32::from_rgb(76, 54, 46)
    } else {
        Color32::from_rgb(252, 236, 229)
    };
    // `Visuals::strong_text_color()` reads `widgets.active.fg_stroke`, so keep it `pal.fg_primary`!
    visuals.widgets.active.bg_fill = active_tint;
    visuals.widgets.active.weak_bg_fill = active_tint;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.accent_yaru);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.fg_primary);
    visuals.widgets.active.corner_radius = rounding;
    visuals.widgets.active.expansion = 0.0;
    visuals.widgets.open = visuals.widgets.active;

    let mut style = Style {
        visuals,
        ..Style::default()
    };
    style.interaction.selectable_labels = false;
    style.spacing.item_spacing = egui::vec2(8.0, 9.0);
    style.spacing.button_padding = egui::vec2(12.0, 8.0);
    style.spacing.window_margin = Margin::same(0);
    // Constrain tooltips so long descriptions wrap onto multiple lines and stay inside the window bounds.
    style.spacing.tooltip_width = 240.0;
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(15.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.5));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(19.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(13.0));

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
