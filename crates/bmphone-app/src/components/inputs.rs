//! MODULE_CONTRACT: Input fields (`styled_input`, `styled_input_with`), segmented tab switchers (`segmented_tabs`, `inline_pill_selector`), and bottom navigation bar (`bottom_nav_bar`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; single-line inputs center text vertically via font row-height metrics and use layer-aware `.on_hover_cursor(CursorIcon::Text)`.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking operations.

use egui::emath::GuiRounding as _;
use egui::epaint::RectShape;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, Margin, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::components::buttons::{control_radius, lerp_color, tint_surface};
use crate::components::icons::paint_lock_badge;
use crate::theme::{GnomeYaruPalette, TOKENS};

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
    paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        12,
        9,
        TOKENS.font_body,
        items,
        current,
    )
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
            let (track_rect, _) =
                ui.allocate_exact_size(Vec2::new(group_w, TOKENS.header_btn_size), Sense::hover());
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

/// Clean rounded input field (`TOKENS.input_height` tall) with focus-reactive Yaru border and optional trailing Keyring lock icon.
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
    let h = TOKENS.input_height;

    let (raw_outer_rect, _) = ui.allocate_exact_size(Vec2::new(width.max(48.0), h), Sense::hover());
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

    let box_radius = control_radius(h);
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

/// Divided Libadwaita bottom navigation bar (`TOKENS.bottom_nav_height` tall) with opaque hover pill, press sink, and clean top bar.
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
    let (raw_rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), TOKENS.bottom_nav_height),
        Sense::hover(),
    );
    let rect = raw_rect.round_to_pixels(ppp);
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: TOKENS.window_radius,
            se: TOKENS.window_radius,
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
            FontId::proportional(TOKENS.font_body),
            label_col,
        );

        if resp.clicked() {
            clicked = Some(*tab_val);
        }
    }

    clicked
}
