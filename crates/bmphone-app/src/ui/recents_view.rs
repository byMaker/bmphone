//! MODULE_CONTRACT: Recent call history view (`render_recents_tab`) with `All`/`Missed` filter, 1-click contact saving, and history clearing confirmation.
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `list_row_with_leading`, `empty_state_card`, `segmented_tabs`, and `outline_icon_button` components.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    AppStateSnapshot, CallDirectionRecord, CallOutcomeRecord, RecentsFilter, StorageManager,
    UiCommand,
};
use egui::{Align, Layout, ScrollArea, Sense, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, empty_state_card, list_row_with_leading, outline_icon_button, outline_pill_sized,
    paint_call_arrow, segmented_tabs, solid_button_sized, ToastKind,
};
use crate::theme::TOKENS;
use crate::ui::{BmphoneApp, ContactDraft, PendingConfirm, PrimaryTab};

impl BmphoneApp {
    pub(super) fn render_recents_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 84.0).max(140.0);
            ui.allocate_ui(Vec2::new(seg_w, 42.0), |ui| {
                segmented_tabs(
                    ui,
                    &pal,
                    "recents_filter",
                    &[
                        (RecentsFilter::All, "All"),
                        (RecentsFilter::Missed, "Missed"),
                    ],
                    &mut self.recents_filter,
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !snap.recents.is_empty()
                    && outline_pill_sized(
                        ui,
                        &pal,
                        &format!("{} Clear", ph::TRASH),
                        false,
                        Vec2::new(76.0, 34.0),
                        13.0,
                    )
                    .clicked()
                {
                    self.header_menu_open = false;
                    self.confirm_modal = Some(PendingConfirm::ClearRecents {
                        count: snap.recents.len(),
                    });
                }
            });
        });

        ui.add_space(4.0);
        let visible = StorageManager::filter_recents(&snap.recents, self.recents_filter);
        ScrollArea::vertical()
            .id_salt("recents-scroll")
            .show(ui, |ui| {
                if visible.is_empty() {
                    ui.add_space(18.0);
                    empty_state_card(ui, &pal, "No recent calls", None, |_| {});
                    return;
                }

                card_frame(&pal).show(ui, |ui| {
                    for (idx, item) in visible.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let inbound = item.direction == CallDirectionRecord::Inbound;
                        let is_missed = item.outcome.is_missed();
                        let title = item.peer_display.as_deref().unwrap_or(&item.peer_target);
                        let already_saved = snap
                            .contacts
                            .iter()
                            .any(|c| c.target.eq_ignore_ascii_case(&item.peer_target));

                        let subtitle = match &item.outcome {
                            CallOutcomeRecord::Answered => format!("{}s", item.duration_secs),
                            CallOutcomeRecord::Missed => "Missed".to_string(),
                            CallOutcomeRecord::Declined => "Declined".to_string(),
                            CallOutcomeRecord::Failed { reason, .. } => {
                                format!("Failed ({reason})")
                            }
                        };
                        let title_col = if is_missed {
                            pal.red_danger
                        } else {
                            pal.fg_primary
                        };
                        let actions_w = if already_saved { 78.0 } else { 116.0 };
                        let btn_h = TOKENS.row_btn_height;
                        let mut call_clicked = false;
                        let mut save_clicked = false;

                        list_row_with_leading(
                            ui,
                            &pal,
                            title,
                            title_col,
                            &subtitle,
                            false,
                            14.0,
                            |ui| {
                                let (arrow_rect, _) =
                                    ui.allocate_exact_size(Vec2::new(14.0, 24.0), Sense::hover());
                                paint_call_arrow(
                                    ui.painter(),
                                    arrow_rect.center(),
                                    12.0,
                                    inbound,
                                    if is_missed {
                                        pal.red_danger
                                    } else {
                                        pal.fg_muted
                                    },
                                );
                            },
                            actions_w,
                            |ui| {
                                if solid_button_sized(
                                    ui,
                                    &format!("{} Call", ph::PHONE),
                                    pal.accent_yaru,
                                    Vec2::new(72.0, btn_h),
                                )
                                .clicked()
                                {
                                    call_clicked = true;
                                }
                                if !already_saved
                                    && outline_icon_button(
                                        ui,
                                        &pal,
                                        ph::USER_PLUS,
                                        btn_h,
                                        false,
                                        false,
                                    )
                                    .on_hover_text("Save to Contacts")
                                    .clicked()
                                {
                                    save_clicked = true;
                                }
                            },
                        );

                        if call_clicked {
                            if snap.active_calls.len() >= 2 {
                                self.push_toast(
                                    ToastKind::Error,
                                    "Maximum of 2 call lines reached",
                                    Some("End or transfer one active call first".to_string()),
                                );
                            } else {
                                self.dismiss_call_overlay = false;
                                self.dispatch(UiCommand::Dial {
                                    account_id: Some(item.account_id.clone()),
                                    target: item.peer_target.clone(),
                                });
                            }
                        } else if save_clicked {
                            self.contact_draft = ContactDraft {
                                editing_id: None,
                                display_name: item.peer_display.clone().unwrap_or_default(),
                                target: item.peer_target.clone(),
                                preferred_account: Some(item.account_id.clone()),
                            };
                            self.contact_form_open = true;
                            self.tab = PrimaryTab::Contacts;
                        }
                    }
                });
            });
    }
}
