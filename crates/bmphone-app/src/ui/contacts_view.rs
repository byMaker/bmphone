//! MODULE_CONTRACT: Contacts directory view (`render_contacts_tab`) and contact create/edit form (`render_contact_editor`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `list_row`, `empty_state_card`, `outline_icon_button`, and `solid_button_sized` components.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{AppStateSnapshot, ContactEntry, ContactId, StorageManager, UiCommand};
use egui::{Align, Layout, RichText, ScrollArea, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, empty_state_card, list_row, outline_icon_button,
    outline_pill_button, solid_button, solid_button_sized, styled_input, styled_input_with,
    ToastKind,
};
use crate::theme::TOKENS;
use crate::ui::{now_ms, BmphoneApp, ContactDraft, PendingConfirm, PrimaryTab, SettingsSection};

impl BmphoneApp {
    pub(super) fn render_contacts_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let search_w = (ui.available_width() - 78.0 - gap - 2.0).max(130.0);
            let search_resp = styled_input_with(
                ui,
                &pal,
                &mut self.search_or_uri,
                "Search or enter SIP URI…",
                false,
                false,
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

            if solid_button_sized(
                ui,
                &format!("{} Add", ph::PLUS),
                pal.accent_yaru,
                Vec2::new(78.0, TOKENS.input_height),
            )
            .clicked()
            {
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

        let filtered = StorageManager::search_contacts(&snap.contacts, &self.search_or_uri);
        if !self.search_or_uri.trim().is_empty() && filtered.is_empty() {
            ui.add_space(4.0);
            card_frame(&pal).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Dial '{}'", self.search_or_uri.trim()))
                            .monospace()
                            .size(TOKENS.font_sub)
                            .color(pal.fg_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if solid_button_sized(
                            ui,
                            "Call",
                            pal.green_online,
                            Vec2::new(64.0, TOKENS.row_btn_height),
                        )
                        .clicked()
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
                    });
                });
            });
        }

        let adding_new = self.contact_form_open && self.contact_draft.editing_id.is_none();
        animated_collapsible(ui, "add_contact_drawer", adding_new, |ui| {
            ui.add_space(4.0);
            card_frame(&pal).show(ui, |ui| {
                ui.label(
                    RichText::new("New Directory Contact")
                        .color(pal.fg_primary)
                        .strong()
                        .size(13.0),
                );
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
                        Some("Save contacts here or directly from Recents."),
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

                card_frame(&pal).show(ui, |ui| {
                    for (idx, contact) in filtered.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let is_editing_this = self.contact_form_open
                            && self.contact_draft.editing_id.as_ref() == Some(&contact.id);
                        let mut call_clicked = false;
                        let mut delete_clicked = false;
                        let mut edit_clicked = false;
                        let btn_h = TOKENS.row_btn_height;

                        list_row(
                            ui,
                            &pal,
                            &contact.display_name,
                            &contact.target,
                            true,
                            156.0,
                            |ui| {
                                if solid_button_sized(
                                    ui,
                                    &format!("{} Call", ph::PHONE),
                                    pal.green_online,
                                    Vec2::new(74.0, btn_h),
                                )
                                .clicked()
                                {
                                    call_clicked = true;
                                }
                                if outline_icon_button(ui, &pal, ph::TRASH, btn_h, false, true)
                                    .on_hover_text("Delete contact")
                                    .clicked()
                                {
                                    delete_clicked = true;
                                }
                                if outline_icon_button(
                                    ui,
                                    &pal,
                                    ph::PENCIL_SIMPLE,
                                    btn_h,
                                    is_editing_this,
                                    false,
                                )
                                .on_hover_text("Edit contact")
                                .clicked()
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
                                ui.add_space(6.0);
                                self.render_contact_editor_fields(ui, snap);
                                ui.add_space(2.0);
                            },
                        );
                    }
                });
            });
    }

    fn render_contact_editor_fields(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        styled_input(
            ui,
            &pal,
            &mut self.contact_draft.display_name,
            "Display Name (e.g. Alexey Kovalev)",
            false,
            false,
        );
        styled_input(
            ui,
            &pal,
            &mut self.contact_draft.target,
            "Extension or SIP URI (e.g. 1004@pbx.lan)",
            false,
            false,
        );

        if !snap.accounts.is_empty() {
            let selected_lbl = self
                .contact_draft
                .preferred_account
                .as_ref()
                .and_then(|id| snap.accounts.iter().find(|a| &a.profile.id == id))
                .map(|a| a.profile.label.as_str())
                .unwrap_or("Default Outbound Line");
            egui::ComboBox::from_id_salt("contact-pref-acc")
                .selected_text(format!("Line: {selected_lbl}"))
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
                            &acc.profile.label,
                        );
                    }
                });
        }

        ui.columns(2, |cols| {
            if solid_button(
                &mut cols[0],
                &format!("{}  Save", ph::FLOPPY_DISK),
                pal.accent_yaru,
                36.0,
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
                36.0,
            )
            .clicked()
            {
                self.contact_form_open = false;
            }
        });
    }
}
