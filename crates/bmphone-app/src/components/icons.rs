//! MODULE_CONTRACT: Anti-aliased vector `Painter` primitives and tinted Phosphor icon badge component (`icon_badge`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; avoids broken Unicode glyph dependencies (`▾`, `🔒`, `↙`, `↗`, `⌫`, `×`) by painting crisp vector geometry directly.
//! SAFETY_AND_RT: Pure immediate-mode CPU vector drawing; zero allocations on hot paths outside short polygon vectors.

use egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::components::buttons::tint_surface;
use crate::theme::{GnomeYaruPalette, TOKENS};

/// Paints a tinted rounded-square icon badge (`size x size`, e.g. `40..52 px`) with a centered Phosphor glyph.
pub fn icon_badge(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    accent: Color32,
    size: f32,
    tint_strength: f32,
) {
    let (badge_rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let radius = ((size * 0.31).round() as u8).clamp(10, TOKENS.badge_radius.max(16));
    ui.painter().rect_filled(
        badge_rect,
        CornerRadius::same(radius),
        tint_surface(pal.bg_card, accent, tint_strength),
    );
    ui.painter().text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional((size * 0.46).clamp(16.0, 26.0)),
        accent,
    );
}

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
    let _ = TOKENS.window_radius;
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
