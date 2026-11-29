//! MODULE_CONTRACT: Segmented tab switchers (`segmented_tabs`, `segmented_tabs_compact`, `scrollable_segmented_tabs`), inline pill selectors (`inline_pill_selector`), and bottom navigation bar (`bottom_nav_bar`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses pixel-snapped borders, smooth hover/press animations, and non-focus-stealing hitboxes so `Tab` traversal stays predictable.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking operations.

use egui::emath::GuiRounding as _;
use egui::epaint::RectShape;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};

use crate::components::buttons::{lerp_color, tint_surface};
use crate::components::inputs::{COMPACT_INPUT_HEIGHT, FORM_LABEL_WIDTH};
use crate::theme::{GnomeYaruPalette, TOKENS};

/// Standard full-width segmented tab bar height (`36 px`) matching GNOME Libadwaita switchers.
pub const SEGMENTED_TABS_HEIGHT: f32 = 36.0;
/// Compact toolbar segmented filter height (`34 px`) matching inline action buttons (`[Clear]`, `[Copy]`).
pub const COMPACT_SEGMENTED_HEIGHT: f32 = 34.0;

/// Libadwaita-style segmented tab track (`36 px` tall) with an elevated active card pill.
pub fn segmented_tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    let total_w = ui.available_width();
    let (track_rect, _) =
        ui.allocate_exact_size(Vec2::new(total_w, SEGMENTED_TABS_HEIGHT), Sense::hover());
    let col_w = (total_w - 6.0) / (items.len() as f32).max(1.0);
    let font_size = if items.len() >= 5 && col_w < 78.0 {
        TOKENS.font_sub
    } else {
        TOKENS.font_label
    };
    paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        font_size,
        items,
        current,
    )
}

/// Compact inline segmented filter track (`34 px` tall) for toolbars alongside `34 px` action buttons.
pub fn segmented_tabs_compact<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    width: f32,
    items: &[(T, &str)],
    current: &mut T,
) -> bool {
    let (track_rect, _) = ui.allocate_exact_size(
        Vec2::new(width.max(100.0), COMPACT_SEGMENTED_HEIGHT),
        Sense::hover(),
    );
    paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        TOKENS.font_sub,
        items,
        current,
    )
}

/// Horizontally scrollable Libadwaita segmented tab bar (`36 px` tall) with `‹` / `›` arrow buttons,
/// vertical mouse-wheel horizontal panning, pointer drag panning, and automatic scroll-into-view.
pub fn scrollable_segmented_tabs<T: Clone + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    items: &[(T, String)],
    current: &mut T,
    dimmed: bool,
) -> bool {
    if items.is_empty() {
        return false;
    }

    let mut changed = false;
    let total_w = ui.available_width();
    let (raw_rect, _) =
        ui.allocate_exact_size(Vec2::new(total_w, SEGMENTED_TABS_HEIGHT), Sense::hover());
    let ppp = ui.painter().pixels_per_point();
    let track_rect = raw_rect.round_to_pixels(ppp);
    let inner = track_rect.shrink(3.0);
    let alpha = if dimmed { 0.68 } else { 1.0 };

    ui.scope(|ui| {
        ui.multiply_opacity(alpha);
        ui.painter().rect(
            track_rect,
            CornerRadius::same(TOKENS.radius_md),
            pal.bg_subtle,
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Inside,
        );

        let gap = 3.0_f32;
        let mut laid_out: Vec<(&T, String, f32, f32)> = Vec::with_capacity(items.len());
        let mut cursor_x = 0.0_f32;
        for (idx, (val, label)) in items.iter().enumerate() {
            if idx > 0 {
                cursor_x += gap;
            }
            let text_w = ui.fonts(|f| {
                f.layout_no_wrap(
                    label.clone(),
                    FontId::proportional(TOKENS.font_label),
                    pal.fg_primary,
                )
                .size()
                .x
            });
            let pill_w = (text_w + 22.0).max(48.0);
            laid_out.push((val, label.clone(), cursor_x, pill_w));
            cursor_x += pill_w;
        }
        let total_content_w = cursor_x;
        let max_scroll = (total_content_w - inner.width()).max(0.0);

        let state_id = ui.make_persistent_id(("scroll_seg_state", id_salt));
        let (mut scroll_x, mut target_x, mut last_sel_idx) = ui
            .ctx()
            .data_mut(|d| d.get_temp::<(f32, f32, Option<usize>)>(state_id))
            .unwrap_or((0.0, 0.0, None));

        let sel_idx = laid_out.iter().position(|(v, _, _, _)| *v == current);
        if sel_idx != last_sel_idx {
            last_sel_idx = sel_idx;
            if let Some(si) = sel_idx {
                if max_scroll > 0.5 {
                    let (_, _, p_x0, p_w) = laid_out[si];
                    let safe_margin = 26.0_f32.min(inner.width() * 0.25);
                    if p_x0 < target_x + safe_margin {
                        target_x = (p_x0 - safe_margin).max(0.0);
                    } else if p_x0 + p_w > target_x + inner.width() - safe_margin {
                        target_x = (p_x0 + p_w + safe_margin - inner.width()).min(max_scroll);
                    }
                }
            }
        }

        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        if hover_pos.is_some_and(|p| track_rect.contains(p)) && max_scroll > 0.5 {
            let delta = ui.input(|i| {
                if !i.modifiers.ctrl && !i.modifiers.command {
                    if i.smooth_scroll_delta.x.abs() >= 0.5 {
                        i.smooth_scroll_delta.x
                    } else {
                        i.smooth_scroll_delta.y
                    }
                } else {
                    0.0
                }
            });
            if delta.abs() > 0.1 {
                target_x = (target_x - delta).clamp(0.0, max_scroll);
            }
        }
        target_x = target_x.clamp(0.0, max_scroll);

        let arrow_w = 24.0_f32;
        let show_left = max_scroll > 0.5 && scroll_x > 1.5;
        let show_right = max_scroll > 0.5 && scroll_x < max_scroll - 1.5;

        let clip_left = inner.left() + if show_left { arrow_w } else { 0.0 };
        let clip_right = inner.right() - if show_right { arrow_w } else { 0.0 };
        let pills_clip = Rect::from_min_max(
            Pos2::new(clip_left, inner.top()),
            Pos2::new(clip_right.max(clip_left + 8.0), inner.bottom()),
        );

        let mut next_selected: Option<T> = None;
        for (idx, (val, label, p_x0, p_w)) in laid_out.into_iter().enumerate() {
            let pill_rect = Rect::from_min_size(
                Pos2::new(inner.left() + p_x0 - scroll_x, inner.top()),
                Vec2::new(p_w, inner.height()),
            )
            .round_to_pixels(ppp);
            if pill_rect.right() < pills_clip.left() || pill_rect.left() > pills_clip.right() {
                continue;
            }
            let hit_rect = pill_rect.intersect(pills_clip);
            let seg_id = ui.id().with((id_salt, "seg", idx));
            let is_sel = !dimmed && *current == *val;

            let mut clicked = false;
            let mut hover_t = 0.0_f32;
            let mut press_t = 0.0_f32;
            if hit_rect.width() >= 4.0 {
                let resp = ui
                    .interact(hit_rect, seg_id, Sense::click_and_drag())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.dragged() && max_scroll > 0.5 {
                    let dx = resp.drag_delta().x;
                    if dx.abs() > 0.1 {
                        target_x = (target_x - dx).clamp(0.0, max_scroll);
                    }
                }
                hover_t = ui
                    .ctx()
                    .animate_bool_responsive(seg_id.with("h"), resp.hovered());
                press_t = ui
                    .ctx()
                    .animate_bool_responsive(seg_id.with("p"), resp.is_pointer_button_down_on());
                clicked = resp.clicked();
            }

            let clipped_painter = ui.painter().with_clip_rect(pills_clip);
            if is_sel {
                clipped_painter.rect(
                    pill_rect,
                    CornerRadius::same(TOKENS.radius_sm),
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
                clipped_painter.rect_filled(pill_rect, CornerRadius::same(TOKENS.radius_sm), fill);
            }

            let text_col = if is_sel {
                pal.fg_primary
            } else {
                lerp_color(pal.fg_muted, pal.fg_primary, hover_t.max(press_t))
            };
            clipped_painter.text(
                pill_rect.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(TOKENS.font_label),
                text_col,
            );

            if clicked {
                next_selected = Some(val.clone());
            }
        }

        if let Some(new_val) = next_selected {
            *current = new_val;
            changed = true;
            last_sel_idx = None;
        }

        for (is_left, visible) in [(true, show_left), (false, show_right)] {
            if !visible {
                continue;
            }
            let btn_rect = if is_left {
                Rect::from_min_max(
                    Pos2::new(inner.left(), inner.top()),
                    Pos2::new(inner.left() + arrow_w, inner.bottom()),
                )
            } else {
                Rect::from_min_max(
                    Pos2::new(inner.right() - arrow_w, inner.top()),
                    Pos2::new(inner.right(), inner.bottom()),
                )
            }
            .round_to_pixels(ppp);

            let btn_id = ui
                .id()
                .with((id_salt, if is_left { "prev" } else { "next" }));
            let tip = if is_left {
                "Scroll groups left"
            } else {
                "Scroll groups right"
            };
            let resp = ui
                .interact(btn_rect, btn_id, Sense::CLICK)
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip);
            let h_t = ui
                .ctx()
                .animate_bool_responsive(btn_id.with("h"), resp.hovered());
            let fill = tint_surface(pal.bg_subtle, pal.bg_card, 0.85 * h_t);
            let rounding = if is_left {
                CornerRadius {
                    nw: TOKENS.radius_sm,
                    sw: TOKENS.radius_sm,
                    ne: 0,
                    se: 0,
                }
            } else {
                CornerRadius {
                    nw: 0,
                    sw: 0,
                    ne: TOKENS.radius_sm,
                    se: TOKENS.radius_sm,
                }
            };
            ui.painter().rect_filled(btn_rect, rounding, fill);
            let div_x = if is_left {
                btn_rect.right()
            } else {
                btn_rect.left()
            };
            ui.painter().line_segment(
                [
                    Pos2::new(div_x, btn_rect.top() + 4.0),
                    Pos2::new(div_x, btn_rect.bottom() - 4.0),
                ],
                Stroke::new(1.0_f32, pal.border_subtle()),
            );
            let icon = if is_left {
                egui_phosphor::regular::CARET_LEFT
            } else {
                egui_phosphor::regular::CARET_RIGHT
            };
            let icon_col = lerp_color(pal.fg_muted, pal.fg_primary, h_t);
            ui.painter().text(
                btn_rect.center(),
                Align2::CENTER_CENTER,
                icon,
                FontId::proportional(TOKENS.font_label),
                icon_col,
            );
            if resp.clicked() {
                let step = (inner.width() * 0.60).clamp(80.0, 160.0);
                if is_left {
                    target_x = (target_x - step).max(0.0);
                } else {
                    target_x = (target_x + step).min(max_scroll);
                }
            }
        }

        if (scroll_x - target_x).abs() > 0.4 {
            scroll_x += (target_x - scroll_x) * 0.35;
            ui.ctx().request_repaint();
        } else {
            scroll_x = target_x;
        }
        ui.ctx()
            .data_mut(|d| d.insert_temp(state_id, (scroll_x, target_x, last_sel_idx)));
    });

    changed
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
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let (_, row_rect) = ui.allocate_space(Vec2::new(total_w, row_h));
    let label_w = FORM_LABEL_WIDTH.min((total_w * 0.38).max(68.0));

    let label_rect = Rect::from_min_size(row_rect.min, Vec2::new(label_w, row_h));
    let mut lbl_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    lbl_ui.add(
        egui::Label::new(
            RichText::new(label)
                .size(TOKENS.font_label)
                .color(pal.fg_muted),
        )
        .truncate(),
    );

    let ctrl_left = row_rect.left() + label_w + 8.0;
    let track_rect = Rect::from_min_max(Pos2::new(ctrl_left, row_rect.top()), row_rect.max);
    changed |= paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        TOKENS.font_label,
        items,
        current,
    );
    changed
}

#[allow(clippy::too_many_arguments)]
pub fn paint_segmented_track<T: Copy + PartialEq>(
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
            .interact(col_rect, seg_id, Sense::CLICK)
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

/// Divided Libadwaita bottom navigation bar (`TOKENS.bottom_nav_height` tall) with opaque hover pill, press sink, and clean top bar.
pub fn bottom_nav_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    items: &[(T, &str)],
    current: T,
    outer_bottom_radius: u8,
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
            sw: outer_bottom_radius,
            se: outer_bottom_radius,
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
                Stroke::new(1.0_f32, pal.border_subtle()),
            );
        }

        // Inset click hit-zone away from the outer window bottom edge (`7 px`) and rounded corners (`12 px`)
        // so frameless window edge/corner resize grips always receive clean hover cursors and drags.
        let left_inset = if idx == 0 { 12.0 } else { 0.0 };
        let right_inset = if idx + 1 == items.len() { 12.0 } else { 0.0 };
        let hit_rect = Rect::from_min_max(
            Pos2::new(col_rect.left() + left_inset, col_rect.top()),
            Pos2::new(
                (col_rect.right() - right_inset).max(col_rect.left() + left_inset + 16.0),
                (col_rect.bottom() - 7.0).max(col_rect.top() + 12.0),
            ),
        );
        let nav_id = ui.id().with(("bottom_nav", idx));
        let resp = ui
            .interact(hit_rect, nav_id, Sense::CLICK)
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
                CornerRadius::same(TOKENS.radius_md),
                bg,
            );
        }

        if is_selected {
            let ind = Rect::from_center_size(
                Pos2::new(col_rect.center().x, rect.top() + 2.5),
                Vec2::new(44.0, 3.0),
            );
            ui.painter()
                .rect_filled(ind, CornerRadius::same(TOKENS.radius_xs), pal.accent_yaru);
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
