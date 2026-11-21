//! MODULE_CONTRACT: Prototype-faithful Ubuntu GNOME (Libadwaita + Yaru) custom `egui` widgets and anti-aliased `Painter` vector icons (`widgets.rs`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; avoids broken Unicode glyph dependencies (`▾`, `🔒`, `↙`, `↗`, `⌫`, `×`) by painting crisp vector primitives directly; enforces uniform rounded card/pill/input geometry across Light and Dark modes.
//! SAFETY_AND_RT: Pure immediate-mode UI painting; zero disk/network I/O or blocking operations.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Painter, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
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

/// Standard Libadwaita rounded white/dark card container (`16px` corner radius).
pub fn card_frame(pal: &GnomeYaruPalette) -> Frame {
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(14))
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
        let resp = ui.interact(col_rect, ui.id().with((id_salt, idx)), Sense::click());
        let is_selected = *current == *val;

        if is_selected {
            ui.painter().rect(
                col_rect,
                CornerRadius::same(pill_radius),
                pal.bg_card,
                Stroke::new(1.0_f32, pal.border),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(
                col_rect,
                CornerRadius::same(pill_radius),
                pal.bg_card.gamma_multiply(0.45),
            );
        }

        let text_col = if is_selected || resp.hovered() {
            pal.fg_primary
        } else {
            pal.fg_muted
        };
        ui.painter().text(
            col_rect.center(),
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
    let border_col = if has_focus {
        pal.accent_yaru
    } else {
        pal.border
    };

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(width.max(48.0), 42.0), Sense::hover());
    ui.painter().rect(
        outer_rect,
        CornerRadius::same(11),
        pal.bg_input,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    let bg_click = ui.interact(outer_rect, edit_id.with("bg"), Sense::click());
    if bg_click.clicked() {
        ui.memory_mut(|m| m.request_focus(edit_id));
    }

    let lock_pad = if trailing_lock { 28.0 } else { 0.0 };
    let text_rect = Rect::from_min_max(
        Pos2::new(outer_rect.left() + 12.0, outer_rect.top() + 6.0),
        Pos2::new(
            outer_rect.right() - 12.0 - lock_pad,
            outer_rect.bottom() - 6.0,
        ),
    );

    let text_resp = ui
        .scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
            ui.centered_and_justified(|ui| {
                let font_style = if monospace {
                    egui::TextStyle::Monospace
                } else {
                    egui::TextStyle::Body
                };
                ui.add(
                    TextEdit::singleline(value)
                        .id(edit_id)
                        .frame(false)
                        .password(password)
                        .font(font_style)
                        .text_color(pal.fg_primary)
                        .hint_text(RichText::new(hint).color(pal.fg_muted))
                        .desired_width(text_rect.width()),
                )
            })
            .inner
        })
        .inner;

    if trailing_lock {
        let lock_center = Pos2::new(outer_rect.right() - 18.0, outer_rect.center().y);
        paint_lock_badge(ui.painter(), lock_center, 17.0, pal.fg_muted);
    }

    text_resp
}

/// Full-width solid rounded CTA button (`12px` radius) with explicit white text.
pub fn solid_button(ui: &mut Ui, label: &str, fill: Color32, height: f32) -> Response {
    solid_button_sized(ui, label, fill, Vec2::new(ui.available_width(), height))
}

/// Explicit-size solid rounded CTA button sharing the same paint pipeline.
pub fn solid_button_sized(ui: &mut Ui, label: &str, fill: Color32, size: Vec2) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        scale_rgb(fill, 0.85)
    } else if resp.hovered() {
        lift_rgb(fill, 16)
    } else {
        fill
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), bg);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(15.0),
        Color32::WHITE,
    );
    resp
}

/// Full-width outline pill button (`16px` radius) matching `Mute` / `Hold` / `DTMF` / `Xfer`.
pub fn outline_pill_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    active: bool,
    height: f32,
) -> Response {
    outline_pill_sized(
        ui,
        pal,
        label,
        active,
        Vec2::new(ui.available_width(), height),
        14.5,
    )
}

/// Compact outline pill button for inline toolbars (`+ Save`, `Edit`, `Copy`, `Clear`, `Cancel`).
pub fn outline_pill_sized(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    active: bool,
    size: Vec2,
    font_size: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let (bg, border_col, text_col) = if active {
        (
            pal.accent_yaru.gamma_multiply(0.18),
            pal.accent_yaru,
            pal.accent_yaru,
        )
    } else if resp.hovered() {
        (pal.bg_subtle, pal.accent_yaru, pal.fg_primary)
    } else {
        (pal.bg_card, pal.border, pal.fg_primary)
    };
    let radius = ((size.y * 0.48).round() as u8).clamp(8, 18);
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(radius),
        bg,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(font_size),
        text_col,
    );
    resp
}

/// Circular HeaderBar icon button (`#`, `×`, etc.) with crisp painted vector glyph.
pub fn circle_icon_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    size: f32,
    active: bool,
    draw_icon: impl FnOnce(&Painter, Pos2, Color32),
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let (bg, stroke_col, icon_col) = if active {
        (pal.accent_yaru, pal.accent_yaru, Color32::WHITE)
    } else if resp.hovered() {
        (pal.bg_card, pal.accent_yaru, pal.fg_primary)
    } else {
        (pal.bg_subtle, pal.border, pal.fg_muted)
    };
    let painter = ui.painter();
    let radius = size * 0.5;
    painter.circle(
        rect.center(),
        radius - 0.5,
        bg,
        Stroke::new(1.0_f32, stroke_col),
    );
    draw_icon(painter, rect.center(), icon_col);
    resp
}

/// Divided Libadwaita bottom navigation bar (`50px` tall) with subtle top accent line.
pub fn bottom_nav_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    items: &[(T, &str)],
    current: T,
) -> Option<T> {
    if items.is_empty() {
        return None;
    }

    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 50.0), Sense::hover());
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
            ui.painter().line_segment(
                [
                    Pos2::new(col_rect.left(), col_rect.top() + 1.0),
                    Pos2::new(col_rect.left(), col_rect.bottom() - 1.0),
                ],
                Stroke::new(1.0_f32, pal.border),
            );
        }

        let resp = ui.interact(col_rect, ui.id().with(("bottom_nav", idx)), Sense::click());
        let is_selected = *tab_val == current;

        if is_selected {
            ui.painter().line_segment(
                [
                    Pos2::new(col_rect.left() + 14.0, col_rect.top() + 1.5),
                    Pos2::new(col_rect.right() - 14.0, col_rect.top() + 1.5),
                ],
                Stroke::new(2.0_f32, pal.accent_yaru),
            );
        }

        let label_col = if is_selected {
            pal.accent_yaru
        } else if resp.hovered() {
            pal.fg_primary
        } else {
            pal.fg_muted
        };
        ui.painter().text(
            col_rect.center(),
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
