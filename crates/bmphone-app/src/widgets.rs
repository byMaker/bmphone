//! MODULE_CONTRACT: Prototype-faithful Ubuntu GNOME (Libadwaita + Yaru) custom `egui` widgets and anti-aliased `Painter` vector icons (`widgets.rs`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; avoids broken Unicode glyph dependencies (`▾`, `🔒`, `↙`, `↗`, `⌫`, `×`) by painting crisp vector primitives directly; enforces uniform rounded card/pill/input geometry across Light and Dark modes.
//! SAFETY_AND_RT: Pure immediate-mode UI painting; zero disk/network I/O or blocking operations.

use egui::emath::GuiRounding as _;
use egui::epaint::RectShape;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Painter,
    Pos2, Rect, Response, RichText, Sense, Shadow, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::theme::GnomeYaruPalette;

/// Paints a crisp downward chevron (`▾`) centered at `center`.
pub fn paint_chevron_down(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let half_w = size * 0.38;
    let half_h = size * 0.18;
    let stroke = Stroke::new(1.5_f32, color);
    painter.line_segment(
        [
            Pos2::new(center.x - half_w, center.y - half_h),
            Pos2::new(center.x, center.y + half_h),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y + half_h),
            Pos2::new(center.x + half_w, center.y - half_h),
        ],
        stroke,
    );
}

/// Paints a crisp close cross (`×`) centered at `center`.
pub fn paint_close_x(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let d = size * 0.30;
    let stroke = Stroke::new(1.5_f32, color);
    painter.line_segment(
        [
            Pos2::new(center.x - d, center.y - d),
            Pos2::new(center.x + d, center.y + d),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x - d, center.y + d),
            Pos2::new(center.x + d, center.y - d),
        ],
        stroke,
    );
}

/// Paints a crisp minimize horizontal dash (`—`) centered at `center`.
pub fn paint_minimize_dash(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let half_w = size * 0.32;
    painter.line_segment(
        [
            Pos2::new(center.x - half_w, center.y),
            Pos2::new(center.x + half_w, center.y),
        ],
        Stroke::new(1.6_f32, color),
    );
}

/// Paints a crisp `#` keypad glyph centered at `center`.
pub fn paint_hash_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.34;
    let o = size * 0.14;
    let tilt = size * 0.06;
    let stroke = Stroke::new(1.5_f32, color);
    painter.line_segment(
        [
            Pos2::new(center.x - r, center.y - o),
            Pos2::new(center.x + r, center.y - o),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x - r, center.y + o),
            Pos2::new(center.x + r, center.y + o),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x - o + tilt, center.y - r),
            Pos2::new(center.x - o - tilt, center.y + r),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x + o + tilt, center.y - r),
            Pos2::new(center.x + o - tilt, center.y + r),
        ],
        stroke,
    );
}

/// Paints a crisp backspace outline icon centered at `center`.
pub fn paint_backspace_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let w = size * 0.44;
    let h = size * 0.30;
    let tip = size * 0.22;
    let stroke = Stroke::new(1.4_f32, color);
    let pts = vec![
        Pos2::new(center.x - w, center.y),
        Pos2::new(center.x - tip, center.y - h),
        Pos2::new(center.x + w, center.y - h),
        Pos2::new(center.x + w, center.y + h),
        Pos2::new(center.x - tip, center.y + h),
        Pos2::new(center.x - w, center.y),
    ];
    painter.add(egui::Shape::line(pts, stroke));

    let xd = size * 0.14;
    let xc = Pos2::new(center.x + size * 0.12, center.y);
    painter.line_segment(
        [
            Pos2::new(xc.x - xd, xc.y - xd),
            Pos2::new(xc.x + xd, xc.y + xd),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(xc.x - xd, xc.y + xd),
            Pos2::new(xc.x + xd, xc.y - xd),
        ],
        stroke,
    );
}

/// Paints a minimal security padlock icon centered at `center` (used on Keyring password inputs).
pub fn paint_lock_badge(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let bw = size * 0.34;
    let bh = size * 0.24;
    let body = Rect::from_center_size(
        Pos2::new(center.x, center.y + size * 0.14),
        Vec2::new(bw * 2.0, bh * 2.0),
    );
    painter.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.4_f32, color),
        StrokeKind::Inside,
    );

    let shackle_w = size * 0.19;
    let shackle_top = center.y - size * 0.34;
    let shackle_base = body.top();
    let pts = vec![
        Pos2::new(center.x - shackle_w, shackle_base),
        Pos2::new(center.x - shackle_w, shackle_top + size * 0.12),
        Pos2::new(center.x, shackle_top),
        Pos2::new(center.x + shackle_w, shackle_top + size * 0.12),
        Pos2::new(center.x + shackle_w, shackle_base),
    ];
    painter.add(egui::Shape::line(pts, Stroke::new(1.4_f32, color)));
}

/// Paints an inbound (`↙`) or outbound (`↗`) diagonal call direction arrow.
pub fn paint_call_arrow(painter: &Painter, center: Pos2, size: f32, inbound: bool, color: Color32) {
    let d = size * 0.34;
    let stroke = Stroke::new(1.6_f32, color);
    let tr = Pos2::new(center.x + d, center.y - d);
    let bl = Pos2::new(center.x - d, center.y + d);
    painter.line_segment([tr, bl], stroke);

    let head = size * 0.30;
    if inbound {
        painter.line_segment([bl, Pos2::new(bl.x + head, bl.y)], stroke);
        painter.line_segment([bl, Pos2::new(bl.x, bl.y - head)], stroke);
    } else {
        painter.line_segment([tr, Pos2::new(tr.x - head, tr.y)], stroke);
        painter.line_segment([tr, Pos2::new(tr.x, tr.y + head)], stroke);
    }
}

/// Canonical rounded-rectangle corner radius (`8..=12 px`) shared across solid buttons, outline buttons, icon buttons, and inputs.
pub fn control_radius(height: f32) -> u8 {
    ((height * 0.28).round() as u8).clamp(8, 12)
}

/// Standard Libadwaita rounded white/dark card container (`16px` corner radius).
pub fn card_frame(pal: &GnomeYaruPalette) -> Frame {
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(14))
        .shadow(Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: pal.shadow_soft,
        })
}

/// Libadwaita-style segmented tab track (`42px` tall) with an elevated active card pill.
pub fn segmented_tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    let total_w = ui.available_width();
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 42.0), Sense::hover());
    paint_segmented_track(ui, pal, id_salt, track_rect, 12, 9, 14.5, items, current)
}

/// Compact horizontal setting row with a left muted label and right-aligned pill switcher.
pub fn inline_pill_selector<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(14.0).color(pal.fg_muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let group_w = (items.len() as f32 * 68.0).min(ui.available_width().max(140.0));
            let (track_rect, _) = ui.allocate_exact_size(Vec2::new(group_w, 34.0), Sense::hover());
            changed =
                paint_segmented_track(ui, pal, id_salt, track_rect, 10, 7, 13.5, items, current);
        });
    });
    changed
}

#[allow(clippy::too_many_arguments)]
fn paint_segmented_track<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    track_rect: Rect,
    outer_radius: u8,
    pill_radius: u8,
    font_size: f32,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    if items.is_empty() {
        return false;
    }

    let ppp = ui.painter().pixels_per_point();
    let track_rect = track_rect.round_to_pixels(ppp);
    let painter = ui.painter();
    painter.rect(
        track_rect,
        CornerRadius::same(outer_radius),
        pal.bg_subtle,
        Stroke::new(1.0_f32, pal.border),
        StrokeKind::Inside,
    );

    let inner = track_rect.shrink(3.0);
    let col_w = inner.width() / (items.len() as f32);
    let mut changed = false;

    for (idx, (val, label)) in items.iter().enumerate() {
        let x0 = inner.left() + (idx as f32) * col_w;
        let col_rect =
            Rect::from_min_size(Pos2::new(x0, inner.top()), Vec2::new(col_w, inner.height()));
        let seg_id = ui.id().with((id_salt, idx));
        let resp = ui
            .interact(col_rect, seg_id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let is_selected = *current == *val;
        let hover_t = ui
            .ctx()
            .animate_bool_responsive(seg_id.with("h"), resp.hovered());
        let press_t = ui
            .ctx()
            .animate_bool_responsive(seg_id.with("p"), resp.is_pointer_button_down_on());
        let pill_rect = if press_t < 0.01 {
            col_rect.round_to_pixels(ppp)
        } else {
            col_rect.translate(Vec2::new(0.0, 0.8 * press_t))
        };

        if is_selected {
            let sh_alpha = ((if pal.is_dark { 36.0 } else { 14.0 }) * (1.0 - 0.7 * press_t)) as u8;
            ui.painter().add(
                RectShape::filled(
                    pill_rect.translate(Vec2::new(0.0, 1.0 * (1.0 - press_t))),
                    CornerRadius::same(pill_radius),
                    Color32::from_black_alpha(sh_alpha),
                )
                .with_blur_width(3.0),
            );
            ui.painter().rect(
                pill_rect,
                CornerRadius::same(pill_radius),
                lerp_color(pal.bg_card, pal.bg_subtle, 0.25 * press_t),
                Stroke::new(1.0_f32, pal.border),
                StrokeKind::Inside,
            );
        } else if hover_t > 0.01 || press_t > 0.01 {
            let hover_fill = tint_surface(pal.bg_subtle, pal.bg_card, 0.65 * hover_t);
            let fill = tint_surface(
                hover_fill,
                pal.accent_yaru,
                (if pal.is_dark { 0.20 } else { 0.12 }) * press_t,
            );
            ui.painter()
                .rect_filled(pill_rect, CornerRadius::same(pill_radius), fill);
        }

        let idle_text = if is_selected {
            pal.fg_primary
        } else {
            lerp_color(pal.fg_muted, pal.fg_primary, hover_t.max(press_t))
        };
        let text_col = if !is_selected && press_t > 0.1 {
            tint_surface(idle_text, pal.accent_yaru, 0.75 * press_t)
        } else {
            idle_text
        };
        ui.painter().text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(font_size),
            text_col,
        );

        if resp.clicked() && !is_selected {
            *current = *val;
            changed = true;
        }
    }
    changed
}

/// Clean rounded input field (`42px` tall) with focus-reactive Yaru border and optional trailing Keyring lock icon.
pub fn styled_input(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    hint: &str,
    password: bool,
    trailing_lock: bool,
) -> Response {
    styled_input_with(
        ui,
        pal,
        value,
        hint,
        password,
        false,
        trailing_lock,
        ui.available_width(),
    )
}

/// Configurable width/monospace variant of [`styled_input`].
#[allow(clippy::too_many_arguments)]
pub fn styled_input_with(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    hint: &str,
    password: bool,
    monospace: bool,
    trailing_lock: bool,
    width: f32,
) -> Response {
    let edit_id: Id = ui.make_persistent_id(("bmphone_input", hint));
    let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));
    let ppp = ui.painter().pixels_per_point();

    let (raw_outer_rect, _) =
        ui.allocate_exact_size(Vec2::new(width.max(48.0), 42.0), Sense::hover());
    let outer_rect = raw_outer_rect.round_to_pixels(ppp);
    let bg_click = ui
        .interact(outer_rect, edit_id.with("bg"), Sense::click())
        .on_hover_cursor(CursorIcon::Text);
    if bg_click.clicked() {
        ui.memory_mut(|m| m.request_focus(edit_id));
    }

    let focus_t = ui
        .ctx()
        .animate_bool_responsive(edit_id.with("focus_anim"), has_focus);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(edit_id.with("hover_anim"), bg_click.hovered());

    let box_radius = control_radius(42.0);
    if focus_t > 0.01 {
        let spread = 1.5 * focus_t;
        ui.painter().add(
            RectShape::filled(
                outer_rect.expand(spread),
                CornerRadius::same(box_radius.saturating_add(1)),
                pal.accent_yaru.gamma_multiply(0.24 * focus_t),
            )
            .with_blur_width(3.0 * focus_t),
        );
    }

    let idle_hover_border = lerp_color(
        pal.border,
        tint_surface(pal.border, pal.accent_yaru, 0.55),
        hover_t,
    );
    let border_col = lerp_color(idle_hover_border, pal.accent_yaru, focus_t);
    ui.painter().rect(
        outer_rect,
        CornerRadius::same(box_radius),
        pal.bg_input,
        Stroke::new(1.0 + 0.5 * focus_t, border_col),
        StrokeKind::Inside,
    );

    let font_style = if monospace {
        egui::TextStyle::Monospace
    } else {
        egui::TextStyle::Body
    };
    let font_id = font_style.resolve(ui.style());
    let row_h = ui.fonts(|f| f.row_height(&font_id)).max(14.0);
    let box_h = (row_h + 2.0).min(outer_rect.height() - 6.0);

    let lock_pad = if trailing_lock { 28.0 } else { 0.0 };
    let left_x = outer_rect.left() + 13.0;
    let right_x = (outer_rect.right() - 13.0 - lock_pad).max(left_x + 24.0);
    let cy = outer_rect.center().y;
    let text_rect = Rect::from_min_max(
        Pos2::new(left_x, cy - box_h * 0.5),
        Pos2::new(right_x, cy + box_h * 0.5),
    );

    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let text_resp = child_ui
        .add(
            TextEdit::singleline(value)
                .id(edit_id)
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .password(password)
                .font(font_style)
                .text_color(pal.fg_primary)
                .hint_text(RichText::new(hint).color(pal.fg_muted))
                .desired_width(text_rect.width()),
        )
        .on_hover_cursor(CursorIcon::Text);

    if trailing_lock {
        let lock_center = Pos2::new(outer_rect.right() - 18.0, outer_rect.center().y);
        paint_lock_badge(ui.painter(), lock_center, 17.0, pal.fg_muted);
    }

    text_resp
}

/// Full-width solid rounded CTA button with explicit white text and unified corner radius.
pub fn solid_button(ui: &mut Ui, label: &str, fill: Color32, height: f32) -> Response {
    solid_button_sized(ui, label, fill, Vec2::new(ui.available_width(), height))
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

    let font_size = if size.y <= 32.0 { 13.5 } else { 14.5 };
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
    let font_size = if height <= 32.0 { 13.5 } else { 14.5 };
    outline_pill_sized(
        ui,
        pal,
        label,
        active,
        Vec2::new(ui.available_width(), height),
        font_size,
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

    let (bg, stroke_col, icon_col, stroke_w) = if active {
        (
            lerp_color(pal.accent_yaru, scale_rgb(pal.accent_yaru, 0.84), press_t),
            pal.accent_yaru,
            Color32::WHITE,
            1.0 + 0.35 * press_t,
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
        (bg, stroke, icon, 1.0 + 0.35 * press_t)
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
        Stroke::new(stroke_w, stroke_col),
        StrokeKind::Inside,
    );
    draw_icon(painter, draw_rect.center(), icon_col);
    resp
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
        (bg, accent, accent, 1.25 + 0.25 * press_t)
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
        let hover_border = tint_surface(pal.border, accent, 0.70 * hover_t);
        let border_col = tint_surface(hover_border, accent, press_t);
        let base_fg = if danger_hover {
            lerp_color(pal.fg_muted, pal.red_danger, hover_t.max(press_t))
        } else {
            tint_surface(pal.fg_primary, accent, 0.80 * press_t)
        };
        (bg, border_col, base_fg, 1.0 + 0.35 * press_t)
    }
}

/// Divided Libadwaita bottom navigation bar (`50px` tall) with opaque hover pill, press sink, and clean top bar.
pub fn bottom_nav_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    items: &[(T, &str)],
    current: T,
) -> Option<T> {
    if items.is_empty() {
        return None;
    }

    let ppp = ui.painter().pixels_per_point();
    let (raw_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 50.0), Sense::hover());
    let rect = raw_rect.round_to_pixels(ppp);
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: 16,
            se: 16,
        },
        pal.bg_card,
    );
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.top()),
            Pos2::new(rect.right(), rect.top()),
        ],
        Stroke::new(1.0_f32, pal.border),
    );

    let col_w = rect.width() / (items.len() as f32);
    let mut clicked = None;

    for (idx, (tab_val, label)) in items.iter().enumerate() {
        let x0 = rect.left() + (idx as f32) * col_w;
        let col_rect =
            Rect::from_min_size(Pos2::new(x0, rect.top()), Vec2::new(col_w, rect.height()));
        if idx > 0 {
            let cy = col_rect.center().y;
            ui.painter().line_segment(
                [
                    Pos2::new(col_rect.left(), cy - 10.0),
                    Pos2::new(col_rect.left(), cy + 10.0),
                ],
                Stroke::new(1.0_f32, pal.border.gamma_multiply(0.65)),
            );
        }

        let nav_id = ui.id().with(("bottom_nav", idx));
        let resp = ui
            .interact(col_rect, nav_id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let is_selected = *tab_val == current;
        let hover_t = ui
            .ctx()
            .animate_bool_responsive(nav_id.with("h"), resp.hovered());
        let press_t = ui
            .ctx()
            .animate_bool_responsive(nav_id.with("p"), resp.is_pointer_button_down_on());

        if hover_t > 0.01 || press_t > 0.01 {
            let hover_fill = tint_surface(pal.bg_card, pal.bg_subtle, 0.85 * hover_t);
            let bg = tint_surface(
                hover_fill,
                pal.accent_yaru,
                (if pal.is_dark { 0.18 } else { 0.10 }) * press_t,
            );
            ui.painter().rect_filled(
                col_rect.shrink2(Vec2::new(8.0, 6.0)),
                CornerRadius::same(10),
                bg,
            );
        }

        if is_selected {
            let ind = Rect::from_center_size(
                Pos2::new(col_rect.center().x, rect.top() + 2.5),
                Vec2::new(44.0, 3.0),
            );
            ui.painter()
                .rect_filled(ind, CornerRadius::same(2), pal.accent_yaru);
        }

        let label_col = if is_selected {
            pal.accent_yaru
        } else {
            let hovered_col = lerp_color(pal.fg_muted, pal.fg_primary, hover_t);
            tint_surface(hovered_col, pal.accent_yaru, 0.75 * press_t)
        };
        ui.painter().text(
            col_rect.center() + Vec2::new(0.0, 1.0 * press_t),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(14.5),
            label_col,
        );

        if resp.clicked() {
            clicked = Some(*tab_val);
        }
    }

    clicked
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
