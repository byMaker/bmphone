//! MODULE_CONTRACT: Slot-based container & layout components (`card_frame`, `section_header`, `list_row`, `list_row_with_leading`, `empty_state_card`, `toast_banner`, `confirm_modal`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; `list_row` and `toast_banner` strictly bound left text column widths so long strings truncate or wrap cleanly without expanding parent panel bounds.
//! SAFETY_AND_RT: Pure immediate-mode layout and painting; zero blocking I/O.

use egui::{
    Align, Color32, Context, CornerRadius, Frame, Id, Layout, Margin, Order, Rect, RichText, Sense,
    Shadow, Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::buttons::{circle_icon_button, outline_pill_button, solid_button};
use crate::components::icons::{icon_badge, paint_close_x};
use crate::theme::{GnomeYaruPalette, TOKENS};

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

/// Standard horizontal section title bar with a right-aligned action slot.
pub fn section_header(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    font_size: f32,
    right_slot: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .size(font_size)
                .color(pal.fg_primary)
                .strong(),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
            right_slot(ui);
        });
    });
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

/// Width-bounded wrapping status/error banner card; returns `true` when the user clicks dismiss (`[×]`).
pub fn toast_banner(ui: &mut Ui, pal: &GnomeYaruPalette, msg: &str, is_err: bool) -> bool {
    let mut dismissed = false;
    let border_col = if is_err {
        pal.red_danger
    } else {
        pal.green_online
    };
    let max_banner_w = ui.available_width();
    Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, border_col))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_max_width((max_banner_w - 22.0).max(120.0));
            let row_w = ui.available_width();
            let text_w = (row_w - 28.0).max(80.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(text_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(msg).size(12.0).color(pal.fg_primary))
                                .wrap(),
                        );
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

/// Centered in-window confirmation modal overlay with dimmed backdrop scrim, keyboard `Enter`/`Esc`, and outside-click dismissal.
pub fn confirm_modal(
    ctx: &Context,
    pal: &GnomeYaruPalette,
    title: &str,
    detail: &str,
    confirm_label: &str,
) -> ConfirmModalOutcome {
    let screen = ctx.screen_rect();
    let mut close_modal = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut confirmed = ctx.input(|i| i.key_pressed(egui::Key::Enter));

    egui::Area::new(Id::new("confirm-modal-overlay"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (scrim_rect, scrim_resp) =
                ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter().rect_filled(
                scrim_rect,
                CornerRadius::same(TOKENS.window_radius),
                Color32::from_black_alpha(if pal.is_dark { 145 } else { 96 }),
            );

            let modal_w = (screen.width() - 48.0).clamp(260.0, 316.0);
            let modal_rect = Rect::from_center_size(screen.center(), Vec2::new(modal_w, 10.0));
            let mut child_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_center_size(
                        screen.center(),
                        Vec2::new(modal_w, screen.height() - 48.0),
                    ))
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            let mut rendered_rect = modal_rect;
            child_ui.allocate_ui_with_layout(
                Vec2::new(modal_w, 0.0),
                Layout::top_down(Align::Center),
                |ui| {
                    let card_resp = Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(TOKENS.card_radius))
                        .inner_margin(Margin::same(16))
                        .shadow(Shadow {
                            offset: [0, 8],
                            blur: 22,
                            spread: 0,
                            color: Color32::from_black_alpha(72),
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
                                        .size(16.0)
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
                                    if solid_button(
                                        &mut cols[1],
                                        confirm_label,
                                        pal.red_danger,
                                        36.0,
                                    )
                                    .clicked()
                                    {
                                        confirmed = true;
                                    }
                                });
                            });
                        })
                        .response;
                    rendered_rect = card_resp.rect;
                },
            );

            if scrim_resp.clicked() {
                if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                    if !rendered_rect.contains(pos) {
                        close_modal = true;
                    }
                }
            }
        });

    if confirmed {
        ConfirmModalOutcome::Confirmed
    } else if close_modal {
        ConfirmModalOutcome::Cancelled
    } else {
        ConfirmModalOutcome::Open
    }
}
