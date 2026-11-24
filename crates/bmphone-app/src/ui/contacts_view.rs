//! MODULE_CONTRACT: Contacts directory view (`render_contacts_tab`), horizontal scrollable group switcher, and compact contact create/edit form (`render_contact_editor_fields`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `list_row`, `empty_state_card`, `labeled_input_row`, `styled_input_clearable`, `outline_icon_button`, and `solid_button_sized` components; hides the group bar when zero groups exist, searches globally across all groups when query is non-empty, and wraps non-default `SIP Line` labels onto a third line when horizontal space is tight.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, AppStateSnapshot, ContactEntry, ContactId, StorageManager, UiCommand,
    MAX_CONTACT_GROUP_CHARS, MAX_DISPLAY_NAME_CHARS, MAX_SIP_TARGET_CHARS,
};
use egui::emath::GuiRounding as _;
use egui::{
    Align, Align2, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Pos2, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, compact_input_with, empty_state_card, labeled_control_row,
    labeled_input_row, lerp_color, list_row, outline_icon_button, outline_icon_button_enabled,
    outline_pill_button, solid_button, solid_button_sized, solid_button_sized_enabled,
    styled_input_clearable, tint_surface, ToastKind, COMPACT_INPUT_HEIGHT,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::{
    now_ms, BmphoneApp, ContactDraft, ContactGroupTab, PendingConfirm, PrimaryTab, SettingsSection,
};

impl BmphoneApp {
    pub(super) fn render_contacts_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let existing_groups = collect_sorted_groups(&snap.contacts);
        let has_ungrouped = snap
            .contacts
            .iter()
            .any(|c| c.group.as_deref().is_none_or(|cg| cg.trim().is_empty()));

        if existing_groups.is_empty() {
            self.selected_contact_group = None;
        } else {
            match &self.selected_contact_group {
                Some(ContactGroupTab::Group(sel_grp)) => {
                    if let Some(canonical) = existing_groups
                        .iter()
                        .find(|g| g.eq_ignore_ascii_case(sel_grp))
                    {
                        if canonical != sel_grp {
                            self.selected_contact_group =
                                Some(ContactGroupTab::Group(canonical.clone()));
                        }
                    } else {
                        self.selected_contact_group =
                            Some(ContactGroupTab::Group(existing_groups[0].clone()));
                    }
                }
                Some(ContactGroupTab::Other) => {
                    if !has_ungrouped {
                        self.selected_contact_group =
                            Some(ContactGroupTab::Group(existing_groups[0].clone()));
                    }
                }
                None => {
                    self.selected_contact_group =
                        Some(ContactGroupTab::Group(existing_groups[0].clone()));
                }
            }
        }

        let is_searching = !self.search_or_uri.trim().is_empty();
        let filtered: Vec<ContactEntry> = if is_searching {
            // Item 21: Search globally across ALL contacts in all groups.
            StorageManager::search_contacts(&snap.contacts, &self.search_or_uri)
        } else if let Some(ref active_tab) = self.selected_contact_group {
            filter_contacts_by_group(&snap.contacts, active_tab)
        } else {
            snap.contacts.clone()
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
                        Some(ContactGroupTab::Other) | None => String::new(),
                    };
                    self.contact_draft = ContactDraft {
                        editing_id: None,
                        target: self.search_or_uri.trim().to_string(),
                        group: default_group,
                        preferred_account: snap.default_outbound_account.clone(),
                        ..Default::default()
                    };
                    self.contact_form_open = true;
                }
            }
        });

        // Items 18 & 22: Horizontally scrollable group switcher (`<Groups A–Z> [| Other]`),
        // completely hidden when zero groups exist.
        if !existing_groups.is_empty() {
            if let Some(ref mut active_tab) = self.selected_contact_group {
                ui.add_space(4.0);
                if render_scrollable_group_bar(
                    ui,
                    &pal,
                    &existing_groups,
                    has_ungrouped,
                    active_tab,
                    is_searching,
                ) && is_searching
                {
                    self.search_or_uri.clear();
                }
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
                    empty_state_card(
                        ui,
                        &pal,
                        "No contacts without a group",
                        Some("Ungrouped contacts appear here under Other."),
                        |_ui| {},
                    );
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

                        let non_default_line: Option<&str> = contact
                            .preferred_account
                            .as_ref()
                            .filter(|acc_id| {
                                Some(*acc_id) != snap.default_outbound_account.as_ref()
                            })
                            .map(|acc_id| {
                                snap.accounts
                                    .iter()
                                    .find(|a| &a.profile.id == acc_id)
                                    .map(|a| a.profile.label.as_str())
                                    .unwrap_or_else(|| acc_id.as_str())
                            });

                        render_contact_directory_row(
                            ui,
                            &pal,
                            &contact.display_name,
                            &contact.target,
                            non_default_line,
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
                                    group: contact.group.clone().unwrap_or_default(),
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
                                self.render_contact_editor_fields(ui, snap, &existing_groups);
                            },
                        );
                    }
                });
            });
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
                let next_tab = match &group {
                    Some(g) => Some(ContactGroupTab::Group(g.clone())),
                    None => Some(ContactGroupTab::Other),
                };
                let entry = ContactEntry {
                    id,
                    display_name: self.contact_draft.display_name.trim().to_string(),
                    target: self.contact_draft.target.trim().to_string(),
                    group,
                    preferred_account: self.contact_draft.preferred_account.clone(),
                    notes: None,
                    created_at_epoch_ms: now_ms(),
                };
                self.dispatch(UiCommand::UpsertContact { contact: entry });
                self.selected_contact_group = next_tab;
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

/// Collects sorted (`A–Z`, case-insensitive) unique non-empty group names across all contacts.
fn collect_sorted_groups(contacts: &[ContactEntry]) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    for contact in contacts {
        if let Some(ref grp) = contact.group {
            let trimmed = grp.trim();
            if !trimmed.is_empty() && !groups.iter().any(|g| g.eq_ignore_ascii_case(trimmed)) {
                groups.push(trimmed.to_string());
            }
        }
    }
    groups.sort_by_key(|g| g.to_lowercase());
    groups
}

fn filter_contacts_by_group(contacts: &[ContactEntry], tab: &ContactGroupTab) -> Vec<ContactEntry> {
    match tab {
        ContactGroupTab::Group(grp) => contacts
            .iter()
            .filter(|c| {
                c.group
                    .as_deref()
                    .is_some_and(|cg| cg.trim().eq_ignore_ascii_case(grp))
            })
            .cloned()
            .collect(),
        ContactGroupTab::Other => contacts
            .iter()
            .filter(|c| c.group.as_deref().is_none_or(|cg| cg.trim().is_empty()))
            .cloned()
            .collect(),
    }
}

/// Horizontally scrollable segmented group switcher (`<Groups A–Z> [| Other]`) supporting both
/// vertical mouse-wheel horizontal translation and pointer drag scrolling.
fn render_scrollable_group_bar(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    groups: &[String],
    has_ungrouped: bool,
    selected: &mut ContactGroupTab,
    dimmed_by_global_search: bool,
) -> bool {
    let mut clicked_any = false;
    let bar_alpha = if dimmed_by_global_search { 0.68 } else { 1.0 };

    ui.scope(|ui| {
        ui.multiply_opacity(bar_alpha);
        let frame_resp = Frame::new()
            .fill(pal.bg_subtle)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(CornerRadius::same(11))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                ui.set_width(avail_w);
                let wheel_y = ui.input(|i| {
                    if !i.modifiers.ctrl
                        && !i.modifiers.command
                        && i.smooth_scroll_delta.x.abs() < 0.5
                    {
                        i.smooth_scroll_delta.y
                    } else {
                        0.0
                    }
                });
                let bar_hovered = ui.rect_contains_pointer(ui.max_rect().expand(3.0));

                let mut tabs: Vec<(ContactGroupTab, String, f32)> =
                    Vec::with_capacity(groups.len() + usize::from(has_ungrouped));
                for grp in groups {
                    let lbl = truncate_with_dots(grp, 24);
                    let w = ui.fonts(|f| {
                        f.layout_no_wrap(lbl.clone(), FontId::proportional(13.0), pal.fg_primary)
                            .size()
                            .x
                    });
                    tabs.push((
                        ContactGroupTab::Group(grp.clone()),
                        lbl,
                        (w + 22.0).max(48.0),
                    ));
                }
                if has_ungrouped {
                    let lbl = "Other".to_string();
                    let w = ui.fonts(|f| {
                        f.layout_no_wrap(lbl.clone(), FontId::proportional(13.0), pal.fg_primary)
                            .size()
                            .x
                    });
                    tabs.push((ContactGroupTab::Other, lbl, (w + 22.0).max(48.0)));
                }

                let gap = 3.0_f32;
                ScrollArea::horizontal()
                    .id_salt("contacts-group-tabs-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if bar_hovered && wheel_y.abs() > 0.1 {
                            ui.scroll_with_delta(Vec2::new(wheel_y, 0.0));
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (idx, (tab_val, label, pill_w)) in tabs.into_iter().enumerate() {
                                let is_sel = !dimmed_by_global_search && *selected == tab_val;
                                let pill_h = 30.0;
                                let (raw_rect, _) = ui
                                    .allocate_exact_size(Vec2::new(pill_w, pill_h), Sense::hover());
                                let ppp = ui.painter().pixels_per_point();
                                let pill_rect = raw_rect.round_to_pixels(ppp);
                                let seg_id = ui.id().with(("grp_tab", idx));
                                let resp = ui
                                    .interact(pill_rect, seg_id, Sense::CLICK)
                                    .on_hover_cursor(CursorIcon::PointingHand);
                                let hover_t = ui
                                    .ctx()
                                    .animate_bool_responsive(seg_id.with("h"), resp.hovered());

                                if is_sel {
                                    ui.painter().rect(
                                        pill_rect,
                                        CornerRadius::same(8),
                                        pal.bg_card,
                                        Stroke::new(1.0_f32, pal.border),
                                        StrokeKind::Inside,
                                    );
                                } else if hover_t > 0.01 {
                                    let hover_fill =
                                        tint_surface(pal.bg_subtle, pal.bg_card, 0.65 * hover_t);
                                    ui.painter().rect_filled(
                                        pill_rect,
                                        CornerRadius::same(8),
                                        hover_fill,
                                    );
                                }

                                let text_col = if is_sel {
                                    pal.fg_primary
                                } else {
                                    lerp_color(pal.fg_muted, pal.fg_primary, hover_t)
                                };
                                ui.painter().text(
                                    pill_rect.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    FontId::proportional(13.0),
                                    text_col,
                                );

                                if resp.clicked() {
                                    *selected = tab_val;
                                    clicked_any = true;
                                }
                            }
                        });
                    });
            });
        let _ = frame_resp;
    });

    clicked_any
}

/// Renders a directory contact row, displaying any non-default `SIP Line` inline after the number/URI
/// when horizontal room permits, or cleanly wrapped onto a third line when narrow (`TODO.md` #17).
fn render_contact_directory_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    display_name: &str,
    target: &str,
    non_default_line: Option<&str>,
    actions_width: f32,
    actions_slot: impl FnOnce(&mut Ui),
) {
    let Some(line_lbl) = non_default_line else {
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
    };

    ui.horizontal(|ui| {
        let text_w = (ui.available_width() - actions_width).max(80.0);
        let short_line = truncate_with_dots(line_lbl, 22);
        let target_str = truncate_with_dots(target, 36);
        let inline_suffix = format!(" · {short_line}");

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
                FontId::proportional(11.5),
                pal.accent_yaru,
            )
            .size()
            .x
        });
        let fits_inline = (target_w + suffix_w + 2.0) <= text_w;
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
                ui.add(
                    egui::Label::new(
                        RichText::new(truncate_with_dots(display_name, 30))
                            .color(pal.fg_primary)
                            .strong(),
                    )
                    .truncate(),
                );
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
                        FontId::proportional(11.5),
                        pal.accent_yaru,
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
                            RichText::new(short_line).size(11.5).color(pal.accent_yaru),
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
