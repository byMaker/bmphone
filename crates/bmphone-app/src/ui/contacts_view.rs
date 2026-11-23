//! MODULE_CONTRACT: Contacts directory view (`render_contacts_tab`) and compact contact create/edit form (`render_contact_editor_fields`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `list_row`, `empty_state_card`, `labeled_input_row`, `styled_input_clearable`, `outline_icon_button`, and `solid_button_sized` components; never renders an empty `card_frame` when search returns zero matches.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, AppStateSnapshot, ContactEntry, ContactId, StorageManager, UiCommand,
    MAX_DISPLAY_NAME_CHARS, MAX_SIP_TARGET_CHARS,
};
use egui::{RichText, ScrollArea, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, empty_state_card, labeled_control_row, labeled_input_row,
    list_row, outline_icon_button_enabled, outline_pill_button, solid_button, solid_button_sized,
    solid_button_sized_enabled, styled_input_clearable, ToastKind,
};
use crate::theme::TOKENS;
use crate::ui::{now_ms, BmphoneApp, ContactDraft, PendingConfirm, PrimaryTab, SettingsSection};

impl BmphoneApp {
    pub(super) fn render_contacts_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let filtered = StorageManager::search_contacts(&snap.contacts, &self.search_or_uri);
        if let Some(ref edit_id) = self.contact_draft.editing_id {
            if self.contact_form_open && !filtered.iter().any(|c| &c.id == edit_id) {
                self.contact_form_open = false;
            }
        }
        let editing_existing = self.contact_form_open && self.contact_draft.editing_id.is_some();
        let can_toggle_add = !editing_existing;

        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let search_w = (ui.available_width() - 78.0 - gap - 2.0).max(130.0);
            let search_resp = styled_input_clearable(
                ui,
                &pal,
                &mut self.search_or_uri,
                "Search or enter SIP URI…",
                false,
                search_w,
            );
            if search_resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !self.search_or_uri.trim().is_empty()
            {
                if snap.active_calls.len() >= 2 {
                    self.push_toast(
                        ToastKind::Error,
                        "Maximum of 2 call lines reached",
                        Some("End or transfer one active call first".to_string()),
                    );
                } else {
                    let target = self.search_or_uri.trim().to_string();
                    self.dismiss_call_overlay = false;
                    self.dispatch(UiCommand::Dial {
                        account_id: None,
                        target,
                    });
                }
            }

            let add_resp = solid_button_sized_enabled(
                ui,
                &pal,
                &format!("{} Add", ph::PLUS),
                pal.accent_yaru,
                Vec2::new(78.0, TOKENS.input_height),
                can_toggle_add,
            );
            if !can_toggle_add {
                add_resp.on_hover_text("Save or cancel current edit first");
            } else if add_resp.clicked() {
                let adding_new = self.contact_form_open && self.contact_draft.editing_id.is_none();
                if adding_new {
                    self.contact_form_open = false;
                } else {
                    self.contact_draft = ContactDraft {
                        editing_id: None,
                        target: self.search_or_uri.trim().to_string(),
                        preferred_account: snap.default_outbound_account.clone(),
                        ..Default::default()
                    };
                    self.contact_form_open = true;
                }
            }
        });

        if !self.search_or_uri.trim().is_empty() && filtered.is_empty() {
            let quick_target = self.search_or_uri.trim().to_string();
            let mut dial_quick = false;
            ui.add_space(4.0);
            card_frame(&pal).show(ui, |ui| {
                list_row(
                    ui,
                    &pal,
                    &format!("Dial {}", truncate_with_dots(&quick_target, 28)),
                    "Quick SIP call",
                    false,
                    80.0,
                    |ui| {
                        if solid_button_sized(
                            ui,
                            &format!("{} Call", ph::PHONE),
                            pal.green_online,
                            Vec2::new(74.0, TOKENS.row_btn_height),
                        )
                        .clicked()
                        {
                            dial_quick = true;
                        }
                    },
                );
            });
            if dial_quick {
                if snap.active_calls.len() >= 2 {
                    self.push_toast(
                        ToastKind::Error,
                        "Maximum of 2 call lines reached",
                        Some("End or transfer one active call first".to_string()),
                    );
                } else {
                    self.dismiss_call_overlay = false;
                    self.dispatch(UiCommand::Dial {
                        account_id: None,
                        target: quick_target,
                    });
                }
            }
        }

        let adding_new = self.contact_form_open && self.contact_draft.editing_id.is_none();
        animated_collapsible(ui, "add_contact_drawer", adding_new, |ui| {
            ui.add_space(4.0);
            card_frame(&pal).show(ui, |ui| {
                ui.label(
                    RichText::new("New Directory Contact")
                        .color(pal.fg_primary)
                        .strong()
                        .size(TOKENS.font_body),
                );
                ui.add_space(2.0);
                self.render_contact_editor_fields(ui, snap);
            });
        });

        ui.add_space(4.0);
        ScrollArea::vertical()
            .id_salt("contacts-scroll")
            .show(ui, |ui| {
                if filtered.is_empty() && self.search_or_uri.trim().is_empty() {
                    ui.add_space(18.0);
                    let has_no_accounts = snap.accounts.is_empty();
                    let mut open_accounts = false;
                    empty_state_card(
                        ui,
                        &pal,
                        "Your directory is empty",
                        Some("Save contacts here or directly from History."),
                        |ui| {
                            if has_no_accounts {
                                ui.add_space(8.0);
                                if solid_button_sized(
                                    ui,
                                    "Add SIP Account",
                                    pal.accent_yaru,
                                    Vec2::new(148.0, 34.0),
                                )
                                .clicked()
                                {
                                    open_accounts = true;
                                }
                            }
                        },
                    );
                    if open_accounts {
                        self.tab = PrimaryTab::Settings;
                        self.settings_section = SettingsSection::Accounts;
                        self.account_form_open = true;
                    }
                    return;
                }

                if filtered.is_empty() {
                    return;
                }

                card_frame(&pal).show(ui, |ui| {
                    for (idx, contact) in filtered.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let is_editing_this = self.contact_form_open
                            && self.contact_draft.editing_id.as_ref() == Some(&contact.id);
                        let can_edit_this = !self.contact_form_open || is_editing_this;
                        let mut call_clicked = false;
                        let mut delete_clicked = false;
                        let mut edit_clicked = false;
                        let btn_h = TOKENS.row_btn_height;

                        list_row(
                            ui,
                            &pal,
                            &truncate_with_dots(&contact.display_name, 30),
                            &truncate_with_dots(&contact.target, 38),
                            true,
                            156.0,
                            |ui| {
                                let call_resp = solid_button_sized_enabled(
                                    ui,
                                    &pal,
                                    &format!("{} Call", ph::PHONE),
                                    pal.green_online,
                                    Vec2::new(74.0, btn_h),
                                    can_edit_this,
                                );
                                if !can_edit_this {
                                    call_resp.on_hover_text("Save or cancel current edit first");
                                } else if call_resp.clicked() {
                                    call_clicked = true;
                                }

                                let del_tip = if can_edit_this {
                                    "Delete contact"
                                } else {
                                    "Save or cancel current edit first"
                                };
                                if outline_icon_button_enabled(
                                    ui,
                                    &pal,
                                    ph::TRASH,
                                    btn_h,
                                    false,
                                    true,
                                    can_edit_this,
                                )
                                .on_hover_text(del_tip)
                                .clicked()
                                    && can_edit_this
                                {
                                    delete_clicked = true;
                                }

                                let edit_tip = if is_editing_this {
                                    "Close editor"
                                } else if can_edit_this {
                                    "Edit contact"
                                } else {
                                    "Save or cancel current edit first"
                                };
                                if outline_icon_button_enabled(
                                    ui,
                                    &pal,
                                    ph::PENCIL_SIMPLE,
                                    btn_h,
                                    is_editing_this,
                                    false,
                                    can_edit_this,
                                )
                                .on_hover_text(edit_tip)
                                .clicked()
                                    && can_edit_this
                                {
                                    edit_clicked = true;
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
                                    account_id: contact.preferred_account.clone(),
                                    target: contact.target.clone(),
                                });
                            }
                        } else if delete_clicked {
                            self.header_menu_open = false;
                            self.confirm_modal = Some(PendingConfirm::DeleteContact {
                                contact_id: contact.id.clone(),
                                title: contact.display_name.clone(),
                                target: contact.target.clone(),
                            });
                        } else if edit_clicked {
                            if is_editing_this {
                                self.contact_form_open = false;
                            } else {
                                self.contact_draft = ContactDraft {
                                    editing_id: Some(contact.id.clone()),
                                    display_name: contact.display_name.clone(),
                                    target: contact.target.clone(),
                                    preferred_account: contact.preferred_account.clone(),
                                };
                                self.contact_form_open = true;
                            }
                        }

                        let row_open = self.contact_form_open
                            && self.contact_draft.editing_id.as_ref() == Some(&contact.id);
                        animated_collapsible(
                            ui,
                            ("inline_contact_edit", &contact.id.0),
                            row_open,
                            |ui| {
                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                self.render_contact_editor_fields(ui, snap);
                            },
                        );
                    }
                });
            });
    }

    fn render_contact_editor_fields(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        labeled_input_row(
            ui,
            &pal,
            "contact_display_name",
            "Name",
            &mut self.contact_draft.display_name,
            "e.g. Alexey Kovalev",
            false,
            false,
            true,
            MAX_DISPLAY_NAME_CHARS,
        );
        labeled_input_row(
            ui,
            &pal,
            "contact_target_uri",
            "Number / URI",
            &mut self.contact_draft.target,
            "e.g. 1004 or user@pbx.lan",
            false,
            false,
            true,
            MAX_SIP_TARGET_CHARS,
        );

        if !snap.accounts.is_empty() {
            let selected_lbl = self
                .contact_draft
                .preferred_account
                .as_ref()
                .and_then(|id| snap.accounts.iter().find(|a| &a.profile.id == id))
                .map(|a| truncate_with_dots(&a.profile.label, 24))
                .unwrap_or_else(|| "Default Outbound Line".to_string());
            labeled_control_row(ui, &pal, "SIP Line", true, |ui, ctrl_w| {
                egui::ComboBox::from_id_salt("contact-pref-acc")
                    .width(ctrl_w)
                    .selected_text(selected_lbl)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.contact_draft.preferred_account,
                            None,
                            "Default Outbound Line",
                        );
                        for acc in &snap.accounts {
                            ui.selectable_value(
                                &mut self.contact_draft.preferred_account,
                                Some(acc.profile.id.clone()),
                                truncate_with_dots(&acc.profile.label, 24),
                            );
                        }
                    });
            });
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        ui.columns(2, |cols| {
            if solid_button(
                &mut cols[0],
                &format!("{}  Save", ph::FLOPPY_DISK),
                pal.accent_yaru,
                TOKENS.form_btn_height,
            )
            .clicked()
            {
                let id = self
                    .contact_draft
                    .editing_id
                    .clone()
                    .unwrap_or_else(|| ContactId(format!("c-{}", now_ms())));
                let entry = ContactEntry {
                    id,
                    display_name: self.contact_draft.display_name.trim().to_string(),
                    target: self.contact_draft.target.trim().to_string(),
                    preferred_account: self.contact_draft.preferred_account.clone(),
                    notes: None,
                    created_at_epoch_ms: now_ms(),
                };
                self.dispatch(UiCommand::UpsertContact { contact: entry });
                self.contact_form_open = false;
            }
            if outline_pill_button(
                &mut cols[1],
                &pal,
                &format!("{}  Cancel", ph::X),
                false,
                TOKENS.form_btn_height,
            )
            .clicked()
            {
                self.contact_form_open = false;
            }
        });
    }
}
