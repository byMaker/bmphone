//! MODULE_CONTRACT: Slot-based container & layout components (`card_frame`, `section_header`, `list_row`, `list_row_with_leading`, `empty_state_card`, `toast_banner`, `confirm_modal`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; `list_row` and `toast_banner` strictly bound left text column widths so long strings truncate or wrap cleanly without expanding parent panel bounds.
//! SAFETY_AND_RT: Pure immediate-mode layout and painting; zero blocking I/O.

use egui::emath::GuiRounding as _;
use egui::{
    Align, Color32, Context, CornerRadius, FontId, Frame, Id, Layout, Margin, Order, Pos2, Rect,
    RichText, Sense, Shadow, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::buttons::{
    circle_icon_button, fit_galley_with_dots, outline_pill_button, solid_button,
};
use crate::components::icons::{icon_badge, paint_close_x};
use crate::theme::{GnomeYaruPalette, TOKENS};

/// Visual tone for floating web-app style mini toasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

/// Standardized elevated popover / dropdown / tooltip container (`TOKENS.popover_radius`, `pal.shadow_popover`).
pub fn popover_frame(pal: &GnomeYaruPalette, inner_margin: i8) -> Frame {
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(TOKENS.popover_radius))
        .inner_margin(Margin::same(inner_margin))
        .shadow(Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: pal.shadow_popover,
        })
}

/// Renders an elevated foreground popover (`Order::Foreground` + [`popover_frame`]) at `pos`
/// and returns `(inner, should_close)` where `should_close` is `true` on `Escape` or outside click.
#[allow(clippy::too_many_arguments)]
pub fn anchored_popover<R>(
    ctx: &Context,
    pal: &GnomeYaruPalette,
    id: Id,
    pos: Pos2,
    width: f32,
    inner_margin: i8,
    anchor_rect: Rect,
    anchor_expand: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let egui::InnerResponse { inner, response } = egui::Area::new(id)
        .order(Order::Foreground)
        .constrain_to(ctx.screen_rect().shrink(10.0))
        .fixed_pos(pos)
        .show(ctx, |ui| {
            ui.set_width(width);
            popover_frame(pal, inner_margin)
                .show(ui, |ui| {
                    let inner_w = (width - f32::from(inner_margin) * 2.0).max(64.0);
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    add_contents(ui)
                })
                .inner
        });

    let esc_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let pointer_pressed = ctx.input(|i| i.pointer.primary_pressed());
    let pointer_pos = ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
    let on_anchor = anchor_rect.expand(anchor_expand).contains(pointer_pos);
    let should_close =
        esc_pressed || (pointer_pressed && !response.rect.contains(pointer_pos) && !on_anchor);
    (inner, should_close)
}

/// Renders a compact, strictly width-bounded `(?)` contextual help popover with a flush
/// top-right close button (`×`) and wrapped summary/bullet points.
/// Returns `true` when dismissed via `×`, `Escape`, or outside click.
pub fn help_popover(
    ctx: &Context,
    pal: &GnomeYaruPalette,
    id: Id,
    anchor_rect: Rect,
    title: &str,
    summary: &str,
    bullets: &[&str],
) -> bool {
    let screen = ctx.screen_rect();
    let pop_w = 268.0_f32.min((screen.width() - 24.0).max(200.0));
    let inner_margin = 12_i8;
    let inner_w = (pop_w - f32::from(inner_margin) * 2.0).max(150.0);
    let est_h = 200.0_f32;
    let x = anchor_rect
        .left()
        .clamp(12.0, (screen.right() - pop_w - 12.0).max(12.0));
    let y = if anchor_rect.bottom() + est_h + 12.0 <= screen.bottom() {
        anchor_rect.bottom() + 6.0
    } else {
        (anchor_rect.top() - est_h - 6.0).max(12.0)
    };

    let (close_clicked, should_close) = anchored_popover(
        ctx,
        pal,
        id,
        Pos2::new(x, y),
        pop_w,
        inner_margin,
        anchor_rect,
        4.0,
        |ui| {
            let mut close_clicked = false;
            ui.allocate_ui_with_layout(
                Vec2::new(inner_w, 22.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if circle_icon_button(ui, pal, 20.0, false, |p, c, col| {
                        paint_close_x(p, c, 8.5, col);
                    })
                    .clicked()
                    {
                        close_clicked = true;
                    }
                    let rem_w = ui.available_width().max(40.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(rem_w, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new(ph::QUESTION)
                                    .size(TOKENS.font_body)
                                    .color(pal.accent_yaru),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title)
                                        .size(TOKENS.font_label)
                                        .color(pal.fg_primary)
                                        .strong(),
                                )
                                .truncate(),
                            );
                        },
                    );
                },
            );
            ui.add_space(5.0);
            ui.add(
                egui::Label::new(
                    RichText::new(summary)
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            for bullet in bullets {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(
                        RichText::new("•")
                            .size(TOKENS.font_tiny)
                            .color(pal.accent_yaru)
                            .strong(),
                    );
                    let text_w = ui.available_width().max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(text_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(*bullet)
                                        .size(TOKENS.font_tiny)
                                        .color(pal.fg_primary),
                                )
                                .wrap(),
                            );
                        },
                    );
                });
                ui.add_space(2.0);
            }
            close_clicked
        },
    );

    close_clicked || should_close
}

/// Paints a standardized compact tinted pill badge (`TOKENS.radius_sm`, `pal.tinted_pair(accent)`).
pub fn paint_tinted_badge(
    painter: &egui::Painter,
    pal: &GnomeYaruPalette,
    rect: Rect,
    galley: std::sync::Arc<egui::Galley>,
    accent: Color32,
) {
    let (bg, border) = pal.tinted_pair(accent);
    painter.rect(
        rect,
        CornerRadius::same(TOKENS.radius_sm),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let text_pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(text_pos, galley, accent);
}

/// Floating web-app style mini toast card anchored at the top center of the window (`Order::Tooltip`) with slide-down & fade animations.
pub fn floating_toast_overlay(
    ctx: &Context,
    pal: &GnomeYaruPalette,
    kind: ToastKind,
    title: &str,
    detail: Option<&str>,
    anim_alpha: f32,
) -> bool {
    let mut dismissed = false;
    let (icon, accent) = match kind {
        ToastKind::Info => (ph::PHONE_CALL, pal.blue_peer),
        ToastKind::Success => (ph::CHECK_CIRCLE, pal.green_online),
        ToastKind::Warning => (ph::ARROWS_CLOCKWISE, pal.amber_warn),
        ToastKind::Error => (ph::WARNING_CIRCLE, pal.red_danger),
    };
    let (bg, border) = pal.tinted_pair(accent);
    let screen = ctx.screen_rect();
    let max_toast_w = (screen.width() - 28.0).clamp(210.0, 356.0);
    let y_offset = 60.0 - (1.0 - anim_alpha) * 10.0;

    egui::Area::new(Id::new("floating-mini-toast"))
        .order(Order::Tooltip)
        .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, y_offset))
        .show(ctx, |ui| {
            ui.multiply_opacity(anim_alpha);
            Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(TOKENS.radius_lg))
                .inner_margin(Margin::symmetric(12, 8))
                .shadow(Shadow {
                    offset: [0, 6],
                    blur: 18,
                    spread: 0,
                    color: pal.shadow_popover,
                })
                .show(ui, |ui| {
                    ui.set_max_width(max_toast_w);
                    let text_w = (max_toast_w - 60.0).max(120.0);
                    let row_layout = if detail.is_some_and(|d| !d.is_empty()) {
                        Layout::left_to_right(Align::Min)
                    } else {
                        Layout::left_to_right(Align::Center)
                    };
                    ui.with_layout(row_layout, |ui| {
                        ui.label(
                            RichText::new(icon)
                                .size(TOKENS.font_section)
                                .color(accent)
                                .strong(),
                        );
                        ui.vertical(|ui| {
                            ui.set_max_width(text_w);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title)
                                        .size(TOKENS.font_sub)
                                        .color(pal.fg_primary)
                                        .strong(),
                                )
                                .wrap(),
                            );
                            if let Some(sub) = detail {
                                if !sub.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(sub)
                                                .monospace()
                                                .size(TOKENS.font_tiny)
                                                .color(pal.fg_muted),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                        });
                        if circle_icon_button(ui, pal, 20.0, false, |p, c, col| {
                            paint_close_x(p, c, 8.5, col);
                        })
                        .clicked()
                        {
                            dismissed = true;
                        }
                    });
                });
        });
    dismissed
}

/// User decision returned by [`confirm_modal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmModalOutcome {
    Open,
    Confirmed,
    Cancelled,
}

/// Standard Libadwaita rounded white/dark card container (`TOKENS.card_radius` corner radius).
pub fn card_frame(pal: &GnomeYaruPalette) -> Frame {
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(TOKENS.card_radius))
        .inner_margin(Margin::same(TOKENS.card_margin))
        .shadow(Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: pal.shadow_soft,
        })
}

/// Standard horizontal section title bar with an explicit `row_height` so both the left title
/// and optional right-aligned action button sit vertically centered without consuming panel height.
pub fn section_header(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    font_size: f32,
    row_height: f32,
    right_slot: impl FnOnce(&mut Ui),
) {
    let avail_w = ui.available_width();
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, row_height), Sense::hover());
    let mut row_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    row_ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
    right_slot(&mut row_ui);

    let rem_rect = row_ui.available_rect_before_wrap();
    let mut left_ui = row_ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rem_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    left_ui.add(
        egui::Label::new(
            RichText::new(title)
                .size(font_size)
                .color(pal.fg_primary)
                .strong(),
        )
        .truncate(),
    );
}

/// Standardized 2-line directory/account row with automatic left text truncation and a right-to-left action button slot.
pub fn list_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    subtitle: &str,
    subtitle_mono: bool,
    actions_width: f32,
    actions_slot: impl FnOnce(&mut Ui),
) {
    list_row_with_leading(
        ui,
        pal,
        title,
        pal.fg_primary,
        subtitle,
        subtitle_mono,
        0.0,
        |_| {},
        actions_width,
        actions_slot,
    );
}

/// Standardized 3-line account card header row (Title + optional pill badge, AOR + status, Transport + full codec list + SRTP) with vertically centered right-side action buttons.
#[allow(clippy::too_many_arguments)]
pub fn list_row_3line(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    title_badge: Option<(&str, Color32)>,
    line2: &str,
    line3: &str,
    actions_width: f32,
    actions_slot: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - actions_width).max(80.0);
        ui.allocate_ui_with_layout(
            Vec2::new(text_w, TOKENS.account_row_height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;

                // Line 1: Bold title + optional inline pill badge (matching HeaderBar dropdown badge style)
                let line1_h = 20.0;
                let (raw_l1_rect, _) =
                    ui.allocate_exact_size(Vec2::new(text_w, line1_h), Sense::hover());
                let ppp = ui.painter().pixels_per_point();
                let l1_rect = raw_l1_rect.round_to_pixels(ppp);
                let cy = l1_rect.center().y;
                let painter = ui.painter().with_clip_rect(l1_rect);

                let badge_info = title_badge.map(|(b_text, b_color)| {
                    let g = ui.fonts(|f| {
                        f.layout_no_wrap(
                            b_text.to_string(),
                            FontId::proportional(TOKENS.font_micro),
                            b_color,
                        )
                    });
                    let bw = g.size().x + 10.0;
                    (g, bw, b_color)
                });
                let badge_reserve = badge_info.as_ref().map_or(0.0, |(_, bw, _)| *bw + 7.0);
                let max_title_w = (l1_rect.width() - badge_reserve).max(28.0);
                // Strong body font matching egui bold title metrics
                let title_galley = fit_galley_with_dots(
                    ui,
                    title,
                    FontId::proportional(TOKENS.font_body),
                    pal.fg_primary,
                    max_title_w,
                );
                let title_pos = Pos2::new(l1_rect.left(), cy - title_galley.size().y * 0.5);
                let title_w = title_galley.size().x;
                painter.galley(title_pos, title_galley, pal.fg_primary);

                if let Some((badge_galley, bw, badge_color)) = badge_info {
                    let bh = 17.0;
                    let bx = (l1_rect.left() + title_w + 7.0).min(l1_rect.right() - bw);
                    let badge_rect =
                        Rect::from_min_size(Pos2::new(bx, cy - bh * 0.5), Vec2::new(bw, bh))
                            .round_to_pixels(ppp);
                    paint_tinted_badge(&painter, pal, badge_rect, badge_galley, badge_color);
                }

                ui.add(
                    egui::Label::new(
                        RichText::new(line2)
                            .monospace()
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    )
                    .truncate(),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(line3)
                            .monospace()
                            .size(TOKENS.font_tiny)
                            .color(pal.fg_muted),
                    )
                    .truncate(),
                );
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
            actions_slot(ui);
        });
    });
}

/// Variant of [`list_row`] supporting a custom leading icon/arrow slot (`leading_width > 0.0`) and custom title color.
#[allow(clippy::too_many_arguments)]
pub fn list_row_with_leading(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    title_color: Color32,
    subtitle: &str,
    subtitle_mono: bool,
    leading_width: f32,
    leading_slot: impl FnOnce(&mut Ui),
    actions_width: f32,
    actions_slot: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        if leading_width > 0.0 {
            leading_slot(ui);
        }
        let reserve = actions_width
            + if leading_width > 0.0 {
                leading_width + 10.0
            } else {
                0.0
            };
        let text_w = (ui.available_width() - reserve).max(80.0);
        ui.allocate_ui_with_layout(
            Vec2::new(text_w, TOKENS.list_row_height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(
                    egui::Label::new(RichText::new(title).color(title_color).strong()).truncate(),
                );
                let mut sub_rt = RichText::new(subtitle)
                    .size(TOKENS.font_sub)
                    .color(pal.fg_muted);
                if subtitle_mono {
                    sub_rt = sub_rt.monospace();
                }
                ui.add(egui::Label::new(sub_rt).truncate());
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
            actions_slot(ui);
        });
    });
}

/// Standardized centered empty-state card with title, optional subtitle, and optional CTA slot.
pub fn empty_state_card(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    subtitle: Option<&str>,
    action_slot: impl FnOnce(&mut Ui),
) {
    card_frame(pal).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new(title)
                    .size(TOKENS.font_body)
                    .color(pal.fg_primary)
                    .strong(),
            );
            if let Some(sub) = subtitle {
                ui.label(RichText::new(sub).size(TOKENS.font_sub).color(pal.fg_muted));
            }
            action_slot(ui);
            ui.add_space(4.0);
        });
    });
}

/// Smoothly animates vertical expansion (`0.0..=1.0`) and opacity of an inline editor or drawer.
pub fn animated_collapsible(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    is_open: bool,
    add_contents: impl FnOnce(&mut Ui),
) {
    let id = ui.make_persistent_id(id_salt);
    let t = ui.ctx().animate_bool_responsive(id.with("open_t"), is_open);
    if t <= 0.005 {
        return;
    }
    let full_h_id = id.with("content_h");
    let last_h = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(full_h_id))
        .unwrap_or(180.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    let target_h = (last_h * eased).max(1.0);
    let avail_w = ui.available_width();
    let (_, rect) = ui.allocate_space(Vec2::new(avail_w, target_h));
    let clip = ui.clip_rect().intersect(rect.expand2(Vec2::new(6.0, 0.0)));
    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(Rect::from_min_size(
                rect.min,
                Vec2::new(avail_w, last_h.max(target_h)),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    child_ui.set_clip_rect(clip);
    child_ui.set_opacity(eased);
    let start_y = child_ui.cursor().top();
    add_contents(&mut child_ui);
    let measured_h = (child_ui.min_rect().bottom() - start_y).max(24.0);
    if (measured_h - last_h).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(full_h_id, measured_h));
        ui.ctx().request_repaint();
    }
}

/// Centered in-window confirmation modal overlay with dimmed backdrop scrim, keyboard `Enter`/`Esc`, and outside-click dismissal.
pub fn confirm_modal(
    ctx: &Context,
    pal: &GnomeYaruPalette,
    title: &str,
    detail: &str,
    confirm_label: &str,
    window_radius: u8,
) -> ConfirmModalOutcome {
    let screen = ctx.screen_rect();
    let mut close_modal = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut confirmed = ctx.input(|i| i.key_pressed(egui::Key::Enter));

    let scrim_resp = egui::Area::new(Id::new("confirm-modal-scrim"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (scrim_rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter().rect_filled(
                scrim_rect,
                CornerRadius::same(window_radius),
                pal.scrim_modal,
            );
            resp
        })
        .inner;

    let modal_w = (screen.width() - 48.0).clamp(260.0, 316.0);
    let card_area = egui::Area::new(Id::new("confirm-modal-card"))
        .order(Order::Tooltip)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(pal.bg_card)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(TOKENS.card_radius))
                .inner_margin(Margin::same(16))
                .shadow(Shadow {
                    offset: [0, 8],
                    blur: 22,
                    spread: 0,
                    color: pal.shadow_modal,
                })
                .show(ui, |ui| {
                    ui.set_width(modal_w - 32.0);
                    ui.vertical_centered(|ui| {
                        icon_badge(
                            ui,
                            pal,
                            ph::TRASH,
                            pal.red_danger,
                            40.0,
                            if pal.is_dark { 0.24 } else { 0.13 },
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(title)
                                .size(TOKENS.font_section)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.label(
                            RichText::new(detail)
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(12.0);
                        ui.columns(2, |cols| {
                            if outline_pill_button(&mut cols[0], pal, "Cancel", false, 36.0)
                                .clicked()
                            {
                                close_modal = true;
                            }
                            if solid_button(&mut cols[1], confirm_label, pal.red_danger, 36.0)
                                .clicked()
                            {
                                confirmed = true;
                            }
                        });
                    });
                });
        })
        .response;

    if scrim_resp.clicked() {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            if !card_area.rect.contains(pos) {
                close_modal = true;
            }
        }
    }

    if confirmed {
        ConfirmModalOutcome::Confirmed
    } else if close_modal {
        ConfirmModalOutcome::Cancelled
    } else {
        ConfirmModalOutcome::Open
    }
}
