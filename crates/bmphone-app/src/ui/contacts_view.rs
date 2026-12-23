//! MODULE_CONTRACT: Contacts directory view (`render_contacts_tab`), horizontal scrollable group switcher, and compact contact create/edit form (`render_contact_editor_fields`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `list_row`, `empty_state_card`, `labeled_input_row`, `styled_input_clearable`, `outline_icon_button`, and `solid_button_sized` components; hides the group bar when zero groups exist, searches globally across all groups when query is non-empty, and wraps non-default `SIP Line` labels onto a third line when horizontal space is tight.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, AccountId, AppStateSnapshot, ContactBlfStatus, ContactBlfSummary,
    ContactEntry, ContactId, StorageManager, UiCommand, MAX_CONTACT_GROUP_CHARS,
    MAX_DISPLAY_NAME_CHARS, MAX_SIP_TARGET_CHARS,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, Context, CornerRadius, CursorIcon, FontId, Id, Layout, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::inputs::FORM_LABEL_WIDTH;
use crate::components::{
    animated_collapsible, card_frame, compact_input_with, empty_state_card, fit_galley_with_dots,
    help_popover, labeled_control_row, labeled_input_row, list_row, outline_icon_button,
    outline_icon_button_enabled, outline_pill_button, paint_segmented_track,
    scrollable_segmented_tabs, solid_button, solid_button_sized, solid_button_sized_enabled,
    styled_input_clearable, ToastKind, COMPACT_INPUT_HEIGHT,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::{
    now_ms, ActivePopover, BmphoneApp, ContactDraft, ContactGroupTab, PendingConfirm, PrimaryTab,
    SettingsSection,
};

impl BmphoneApp {
    pub(super) fn render_contacts_tab(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
        if !self.contact_form_open
            && matches!(self.active_popover, Some(ActivePopover::ContactBlfHelp(_)))
        {
            self.active_popover = None;
        }
        let pal = self.palette;
        let existing_groups = collect_sorted_groups(&snap.contacts);
        let has_named_groups = !existing_groups.is_empty();
        let has_ungrouped = snap
            .contacts
            .iter()
            .any(|c| normalized_contact_group(c).is_none());
        let group_tabs = build_contact_group_tabs(&snap.contacts, &existing_groups, has_ungrouped);

        if group_tabs.is_empty() {
            self.selected_contact_group = None;
        } else {
            let reconciled = match &self.selected_contact_group {
                Some(ContactGroupTab::Blf) => group_tabs
                    .iter()
                    .find(|(t, _)| *t == ContactGroupTab::Blf)
                    .map(|(t, _)| t.clone())
                    .unwrap_or_else(|| group_tabs[0].0.clone()),
                Some(ContactGroupTab::Group(sel_grp)) => existing_groups
                    .iter()
                    .find(|g| g.eq_ignore_ascii_case(sel_grp))
                    .map(|canonical| ContactGroupTab::Group(canonical.clone()))
                    .unwrap_or_else(|| group_tabs[0].0.clone()),
                Some(ContactGroupTab::Other) => group_tabs
                    .iter()
                    .find(|(t, _)| *t == ContactGroupTab::Other)
                    .map(|(t, _)| t.clone())
                    .unwrap_or_else(|| group_tabs[0].0.clone()),
                None => group_tabs[0].0.clone(),
            };
            self.selected_contact_group = Some(reconciled);

            let resolved_key = self
                .selected_contact_group
                .as_ref()
                .map(ContactGroupTab::to_pref_key);
            if resolved_key.is_some() && snap.preferences.last_contact_group != resolved_key {
                self.dispatch(UiCommand::SetLastContactGroup {
                    group: resolved_key,
                });
            }
        }

        let is_searching = !self.search_or_uri.trim().is_empty();
        let filtered: Vec<ContactEntry> = if is_searching {
            // Item 21: Search globally across ALL contacts in all groups.
            StorageManager::search_contacts(&snap.contacts, &self.search_or_uri)
        } else if let Some(ref active_tab) = self.selected_contact_group {
            filter_contacts_by_group(&snap.contacts, active_tab, has_named_groups)
        } else {
            snap.contacts.to_vec()
        };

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
                    let default_group = match &self.selected_contact_group {
                        Some(ContactGroupTab::Group(g)) => g.clone(),
                        Some(ContactGroupTab::Blf) | Some(ContactGroupTab::Other) | None => {
                            String::new()
                        }
                    };
                    let initial_blf =
                        matches!(self.selected_contact_group, Some(ContactGroupTab::Blf));
                    let initial_account = if initial_blf {
                        default_concrete_account_id(snap)
                    } else {
                        None
                    };
                    self.contact_draft = ContactDraft {
                        editing_id: None,
                        target: self.search_or_uri.trim().to_string(),
                        group: default_group,
                        preferred_account: initial_account,
                        blf_enabled: initial_blf,
                        ..Default::default()
                    };
                    self.contact_form_open = true;
                }
            }
        });

        // Items 18 & 22 + BLF: Standard scrollable segmented group switcher (`[BLF | ] <Groups A-Z> [| Other]`)
        // with left/right arrows & horizontal wheel/drag scrolling, hidden when zero groups & zero BLF contacts exist.
        if !group_tabs.is_empty() {
            let mut newly_selected_key: Option<String> = None;
            if let Some(ref mut active_tab) = self.selected_contact_group {
                ui.add_space(4.0);
                if scrollable_segmented_tabs(
                    ui,
                    &pal,
                    "contacts-group-tabs",
                    &group_tabs,
                    active_tab,
                    is_searching,
                ) {
                    newly_selected_key = Some(active_tab.to_pref_key());
                    if is_searching {
                        self.search_or_uri.clear();
                    }
                }
            }
            if let Some(new_key) = newly_selected_key {
                self.dispatch(UiCommand::SetLastContactGroup {
                    group: Some(new_key),
                });
            }
        }

        if is_searching && filtered.is_empty() {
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
                self.render_contact_editor_fields(ui, snap, &existing_groups);
            });
        });

        ui.add_space(4.0);
        ScrollArea::vertical()
            .id_salt("contacts-scroll")
            .show(ui, |ui| {
                if snap.contacts.is_empty() && !is_searching {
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

                if filtered.is_empty() && !is_searching {
                    ui.add_space(12.0);
                    let (empty_title, empty_sub) = match &self.selected_contact_group {
                        Some(ContactGroupTab::Blf) => (
                            "No BLF contacts yet",
                            "Enable BLF Monitor inside a contact's editor.",
                        ),
                        Some(ContactGroupTab::Other) if !has_named_groups => (
                            "All contacts have BLF enabled",
                            "Contacts without BLF Monitor appear under Other.",
                        ),
                        _ => (
                            "No contacts without a group",
                            "Ungrouped contacts appear here under Other.",
                        ),
                    };
                    empty_state_card(ui, &pal, empty_title, Some(empty_sub), |_ui| {});
                    return;
                }

                if filtered.is_empty() {
                    return;
                }

                let default_acc = snap
                    .default_outbound_account
                    .as_ref()
                    .and_then(|id| snap.accounts.iter().find(|a| &a.profile.id == id))
                    .or_else(|| snap.accounts.iter().find(|a| a.profile.enabled))
                    .or_else(|| snap.accounts.first());

                card_frame(&pal).show(ui, |ui| {
                    for (idx, contact) in filtered.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let is_editing_this = self.contact_form_open
                            && self.contact_draft.editing_id.as_ref() == Some(&contact.id);
                        let can_edit_this = !self.contact_form_open || is_editing_this;
                        let mut pickup_clicked = false;
                        let mut call_clicked = false;
                        let mut delete_clicked = false;
                        let mut edit_clicked = false;
                        let btn_h = TOKENS.row_btn_height;
                        let blf_summary = snap.contact_blf.get(&contact.id);
                        let is_ringing =
                            blf_summary.is_some_and(|b| b.status == ContactBlfStatus::Ringing);
                        let actions_width = if is_ringing { 198.0 } else { 156.0 };

                        let line_binding: Option<(&str, bool)> =
                            if let Some(ref acc_id) = contact.preferred_account {
                                let lbl = snap
                                    .accounts
                                    .iter()
                                    .find(|a| &a.profile.id == acc_id)
                                    .map(|a| a.profile.label.as_str())
                                    .unwrap_or_else(|| acc_id.as_str());
                                let is_custom = Some(acc_id) != default_acc.map(|a| &a.profile.id);
                                Some((lbl, is_custom))
                            } else {
                                default_acc.map(|a| (a.profile.label.as_str(), false))
                            };

                        render_contact_directory_row(
                            ui,
                            &pal,
                            contact.id.as_str(),
                            &contact.display_name,
                            &contact.target,
                            line_binding,
                            blf_summary,
                            actions_width,
                            |ui| {
                                if is_ringing {
                                    let pickup_resp = solid_button_sized_enabled(
                                        ui,
                                        &pal,
                                        &format!("{} Pickup", ph::PHONE_INCOMING),
                                        pal.accent_yaru,
                                        Vec2::new(80.0, btn_h),
                                        can_edit_this,
                                    );
                                    let pickup_tip = if !can_edit_this {
                                        "Save or cancel current edit first".to_string()
                                    } else if let Some(rp) =
                                        blf_summary.and_then(|b| b.remote_party.as_deref())
                                    {
                                        format!("Directed Call Pickup (caller: {rp})")
                                    } else {
                                        "Directed Call Pickup".to_string()
                                    };
                                    if pickup_resp.on_hover_text(pickup_tip).clicked()
                                        && can_edit_this
                                    {
                                        pickup_clicked = true;
                                    }

                                    let call_resp = solid_button_sized_enabled(
                                        ui,
                                        &pal,
                                        ph::PHONE,
                                        pal.green_online,
                                        Vec2::splat(btn_h),
                                        can_edit_this,
                                    );
                                    let call_tip = if can_edit_this {
                                        "Call contact"
                                    } else {
                                        "Save or cancel current edit first"
                                    };
                                    if call_resp.on_hover_text(call_tip).clicked() && can_edit_this
                                    {
                                        call_clicked = true;
                                    }
                                } else {
                                    let call_resp = solid_button_sized_enabled(
                                        ui,
                                        &pal,
                                        &format!("{} Call", ph::PHONE),
                                        pal.green_online,
                                        Vec2::new(74.0, btn_h),
                                        can_edit_this,
                                    );
                                    if !can_edit_this {
                                        call_resp
                                            .on_hover_text("Save or cancel current edit first");
                                    } else if call_resp.clicked() {
                                        call_clicked = true;
                                    }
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

                        if pickup_clicked {
                            if snap.active_calls.len() >= 2 {
                                self.push_toast(
                                    ToastKind::Error,
                                    "Maximum of 2 call lines reached",
                                    Some("End or transfer one active call first".to_string()),
                                );
                            } else {
                                self.dismiss_call_overlay = false;
                                self.dispatch(UiCommand::PickupBlfContact {
                                    contact_id: contact.id.clone(),
                                });
                            }
                        } else if call_clicked {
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
                            self.active_popover = None;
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
                                    group: contact.group.clone().unwrap_or_default(),
                                    preferred_account: contact.preferred_account.clone(),
                                    blf_enabled: contact.blf_enabled,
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
                                self.render_contact_editor_fields(ui, snap, &existing_groups);
                            },
                        );
                    }
                });
            });

        if let Some(ActivePopover::ContactBlfHelp(anchor_rect)) = self.active_popover {
            self.render_blf_help_popover(ctx, anchor_rect);
        }
    }

    fn render_contact_editor_fields(
        &mut self,
        ui: &mut Ui,
        snap: &AppStateSnapshot,
        existing_groups: &[String],
    ) {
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

        // Item 20: Allow either typing a new group name (<= 50 chars) OR picking an existing group.
        if existing_groups.is_empty() {
            labeled_input_row(
                ui,
                &pal,
                "contact_group_name",
                "Group",
                &mut self.contact_draft.group,
                "Optional (e.g. Sales, Support)",
                false,
                false,
                true,
                MAX_CONTACT_GROUP_CHARS,
            );
        } else {
            let popup_id = ui.make_persistent_id("contact_group_picker_popup");
            let mut anchor_resp: Option<egui::Response> = None;
            labeled_control_row(ui, &pal, "Group", true, |ui, ctrl_w| {
                let gap = 6.0_f32;
                ui.spacing_mut().item_spacing.x = gap;
                let btn_sz = COMPACT_INPUT_HEIGHT;
                let input_w = (ctrl_w - btn_sz - gap).max(80.0);
                compact_input_with(
                    ui,
                    &pal,
                    "contact_group_name",
                    &mut self.contact_draft.group,
                    "New or select…",
                    false,
                    true,
                    MAX_CONTACT_GROUP_CHARS,
                    input_w,
                );
                let is_open = ui.memory(|m| m.is_popup_open(popup_id));
                let btn_resp =
                    outline_icon_button(ui, &pal, ph::CARET_DOWN, btn_sz, is_open, false)
                        .on_hover_text("Choose from existing groups");
                if btn_resp.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(popup_id));
                }
                anchor_resp = Some(btn_resp);
            });
            if let Some(ref btn_resp) = anchor_resp {
                egui::popup_below_widget(
                    ui,
                    popup_id,
                    btn_resp,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(180.0);
                        let is_none = self.contact_draft.group.trim().is_empty();
                        if ui
                            .selectable_label(is_none, "— No Group (Other) —")
                            .clicked()
                        {
                            self.contact_draft.group.clear();
                            ui.memory_mut(|m| m.close_popup());
                        }
                        ui.separator();
                        for grp in existing_groups {
                            let is_sel = self.contact_draft.group.trim().eq_ignore_ascii_case(grp);
                            if ui
                                .selectable_label(is_sel, truncate_with_dots(grp, 32))
                                .clicked()
                            {
                                self.contact_draft.group = grp.clone();
                                ui.memory_mut(|m| m.close_popup());
                            }
                        }
                    },
                );
            }
        }

        if !snap.accounts.is_empty() {
            if self.contact_draft.blf_enabled
                && self
                    .contact_draft
                    .preferred_account
                    .as_ref()
                    .is_none_or(|id| !snap.accounts.iter().any(|a| &a.profile.id == id))
            {
                self.contact_draft.preferred_account = default_concrete_account_id(snap);
            }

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
                        if !self.contact_draft.blf_enabled {
                            ui.selectable_value(
                                &mut self.contact_draft.preferred_account,
                                None,
                                "Default Outbound Line",
                            );
                        }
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

        let prev_blf = self.contact_draft.blf_enabled;
        let blf_help_active = matches!(self.active_popover, Some(ActivePopover::ContactBlfHelp(_)));
        let blf_help_clicked = render_blf_selector_with_help(
            ui,
            &pal,
            blf_help_active,
            &mut self.contact_draft.blf_enabled,
        );
        if !prev_blf
            && self.contact_draft.blf_enabled
            && self.contact_draft.preferred_account.is_none()
        {
            self.contact_draft.preferred_account = default_concrete_account_id(snap);
        }
        if let Some(btn_rect) = blf_help_clicked {
            if blf_help_active {
                self.active_popover = None;
            } else {
                self.active_popover = Some(ActivePopover::ContactBlfHelp(btn_rect));
            }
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
                let trimmed_group = self.contact_draft.group.trim();
                let group = if trimmed_group.is_empty() {
                    None
                } else {
                    Some(
                        trimmed_group
                            .chars()
                            .take(MAX_CONTACT_GROUP_CHARS)
                            .collect::<String>(),
                    )
                };
                let other_blf_exists = snap.contacts.iter().any(|c| c.blf_enabled && c.id != id);
                let any_blf_after = self.contact_draft.blf_enabled || other_blf_exists;
                let any_named_after = !existing_groups.is_empty() || group.is_some();
                let next_tab = if self.contact_draft.blf_enabled
                    && (group.is_none()
                        || matches!(self.selected_contact_group, Some(ContactGroupTab::Blf)))
                {
                    Some(ContactGroupTab::Blf)
                } else if let Some(ref g) = group {
                    Some(ContactGroupTab::Group(g.clone()))
                } else if any_blf_after || any_named_after {
                    Some(ContactGroupTab::Other)
                } else {
                    None
                };
                let saved_account = if self.contact_draft.blf_enabled
                    && self
                        .contact_draft
                        .preferred_account
                        .as_ref()
                        .is_none_or(|id| !snap.accounts.iter().any(|a| &a.profile.id == id))
                {
                    default_concrete_account_id(snap)
                } else {
                    self.contact_draft.preferred_account.clone()
                };
                let entry = ContactEntry {
                    id,
                    display_name: self.contact_draft.display_name.trim().to_string(),
                    target: self.contact_draft.target.trim().to_string(),
                    group,
                    preferred_account: saved_account,
                    notes: None,
                    blf_enabled: self.contact_draft.blf_enabled,
                    created_at_epoch_ms: now_ms(),
                };
                self.dispatch(UiCommand::UpsertContact { contact: entry });
                self.selected_contact_group = next_tab.clone();
                if next_tab.is_some() {
                    self.dispatch(UiCommand::SetLastContactGroup {
                        group: next_tab.as_ref().map(ContactGroupTab::to_pref_key),
                    });
                }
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

    pub(super) fn render_blf_help_popover(&mut self, ctx: &Context, anchor_rect: Rect) {
        let pal = self.palette;
        let bullets = [
            "SIP Line — Pins the contact to a specific PBX account (hides Default Line).",
            "Badges — Idle (green), Ringing (amber), Busy (red), Offline (gray), N/A (no hint or denied).",
            "Pickup — Shows a Pickup button while ringing (** prefix or SIP Replaces).",
        ];
        if help_popover(
            ctx,
            &pal,
            Id::new("contact-blf-help-popover"),
            anchor_rect,
            "Busy Lamp Field (BLF)",
            "Tracks an extension's live call status and adds a BLF group tab.",
            &bullets,
        ) {
            self.active_popover = None;
        }
    }
}

fn default_concrete_account_id(snap: &AppStateSnapshot) -> Option<AccountId> {
    snap.default_outbound_account
        .as_ref()
        .filter(|id| snap.accounts.iter().any(|a| &a.profile.id == *id))
        .cloned()
        .or_else(|| {
            snap.accounts
                .iter()
                .find(|a| a.profile.enabled)
                .map(|a| a.profile.id.clone())
        })
        .or_else(|| snap.accounts.first().map(|a| a.profile.id.clone()))
}

fn render_blf_selector_with_help(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    help_active: bool,
    current: &mut bool,
) -> Option<Rect> {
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
    lbl_ui.spacing_mut().item_spacing.x = 3.0;
    lbl_ui.add(
        egui::Label::new(
            RichText::new("BLF")
                .size(TOKENS.font_label)
                .color(pal.fg_muted),
        )
        .truncate(),
    );
    let help_clicked = lbl_ui
        .push_id("contact_blf_help_btn", |ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::CLICK);
            let resp = resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Click to learn how BLF & Call Pickup work");
            let hovered = resp.hovered();
            if help_active || hovered {
                let fill = if help_active {
                    pal.tinted_bg(pal.accent_yaru)
                } else {
                    pal.bg_subtle
                };
                ui.painter().circle_filled(rect.center(), 8.5, fill);
            }
            let col = if help_active || hovered {
                pal.accent_yaru
            } else {
                pal.fg_muted
            };
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                ph::QUESTION,
                FontId::proportional(TOKENS.font_label),
                col,
            );
            resp.clicked().then_some(rect)
        })
        .inner;

    let ctrl_left = row_rect.left() + label_w + 8.0;
    let track_rect = Rect::from_min_max(Pos2::new(ctrl_left, row_rect.top()), row_rect.max);
    let _ = paint_segmented_track(
        ui,
        pal,
        "contact_blf_monitor",
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        TOKENS.font_label,
        &[(false, "Off"), (true, "On")],
        current,
    );
    help_clicked
}

fn normalized_contact_group(contact: &ContactEntry) -> Option<&str> {
    contact
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Collects sorted (`A–Z`, case-insensitive) unique non-empty group names across all contacts.
fn collect_sorted_groups(contacts: &[ContactEntry]) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    for contact in contacts {
        if let Some(trimmed) = normalized_contact_group(contact) {
            if !groups.iter().any(|g| g.eq_ignore_ascii_case(trimmed)) {
                groups.push(trimmed.to_string());
            }
        }
    }
    groups.sort_by_key(|g| g.to_lowercase());
    groups
}

/// Builds the contact group switcher tabs, prepending a virtual `BLF` group tab whenever at least
/// one contact has `blf_enabled == true`.
fn build_contact_group_tabs(
    contacts: &[ContactEntry],
    existing_groups: &[String],
    has_ungrouped: bool,
) -> Vec<(ContactGroupTab, String)> {
    let has_blf = contacts.iter().any(|c| c.blf_enabled);
    if !has_blf && existing_groups.is_empty() {
        return Vec::new();
    }
    let mut tabs = Vec::with_capacity(existing_groups.len() + 2);
    if has_blf {
        tabs.push((ContactGroupTab::Blf, "BLF".to_string()));
    }
    for g in existing_groups {
        tabs.push((ContactGroupTab::Group(g.clone()), truncate_with_dots(g, 24)));
    }
    let show_other = if existing_groups.is_empty() {
        contacts.iter().any(|c| !c.blf_enabled)
    } else {
        has_ungrouped
    };
    if show_other {
        tabs.push((ContactGroupTab::Other, "Other".to_string()));
    }
    tabs
}

fn filter_contacts_by_group(
    contacts: &[ContactEntry],
    tab: &ContactGroupTab,
    has_named_groups: bool,
) -> Vec<ContactEntry> {
    match tab {
        ContactGroupTab::Blf => contacts.iter().filter(|c| c.blf_enabled).cloned().collect(),
        ContactGroupTab::Group(grp) => contacts
            .iter()
            .filter(|c| normalized_contact_group(c).is_some_and(|cg| cg.eq_ignore_ascii_case(grp)))
            .cloned()
            .collect(),
        ContactGroupTab::Other => contacts
            .iter()
            .filter(|c| {
                if has_named_groups {
                    normalized_contact_group(c).is_none()
                } else {
                    !c.blf_enabled
                }
            })
            .cloned()
            .collect(),
    }
}

/// Renders a directory contact row, displaying optional live BLF status badge beside the name
/// and the effective `SIP Line` inline after the number/URI (or on a third line when narrow).
#[allow(clippy::too_many_arguments)]
fn render_contact_directory_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    contact_id_key: &str,
    display_name: &str,
    target: &str,
    line_binding: Option<(&str, bool)>,
    blf_summary: Option<&ContactBlfSummary>,
    actions_width: f32,
    actions_slot: impl FnOnce(&mut Ui),
) {
    if line_binding.is_none() && blf_summary.is_none() {
        list_row(
            ui,
            pal,
            &truncate_with_dots(display_name, 30),
            &truncate_with_dots(target, 38),
            true,
            actions_width,
            actions_slot,
        );
        return;
    }

    let line_display = line_binding.map(|(lbl, is_custom)| {
        let col = if is_custom {
            pal.accent_yaru
        } else {
            pal.fg_subtle()
        };
        let short = truncate_with_dots(lbl, 22);
        (short, col)
    });

    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - actions_width).max(80.0);
        let target_str = truncate_with_dots(target, 36);
        let inline_suffix = line_display
            .as_ref()
            .map(|(short, _)| format!(" · {short}"))
            .unwrap_or_default();

        let fits_inline = if let Some((_, line_col)) = line_display {
            let target_w = ui.fonts(|f| {
                f.layout_no_wrap(
                    target_str.clone(),
                    FontId::monospace(TOKENS.font_sub),
                    pal.fg_muted,
                )
                .size()
                .x
            });
            let suffix_w = ui.fonts(|f| {
                f.layout_no_wrap(
                    inline_suffix.clone(),
                    FontId::proportional(TOKENS.font_tiny),
                    line_col,
                )
                .size()
                .x
            });
            (target_w + suffix_w + 2.0) <= text_w
        } else {
            true
        };

        let row_h = if fits_inline {
            TOKENS.list_row_height
        } else {
            56.0
        };

        ui.allocate_ui_with_layout(
            Vec2::new(text_w, row_h),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 1.5;

                if let Some(blf) = blf_summary {
                    let (dot_color, badge_label, tip) = match blf.status {
                        ContactBlfStatus::Idle => (
                            pal.green_online,
                            "Idle",
                            "BLF: Idle (registered & available)".to_string(),
                        ),
                        ContactBlfStatus::Ringing => {
                            let msg = match blf.remote_party.as_deref() {
                                Some(rp) => format!("BLF: Ringing — From {rp}"),
                                None => "BLF: Ringing — Incoming call".to_string(),
                            };
                            (pal.amber_warn, "Ringing", msg)
                        }
                        ContactBlfStatus::Busy => {
                            let msg = if let Some(rp) = blf.remote_party.as_deref() {
                                format!("BLF: Busy — In call with {rp}")
                            } else if let Some(n) = blf.note.as_deref() {
                                format!("BLF: Busy — {n}")
                            } else {
                                "BLF: Busy (in call)".to_string()
                            };
                            (pal.red_danger, "Busy", msg)
                        }
                        ContactBlfStatus::Offline => {
                            let msg = match blf.note.as_deref() {
                                Some(n) => format!("BLF: Offline ({n})"),
                                None => "BLF: Offline (waiting for PBX status)".to_string(),
                            };
                            (pal.fg_muted, "Offline", msg)
                        }
                        ContactBlfStatus::Unavailable => {
                            let msg = match blf.note.as_deref() {
                                Some(n) => {
                                    format!("BLF: N/A — Not permitted or no hint on PBX ({n})")
                                }
                                None => "BLF: N/A — Not permitted or no hint on PBX".to_string(),
                            };
                            (pal.fg_muted, "N/A", msg)
                        }
                    };

                    let line1_h = 20.0;
                    let (raw_l1_rect, _) =
                        ui.allocate_exact_size(Vec2::new(text_w, line1_h), Sense::hover());
                    let ppp = ui.painter().pixels_per_point();
                    let l1_rect = raw_l1_rect.round_to_pixels(ppp);
                    let cy = l1_rect.center().y;
                    let painter = ui.painter().with_clip_rect(l1_rect);

                    let badge_galley = ui.fonts(|f| {
                        f.layout_no_wrap(
                            badge_label.to_string(),
                            FontId::proportional(TOKENS.font_micro),
                            dot_color,
                        )
                    });
                    let bw = badge_galley.size().x + 20.0;
                    let max_title_w = (l1_rect.width() - bw - 6.0).max(28.0);
                    let title_galley = fit_galley_with_dots(
                        ui,
                        display_name,
                        FontId::proportional(TOKENS.font_body),
                        pal.fg_primary,
                        max_title_w,
                    );
                    let title_pos = Pos2::new(l1_rect.left(), cy - title_galley.size().y * 0.5);
                    let title_w = title_galley.size().x;
                    painter.galley(title_pos, title_galley, pal.fg_primary);

                    let bh = 17.0;
                    let bx = (l1_rect.left() + title_w + 6.0).min(l1_rect.right() - bw);
                    let badge_rect =
                        Rect::from_min_size(Pos2::new(bx, cy - bh * 0.5), Vec2::new(bw, bh))
                            .round_to_pixels(ppp);
                    let (bg, border) = pal.tinted_pair(dot_color);
                    painter.rect(
                        badge_rect,
                        CornerRadius::same(TOKENS.radius_sm),
                        bg,
                        Stroke::new(1.0_f32, border),
                        StrokeKind::Inside,
                    );
                    let dot_center = Pos2::new(badge_rect.left() + 8.0, badge_rect.center().y);
                    if blf.status == ContactBlfStatus::Unavailable {
                        painter.circle_stroke(dot_center, 2.6, Stroke::new(1.1_f32, dot_color));
                    } else {
                        let dot_r = if blf.status == ContactBlfStatus::Ringing {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(120));
                            let t = ui.input(|i| i.time);
                            2.8 + 0.7 * ((t * 6.0).sin() as f32 * 0.5 + 0.5)
                        } else {
                            2.9
                        };
                        painter.circle_filled(dot_center, dot_r, dot_color);
                    }
                    painter.galley(
                        Pos2::new(
                            badge_rect.left() + 14.0,
                            badge_rect.center().y - badge_galley.size().y * 0.5,
                        ),
                        badge_galley,
                        dot_color,
                    );
                    let _ = ui
                        .interact(
                            badge_rect,
                            ui.id().with(("blf_badge", contact_id_key)),
                            Sense::hover(),
                        )
                        .on_hover_text(tip);
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_with_dots(display_name, 30))
                                .color(pal.fg_primary)
                                .strong(),
                        )
                        .truncate(),
                    );
                }

                if let Some((ref short_line, line_col)) = line_display {
                    if fits_inline {
                        let (sub_rect, _) =
                            ui.allocate_exact_size(Vec2::new(text_w, 17.0), Sense::hover());
                        let cy = sub_rect.center().y;
                        let painter = ui.painter().with_clip_rect(sub_rect);
                        let t_galley = ui.fonts(|f| {
                            f.layout_no_wrap(
                                target_str,
                                FontId::monospace(TOKENS.font_sub),
                                pal.fg_muted,
                            )
                        });
                        let tx = sub_rect.left();
                        let tw = t_galley.size().x;
                        painter.galley(
                            Pos2::new(tx, cy - t_galley.size().y * 0.5),
                            t_galley,
                            pal.fg_muted,
                        );
                        painter.text(
                            Pos2::new(tx + tw, cy),
                            Align2::LEFT_CENTER,
                            inline_suffix,
                            FontId::proportional(TOKENS.font_tiny),
                            line_col,
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(target_str)
                                    .monospace()
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(short_line)
                                    .size(TOKENS.font_tiny)
                                    .color(line_col),
                            )
                            .truncate(),
                        );
                    }
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new(target_str)
                                .monospace()
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        )
                        .truncate(),
                    );
                }
            },
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
            actions_slot(ui);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bmphone_core::ContactId;

    fn mk_contact(id: &str, name: &str, group: Option<&str>, blf: bool) -> ContactEntry {
        ContactEntry {
            id: ContactId::new(id).expect("id"),
            display_name: name.to_string(),
            target: id.to_string(),
            group: group.map(str::to_owned),
            preferred_account: None,
            notes: None,
            blf_enabled: blf,
            created_at_epoch_ms: 1,
        }
    }

    #[test]
    fn blf_group_tab_appears_automatically_when_any_contact_has_blf() {
        let no_blf_no_groups = vec![mk_contact("1001", "Alice", None, false)];
        assert!(build_contact_group_tabs(&no_blf_no_groups, &[], true).is_empty());

        let one_blf_plus_regular = vec![
            mk_contact("1001", "Alice", None, false),
            mk_contact("1002", "Bob", None, true),
        ];
        let tabs = build_contact_group_tabs(&one_blf_plus_regular, &[], true);
        assert_eq!(
            tabs,
            vec![
                (ContactGroupTab::Blf, "BLF".to_string()),
                (ContactGroupTab::Other, "Other".to_string()),
            ]
        );
        assert_eq!(
            filter_contacts_by_group(&one_blf_plus_regular, &ContactGroupTab::Blf, false).len(),
            1
        );
        assert_eq!(
            filter_contacts_by_group(&one_blf_plus_regular, &ContactGroupTab::Other, false)[0]
                .display_name,
            "Alice"
        );

        let all_blf_no_groups = vec![mk_contact("1002", "Bob", None, true)];
        assert_eq!(
            build_contact_group_tabs(&all_blf_no_groups, &[], true),
            vec![(ContactGroupTab::Blf, "BLF".to_string())]
        );

        let with_named_group = vec![
            mk_contact("1002", "Bob", Some("Support"), true),
            mk_contact("1003", "Carol", None, false),
        ];
        let groups = collect_sorted_groups(&with_named_group);
        assert_eq!(
            build_contact_group_tabs(&with_named_group, &groups, true),
            vec![
                (ContactGroupTab::Blf, "BLF".to_string()),
                (
                    ContactGroupTab::Group("Support".to_string()),
                    "Support".to_string()
                ),
                (ContactGroupTab::Other, "Other".to_string()),
            ]
        );
    }
}
