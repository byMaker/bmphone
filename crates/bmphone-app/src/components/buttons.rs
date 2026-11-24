//! MODULE_CONTRACT: Unified button components (`solid_button`, `outline_pill_button`, `outline_icon_button`, `circle_icon_button`, `status_dropdown_pill`, `dropdown_account_row`) and opaque color blending helpers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; all buttons share `control_radius(height)` (`8..=12 px`), `CursorIcon::PointingHand`, pixel-snapped geometry, feathered `RectShape` shadows, and opaque `tint_surface` fills.
//! SAFETY_AND_RT: Pure immediate-mode rendering; zero blocking operations.

use egui::emath::GuiRounding as _;
use egui::epaint::RectShape;
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Id, Painter, Pos2, Rect, Response,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::components::icons::paint_chevron_down;
use crate::theme::{ControlSize, GnomeYaruPalette, TOKENS};

/// Canonical rounded-rectangle corner radius (`8..=12 px`) shared across solid buttons, outline buttons, icon buttons, and inputs.
pub fn control_radius(height: f32) -> u8 {
    ((height * 0.28).round() as u8).clamp(8, 12)
}

/// Full-width solid rounded CTA button with explicit white text and unified corner radius.
pub fn solid_button(ui: &mut Ui, label: &str, fill: Color32, height: f32) -> Response {
    solid_button_sized(ui, label, fill, Vec2::new(ui.available_width(), height))
}

/// Full-width solid rounded CTA button that renders muted and non-clickable when `enabled == false`.
pub fn solid_button_enabled(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    fill: Color32,
    height: f32,
    enabled: bool,
) -> Response {
    solid_button_sized_enabled(
        ui,
        pal,
        label,
        fill,
        Vec2::new(ui.available_width(), height),
        enabled,
    )
}

/// Explicit-size solid rounded button that renders muted and non-clickable when `enabled == false`.
pub fn solid_button_sized_enabled(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    fill: Color32,
    size: Vec2,
    enabled: bool,
) -> Response {
    if enabled {
        solid_button_sized(ui, label, fill, size)
    } else {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        let ppp = ui.painter().pixels_per_point();
        let draw_rect = rect.round_to_pixels(ppp);
        let radius = control_radius(size.y);
        ui.painter().rect(
            draw_rect,
            CornerRadius::same(radius),
            pal.bg_subtle,
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Inside,
        );
        let font_size = if size.y <= TOKENS.row_btn_height {
            ControlSize::Md.font_size()
        } else {
            ControlSize::Lg.font_size()
        };
        ui.painter().text(
            draw_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(font_size),
            pal.fg_muted,
        );
        resp
    }
}

/// Explicit-size solid rounded CTA button with feathered shadow, hover lift, and clean press sink.
pub fn solid_button_sized(ui: &mut Ui, label: &str, fill: Color32, size: Vec2) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("h"), resp.hovered());
    let press_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("p"), resp.is_pointer_button_down_on());

    let ppp = ui.painter().pixels_per_point();
    let draw_rect = if press_t < 0.01 {
        rect.round_to_pixels(ppp)
    } else {
        rect.shrink(0.5 * press_t)
            .translate(Vec2::new(0.0, 1.0 * press_t))
    };
    let radius = control_radius(size.y);
    let hover_bg = lerp_color(fill, lift_rgb(fill, 14), hover_t);
    let bg = lerp_color(hover_bg, scale_rgb(fill, 0.84), press_t);
    let is_dark = ui.visuals().dark_mode;

    let painter = ui.painter();
    if press_t < 0.85 {
        let sh_alpha = ((if is_dark { 42.0 } else { 22.0 }) * (1.0 - 0.75 * press_t)) as u8;
        painter.add(
            RectShape::filled(
                draw_rect.translate(Vec2::new(0.0, 1.5 * (1.0 - press_t))),
                CornerRadius::same(radius),
                Color32::from_black_alpha(sh_alpha),
            )
            .with_blur_width(4.5),
        );
    }
    painter.rect_filled(draw_rect, CornerRadius::same(radius), bg);

    let font_size = if size.y <= TOKENS.row_btn_height {
        ControlSize::Md.font_size()
    } else {
        ControlSize::Lg.font_size()
    };
    painter.text(
        draw_rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(font_size),
        Color32::WHITE,
    );
    resp
}

/// Full-width outline button matching [`solid_button`] corner radius (`Mute` / `Hold` / `DTMF` / `Xfer`).
pub fn outline_pill_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    active: bool,
    height: f32,
) -> Response {
    let font_size = if height <= TOKENS.row_btn_height {
        ControlSize::Md.font_size()
    } else {
        TOKENS.font_body
    };
    outline_pill_sized(
        ui,
        pal,
        label,
        active,
        Vec2::new(ui.available_width(), height),
        font_size,
    )
}

/// Size-token variant of [`outline_pill_sized`] using [`ControlSize`].
pub fn outline_button_sized(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    active: bool,
    width: f32,
    size_tier: ControlSize,
) -> Response {
    outline_pill_sized(
        ui,
        pal,
        label,
        active,
        Vec2::new(width, size_tier.height()),
        size_tier.font_size(),
    )
}

/// Compact outline button with unified corner radius, pixel-snapped border, opaque warm tint, and press sink.
pub fn outline_pill_sized(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    active: bool,
    size: Vec2,
    font_size: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("h"), resp.hovered());
    let press_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("p"), resp.is_pointer_button_down_on());

    let ppp = ui.painter().pixels_per_point();
    let draw_rect = if press_t < 0.01 {
        rect.round_to_pixels(ppp)
    } else {
        rect.shrink(0.5 * press_t)
            .translate(Vec2::new(0.0, 1.0 * press_t))
    };

    let (bg, border_col, text_col, stroke_w) =
        compute_outline_colors(pal, active, false, hover_t, press_t);

    let radius = control_radius(size.y);
    let painter = ui.painter();

    if hover_t > 0.02 && press_t < 0.7 {
        let sh_alpha = ((if pal.is_dark { 30.0 } else { 14.0 }) * hover_t * (1.0 - press_t)) as u8;
        painter.add(
            RectShape::filled(
                draw_rect.translate(Vec2::new(0.0, 1.0)),
                CornerRadius::same(radius),
                Color32::from_black_alpha(sh_alpha),
            )
            .with_blur_width(3.5),
        );
    }
    painter.rect(
        draw_rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(stroke_w, border_col),
        StrokeKind::Inside,
    );
    painter.text(
        draw_rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(font_size),
        text_col,
    );
    resp
}

/// Unified rounded-square outline icon button (`control_radius(size)`) with optional danger hover tint (`pal.red_danger`).
pub fn outline_icon_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    size: f32,
    active: bool,
    danger_hover: bool,
) -> Response {
    outline_icon_button_enabled(ui, pal, icon, size, active, danger_hover, true)
}

/// Variant of [`outline_icon_button`] that renders non-clickable and dimmed when `enabled == false`.
pub fn outline_icon_button_enabled(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    size: f32,
    active: bool,
    danger_hover: bool,
    enabled: bool,
) -> Response {
    let ppp = ui.painter().pixels_per_point();
    if !enabled {
        let (raw_rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        let draw_rect = raw_rect.round_to_pixels(ppp);
        let radius = control_radius(size);
        let painter = ui.painter();
        painter.rect(
            draw_rect,
            CornerRadius::same(radius),
            pal.bg_subtle.gamma_multiply(0.65),
            Stroke::new(1.0_f32, pal.border.gamma_multiply(0.55)),
            StrokeKind::Inside,
        );
        let font_size = (size * 0.48).clamp(13.0, 18.0);
        painter.text(
            draw_rect.center(),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(font_size),
            pal.fg_muted.gamma_multiply(0.45),
        );
        return resp;
    }

    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("h"), resp.hovered());
    let press_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("p"), resp.is_pointer_button_down_on());

    let rect = raw_rect.round_to_pixels(ppp);
    let draw_rect = if press_t < 0.01 {
        rect
    } else {
        rect.shrink(0.5 * press_t)
            .translate(Vec2::new(0.0, 0.9 * press_t))
    };

    let (bg, border_col, icon_col, stroke_w) =
        compute_outline_colors(pal, active, danger_hover, hover_t, press_t);

    let radius = control_radius(size);
    let painter = ui.painter();
    if hover_t > 0.02 && press_t < 0.7 {
        let sh_alpha = ((if pal.is_dark { 28.0 } else { 12.0 }) * hover_t * (1.0 - press_t)) as u8;
        painter.add(
            RectShape::filled(
                draw_rect.translate(Vec2::new(0.0, 1.0)),
                CornerRadius::same(radius),
                Color32::from_black_alpha(sh_alpha),
            )
            .with_blur_width(3.0),
        );
    }
    painter.rect(
        draw_rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(stroke_w, border_col),
        StrokeKind::Inside,
    );
    let font_size = (size * 0.48).clamp(13.0, 18.0);
    painter.text(
        draw_rect.center(),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(font_size),
        icon_col,
    );
    resp
}

/// Unified rounded-square HeaderBar/utility vector icon button (`#`, `—`, `×`, Backspace) matching [`control_radius`].
pub fn circle_icon_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    size: f32,
    active: bool,
    draw_icon: impl FnOnce(&Painter, Pos2, Color32),
) -> Response {
    let ppp = ui.painter().pixels_per_point();
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("h"), resp.hovered());
    let press_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("p"), resp.is_pointer_button_down_on());

    let rect = raw_rect.round_to_pixels(ppp);
    let draw_rect = if press_t < 0.01 {
        rect
    } else {
        rect.shrink(0.5 * press_t)
            .translate(Vec2::new(0.0, 0.9 * press_t))
    };
    let radius = control_radius(size);

    let (bg, stroke_col, icon_col) = if active {
        (
            lerp_color(pal.accent_yaru, scale_rgb(pal.accent_yaru, 0.84), press_t),
            pal.accent_yaru,
            Color32::WHITE,
        )
    } else {
        let hover_bg = lerp_color(pal.bg_subtle, pal.bg_card, hover_t);
        let bg = tint_surface(
            hover_bg,
            pal.accent_yaru,
            (if pal.is_dark { 0.24 } else { 0.15 }) * press_t,
        );
        let hover_stroke = tint_surface(pal.border, pal.accent_yaru, 0.65 * hover_t);
        let stroke = tint_surface(hover_stroke, pal.accent_yaru, press_t);
        let icon = tint_surface(
            lerp_color(pal.fg_muted, pal.fg_primary, hover_t),
            pal.accent_yaru,
            0.80 * press_t,
        );
        (bg, stroke, icon)
    };
    let painter = ui.painter();
    if hover_t > 0.02 && press_t < 0.7 && !active {
        let sh_alpha = ((if pal.is_dark { 24.0 } else { 11.0 }) * hover_t * (1.0 - press_t)) as u8;
        painter.add(
            RectShape::filled(
                draw_rect.translate(Vec2::new(0.0, 1.0)),
                CornerRadius::same(radius),
                Color32::from_black_alpha(sh_alpha),
            )
            .with_blur_width(2.5),
        );
    }
    painter.rect(
        draw_rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(1.0_f32, stroke_col),
        StrokeKind::Inside,
    );
    draw_icon(painter, draw_rect.center(), icon_col);
    resp
}

/// Lays out `text` on a single line, shortening with `"..."` if it exceeds `max_width` pixels.
pub(crate) fn fit_galley_with_dots(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = ui.fonts(|f| f.layout_no_wrap(text.to_string(), font.clone(), color));
    if full.size().x <= max_width || max_width <= 8.0 {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return full;
    }
    let mut lo = 0usize;
    let mut hi = chars.len();
    let mut best = ui.fonts(|f| f.layout_no_wrap("...".to_string(), font.clone(), color));
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push_str("...");
        let g = ui.fonts(|f| f.layout_no_wrap(candidate, font.clone(), color));
        if g.size().x <= max_width {
            best = g;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
}

/// HeaderBar account status selector button with leading status dot, `"..."`-truncated label, and trailing chevron.
#[allow(clippy::too_many_arguments)]
pub fn status_dropdown_pill(
    ui: &mut Ui,
    ctx: &Context,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    dot_color: Color32,
    text: String,
    is_open: bool,
    max_width: f32,
) -> (Rect, Response) {
    let pill_id = Id::new(id_salt);
    let h = TOKENS.header_btn_size;
    let capped_max_w = max_width.max(76.0);
    let max_text_w = (capped_max_w - 42.0).max(28.0);
    let text_font = FontId::proportional(ControlSize::Md.font_size());
    let galley = fit_galley_with_dots(ui, &text, text_font, pal.fg_primary, max_text_w);
    let pill_w = (galley.size().x + 42.0).clamp(76.0, capped_max_w);
    let ppp = ui.painter().pixels_per_point();
    let (raw_rect, pill_resp) = ui.allocate_exact_size(Vec2::new(pill_w, h), Sense::click());
    let pill_resp = pill_resp.on_hover_cursor(CursorIcon::PointingHand);

    let pill_hover_t = ctx.animate_bool_responsive(pill_id.with("h"), pill_resp.hovered());
    let pill_press_t =
        ctx.animate_bool_responsive(pill_id.with("p"), pill_resp.is_pointer_button_down_on());
    let press_tint = tint_surface(
        pal.bg_card,
        pal.accent_yaru,
        if pal.is_dark { 0.20 } else { 0.11 },
    );
    let pill_fill = if is_open {
        lerp_color(pal.bg_card, press_tint, pill_press_t)
    } else {
        lerp_color(
            lerp_color(pal.bg_subtle, pal.bg_card, pill_hover_t),
            press_tint,
            pill_press_t,
        )
    };
    let pill_border = if is_open {
        pal.accent_yaru
    } else {
        tint_surface(
            pal.border,
            pal.accent_yaru,
            pill_hover_t.max(pill_press_t) * 0.85,
        )
    };
    let pill_radius = control_radius(h);
    let draw_rect = if pill_press_t < 0.01 {
        raw_rect.round_to_pixels(ppp)
    } else {
        raw_rect
            .shrink(0.5 * pill_press_t)
            .translate(Vec2::new(0.0, 0.9 * pill_press_t))
    };
    let painter = ui.painter();
    if (pill_hover_t > 0.02 || is_open) && pill_press_t < 0.7 {
        let sh_alpha = ((if pal.is_dark { 26.0 } else { 12.0 })
            * pill_hover_t.max(if is_open { 0.65 } else { 0.0 })
            * (1.0 - pill_press_t)) as u8;
        painter.add(
            RectShape::filled(
                draw_rect.translate(Vec2::new(0.0, 1.0)),
                CornerRadius::same(pill_radius),
                Color32::from_black_alpha(sh_alpha),
            )
            .with_blur_width(2.5),
        );
    }
    painter.rect(
        draw_rect,
        CornerRadius::same(pill_radius),
        pill_fill,
        Stroke::new(1.0_f32, pill_border),
        StrokeKind::Inside,
    );
    let cy = draw_rect.center().y;
    painter.circle_filled(Pos2::new(draw_rect.left() + 11.5, cy), 4.5, dot_color);
    let text_left = draw_rect.left() + 21.5;
    let text_right = (draw_rect.right() - 20.5).max(text_left + 16.0);
    let text_clip = Rect::from_min_max(
        Pos2::new(text_left, draw_rect.top()),
        Pos2::new(text_right, draw_rect.bottom()),
    );
    let text_pos = Pos2::new(text_left, cy - galley.size().y * 0.5);
    painter
        .with_clip_rect(text_clip)
        .galley(text_pos, galley, pal.fg_primary);
    paint_chevron_down(
        painter,
        Pos2::new(draw_rect.right() - 12.0, cy),
        10.5,
        pal.fg_muted,
    );

    (raw_rect, pill_resp)
}

/// Account label cell inside a HeaderBar dropdown row (`width` leaves room for right-aligned per-account action buttons),
/// rendering an inline `Active` pill badge right after `title` instead of tinting the whole row orange.
#[allow(clippy::too_many_arguments)]
pub fn dropdown_account_row(
    ui: &mut Ui,
    ctx: &Context,
    pal: &GnomeYaruPalette,
    width: f32,
    status_color: Color32,
    title: &str,
    detail: &str,
    is_active: bool,
    clickable: bool,
) -> Response {
    let row_w = width.max(80.0);
    let (raw_row_rect, mut row_resp) = ui.allocate_exact_size(
        Vec2::new(row_w, 30.0),
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if clickable {
        row_resp = row_resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    let ppp = ui.painter().pixels_per_point();
    let row_rect = raw_row_rect.round_to_pixels(ppp);
    if clickable {
        let hover_t = ctx.animate_bool_responsive(row_resp.id.with("h"), row_resp.hovered());
        let press_t = ctx
            .animate_bool_responsive(row_resp.id.with("p"), row_resp.is_pointer_button_down_on());
        if hover_t > 0.01 || press_t > 0.01 {
            let hover_fill = tint_surface(pal.bg_card, pal.bg_subtle, 0.85 * hover_t);
            let row_fill = tint_surface(
                hover_fill,
                pal.accent_yaru,
                (if pal.is_dark { 0.22 } else { 0.12 }) * press_t,
            );
            ui.painter()
                .rect_filled(row_rect, CornerRadius::same(control_radius(30.0)), row_fill);
        }
    }

    let cy = row_rect.center().y;
    ui.painter()
        .circle_filled(Pos2::new(row_rect.left() + 8.0, cy), 3.8, status_color);

    let clip = Rect::from_min_max(
        Pos2::new(row_rect.left() + 18.0, row_rect.top()),
        Pos2::new(
            (row_rect.right() - 6.0).max(row_rect.left() + 36.0),
            row_rect.bottom(),
        ),
    );
    let painter = ui.painter().with_clip_rect(clip);

    let badge_info = if is_active {
        let g = ui.fonts(|f| {
            f.layout_no_wrap(
                "Active".to_string(),
                FontId::proportional(10.5),
                pal.green_online,
            )
        });
        let bw = g.size().x + 10.0;
        Some((g, bw))
    } else {
        None
    };

    let badge_reserve = badge_info.as_ref().map_or(0.0, |(_, bw)| *bw + 6.0);
    let text_right_limit = (clip.right() - badge_reserve).max(clip.left() + 24.0);
    let avail_total_text_w = (text_right_limit - clip.left()).max(24.0);
    let max_title_w = if detail.is_empty() {
        avail_total_text_w
    } else {
        (avail_total_text_w * 0.58)
            .max(56.0)
            .min(avail_total_text_w)
    };
    let title_galley = fit_galley_with_dots(
        ui,
        title,
        FontId::proportional(13.0),
        pal.fg_primary,
        max_title_w,
    );
    let text_clip = Rect::from_min_max(clip.min, Pos2::new(text_right_limit, clip.bottom()));
    let text_painter = ui.painter().with_clip_rect(text_clip);

    let mut cursor_x = clip.left();
    text_painter.galley(
        Pos2::new(cursor_x, cy - title_galley.size().y * 0.5),
        title_galley.clone(),
        pal.fg_primary,
    );
    cursor_x += title_galley.size().x + 5.0;

    if !detail.is_empty() && cursor_x < text_right_limit - 12.0 {
        let detail_avail_w = (text_right_limit - cursor_x).max(12.0);
        let detail_galley = fit_galley_with_dots(
            ui,
            detail,
            FontId::proportional(12.0),
            pal.fg_muted,
            detail_avail_w,
        );
        let dw = detail_galley.size().x;
        text_painter.galley(
            Pos2::new(cursor_x, cy - detail_galley.size().y * 0.5),
            detail_galley,
            pal.fg_muted,
        );
        cursor_x = (cursor_x + dw + 6.0).min(text_right_limit + 6.0);
    }

    if let Some((badge_galley, bw)) = badge_info {
        let bh = 17.0;
        let bx = cursor_x.min(clip.right() - bw);
        let badge_rect = Rect::from_min_size(Pos2::new(bx, cy - bh * 0.5), Vec2::new(bw, bh));
        let badge_bg = tint_surface(
            pal.bg_card,
            pal.green_online,
            if pal.is_dark { 0.22 } else { 0.12 },
        );
        let badge_border = tint_surface(pal.border, pal.green_online, 0.55);
        painter.rect(
            badge_rect,
            CornerRadius::same(6),
            badge_bg,
            Stroke::new(1.0_f32, badge_border),
            StrokeKind::Inside,
        );
        painter.galley(
            Pos2::new(badge_rect.left() + 5.0, cy - badge_galley.size().y * 0.5),
            badge_galley,
            pal.green_online,
        );
    }

    row_resp
}

fn compute_outline_colors(
    pal: &GnomeYaruPalette,
    active: bool,
    danger_hover: bool,
    hover_t: f32,
    press_t: f32,
) -> (Color32, Color32, Color32, f32) {
    let accent = if danger_hover {
        pal.red_danger
    } else {
        pal.accent_yaru
    };
    if active {
        let active_fill = tint_surface(pal.bg_card, accent, if pal.is_dark { 0.22 } else { 0.11 });
        let hover_fill = tint_surface(pal.bg_card, accent, if pal.is_dark { 0.28 } else { 0.16 });
        let press_fill = tint_surface(pal.bg_card, accent, if pal.is_dark { 0.34 } else { 0.22 });
        let bg = lerp_color(
            lerp_color(active_fill, hover_fill, hover_t),
            press_fill,
            press_t,
        );
        (bg, accent, accent, 1.0)
    } else {
        let hover_bg = tint_surface(
            pal.bg_card,
            accent,
            (if pal.is_dark { 0.14 } else { 0.07 }) * hover_t,
        );
        let bg = tint_surface(
            hover_bg,
            accent,
            (if pal.is_dark { 0.24 } else { 0.15 }) * press_t,
        );
        let hover_border = tint_surface(pal.border, accent, 0.75 * hover_t);
        let border_col = tint_surface(hover_border, accent, press_t);
        let base_fg = if danger_hover {
            lerp_color(pal.fg_muted, pal.red_danger, hover_t.max(press_t))
        } else {
            tint_surface(pal.fg_primary, accent, 0.80 * press_t)
        };
        (bg, border_col, base_fg, 1.0)
    }
}

/// Blends `base` toward `accent` by `t` (`0.0..=1.0`) while guaranteeing opaque `alpha == 255`.
pub fn tint_surface(base: Color32, accent: Color32, t: f32) -> Color32 {
    let f = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (base.r() as f32 + (accent.r() as f32 - base.r() as f32) * f).round() as u8,
        (base.g() as f32 + (accent.g() as f32 - base.g() as f32) * f).round() as u8,
        (base.b() as f32 + (accent.b() as f32 - base.b() as f32) * f).round() as u8,
    )
}

/// Linearly blends two `Color32` colors by factor `t` in `0.0..=1.0`.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * f).round() as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * f).round() as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * f).round() as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * f).round() as u8,
    )
}

fn scale_rgb(c: Color32, factor: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        ((c.r() as f32) * factor).round().clamp(0.0, 255.0) as u8,
        ((c.g() as f32) * factor).round().clamp(0.0, 255.0) as u8,
        ((c.b() as f32) * factor).round().clamp(0.0, 255.0) as u8,
        c.a(),
    )
}

fn lift_rgb(c: Color32, delta: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r().saturating_add(delta),
        c.g().saturating_add(delta),
        c.b().saturating_add(delta),
        c.a(),
    )
}
