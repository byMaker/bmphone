//! MODULE_CONTRACT: Virtualized recent call history view (`render_recents_tab`) displaying local dates/times, SIP line + codec metadata, `All`/`Missed` filtering, 1-click contact saving, and history clearing confirmation.
//! INVARIANTS: `#![forbid(unsafe_code)]`; viewport-virtualized via `ScrollArea::show_rows` so `10 000` call records render in `O(1)` time (`~10` visible rows per frame) with zero full-list clones.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bmphone_core::{
    format_call_timestamp_compact, format_call_timestamp_full, truncate_with_dots,
    AppStateSnapshot, CallDirectionRecord, CallHistoryEntry, CallOutcomeRecord, RecentsFilter,
    UiCommand,
};
use egui::{Align, Align2, FontId, Layout, Pos2, RichText, ScrollArea, Sense, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, empty_state_card, outline_icon_button, outline_pill_sized, segmented_tabs_compact,
    solid_button_sized, ToastKind, COMPACT_SEGMENTED_HEIGHT,
};
use crate::theme::TOKENS;
use crate::ui::{BmphoneApp, ContactDraft, PendingConfirm, PrimaryTab};

const RECENT_ROW_HEIGHT: f32 = 56.0;

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_call_duration(secs: u32) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        format!("{h}h {m:02}m")
    }
}

fn format_compact_outcome(entry: &CallHistoryEntry) -> String {
    let custom_reason = entry
        .end_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match &entry.outcome {
        CallOutcomeRecord::Answered => {
            let dur = format_call_duration(entry.duration_secs);
            let why = custom_reason.unwrap_or("Completed");
            format!("{dur} · {why}")
        }
        CallOutcomeRecord::Missed => custom_reason.unwrap_or("Missed").to_string(),
        CallOutcomeRecord::AnsweredElsewhere => {
            custom_reason.unwrap_or("Answered elsewhere").to_string()
        }
        CallOutcomeRecord::Declined => custom_reason.unwrap_or("Declined").to_string(),
        CallOutcomeRecord::Failed {
            status_code,
            reason,
        } => {
            if let Some(why) = custom_reason {
                return why.to_string();
            }
            match status_code {
                Some(487) => "Cancelled".to_string(),
                Some(code @ (486 | 600)) => format!("Busy ({code})"),
                Some(603) => "Declined (603)".to_string(),
                Some(408) => "No answer (408)".to_string(),
                Some(code @ (404 | 410 | 480 | 484 | 604)) => format!("Unavailable ({code})"),
                Some(code) => format!("Failed ({code})"),
                None if reason.eq_ignore_ascii_case("cancelled") => "Cancelled".to_string(),
                None => "Failed".to_string(),
            }
        }
    }
}

fn resolve_account_line_label<'a>(
    snap: &'a AppStateSnapshot,
    entry: &'a CallHistoryEntry,
) -> &'a str {
    if let Some(acc) = snap
        .accounts
        .iter()
        .find(|a| a.profile.id == entry.account_id)
    {
        return acc.profile.label.as_str();
    }
    let stored = entry.account_label.trim();
    if !stored.is_empty() {
        return stored;
    }
    entry.account_id.as_str()
}

impl BmphoneApp {
    fn sync_missed_index_cache(&mut self, recents: &Arc<[CallHistoryEntry]>) {
        let ptr = Arc::as_ptr(recents) as *const CallHistoryEntry as usize;
        let len_mixed = ptr ^ recents.len().rotate_left(17);
        if self.recents_missed_cache_ptr != len_mixed {
            self.recents_missed_cache_ptr = len_mixed;
            self.recents_missed_indices.clear();
            for (idx, r) in recents.iter().enumerate() {
                if r.outcome.is_missed() {
                    self.recents_missed_indices.push(idx);
                }
            }
        }
    }

    pub(super) fn render_recents_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let seg_w = 180.0_f32.min((ui.available_width() - 88.0).max(128.0));
            segmented_tabs_compact(
                ui,
                &pal,
                "recents_filter",
                seg_w,
                &[
                    (RecentsFilter::All, "All"),
                    (RecentsFilter::Missed, "Missed"),
                ],
                &mut self.recents_filter,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !snap.recents.is_empty()
                    && outline_pill_sized(
                        ui,
                        &pal,
                        &format!("{} Clear", ph::TRASH),
                        false,
                        Vec2::new(76.0, COMPACT_SEGMENTED_HEIGHT),
                        TOKENS.font_sub,
                    )
                    .clicked()
                {
                    self.active_popover = None;
                    self.confirm_modal = Some(PendingConfirm::ClearRecents {
                        count: snap.recents.len(),
                    });
                }
            });
        });

        ui.add_space(4.0);
        if self.recents_filter == RecentsFilter::Missed {
            self.sync_missed_index_cache(&snap.recents);
        }
        let visible_len = match self.recents_filter {
            RecentsFilter::All => snap.recents.len(),
            RecentsFilter::Missed => self.recents_missed_indices.len(),
        };

        if visible_len == 0 {
            ui.add_space(18.0);
            let empty_msg = match self.recents_filter {
                RecentsFilter::All => "No call history",
                RecentsFilter::Missed => "No missed calls",
            };
            empty_state_card(ui, &pal, empty_msg, None, |_| {});
            return;
        }

        let now_ms = current_epoch_ms();
        let mut pending_dial: Option<(Option<bmphone_core::AccountId>, String)> = None;
        let mut pending_save: Option<ContactDraft> = None;

        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .id_salt((
                "recents-scroll",
                self.recents_filter == RecentsFilter::Missed,
            ))
            .auto_shrink([false, false])
            .show_rows(ui, RECENT_ROW_HEIGHT, visible_len, |ui, row_range| {
                if row_range.is_empty() {
                    return;
                }
                card_frame(&pal).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let card_w = ui.available_width();
                    for vis_idx in row_range.clone() {
                        let real_idx = match self.recents_filter {
                            RecentsFilter::All => vis_idx,
                            RecentsFilter::Missed => {
                                match self.recents_missed_indices.get(vis_idx).copied() {
                                    Some(i) => i,
                                    None => continue,
                                }
                            }
                        };
                        let Some(item) = snap.recents.get(real_idx) else {
                            continue;
                        };

                        let (row_rect, _) = ui.allocate_exact_size(
                            Vec2::new(card_w, RECENT_ROW_HEIGHT),
                            Sense::hover(),
                        );
                        if vis_idx > row_range.start {
                            ui.painter().line_segment(
                                [
                                    Pos2::new(row_rect.left(), row_rect.top()),
                                    Pos2::new(row_rect.right(), row_rect.top()),
                                ],
                                Stroke::new(1.0_f32, pal.border),
                            );
                        }

                        let inbound = item.direction == CallDirectionRecord::Inbound;
                        let is_missed = item.outcome.is_missed();
                        let title = truncate_with_dots(
                            item.peer_display.as_deref().unwrap_or(&item.peer_target),
                            28,
                        );
                        let already_saved = snap
                            .contacts
                            .iter()
                            .any(|c| c.target.eq_ignore_ascii_case(&item.peer_target));

                        let when_str =
                            format_call_timestamp_compact(item.started_at_epoch_ms, now_ms);
                        let outcome_str = format_compact_outcome(item);
                        let meta_line = format!("{when_str} · {outcome_str}");

                        let line_label_raw = resolve_account_line_label(snap, item);
                        let line_label = truncate_with_dots(line_label_raw, 20);
                        let line_meta = match item.negotiated_codec.as_deref() {
                            Some(codec) if !codec.is_empty() => {
                                if item.srtp_active {
                                    format!("{line_label} · {codec} · SRTP")
                                } else {
                                    format!("{line_label} · {codec}")
                                }
                            }
                            _ => line_label.clone(),
                        };

                        let title_col = if is_missed {
                            pal.red_danger
                        } else {
                            pal.fg_primary
                        };
                        let actions_w = if already_saved { 76.0 } else { 114.0 };
                        let btn_h = TOKENS.row_btn_height;

                        // 1. Standalone call state & direction icon synchronized 1:1 with post-call modal states
                        let (dir_icon, dir_accent) = match &item.outcome {
                            CallOutcomeRecord::Answered => {
                                if inbound {
                                    (ph::PHONE_INCOMING, pal.blue_peer)
                                } else {
                                    (ph::PHONE_OUTGOING, pal.green_online)
                                }
                            }
                            CallOutcomeRecord::Missed => (ph::PHONE_INCOMING, pal.red_danger),
                            CallOutcomeRecord::AnsweredElsewhere => {
                                (ph::PHONE_INCOMING, pal.fg_muted)
                            }
                            CallOutcomeRecord::Declined => (ph::PHONE_X, pal.red_danger),
                            CallOutcomeRecord::Failed {
                                status_code,
                                reason,
                            } => {
                                let lower = reason.to_ascii_lowercase();
                                match status_code {
                                    Some(487) => (ph::PHONE_SLASH, pal.fg_muted),
                                    Some(486 | 600) => (ph::PROHIBIT, pal.amber_warn),
                                    Some(603) => (ph::PHONE_X, pal.red_danger),
                                    Some(408) => (ph::CLOCK, pal.amber_warn),
                                    Some(404 | 410 | 480 | 484 | 502..=504 | 604) => {
                                        (ph::PHONE_SLASH, pal.red_danger)
                                    }
                                    None if lower == "cancelled" => (ph::PHONE_SLASH, pal.fg_muted),
                                    None if lower.contains("no answer") => {
                                        (ph::CLOCK, pal.amber_warn)
                                    }
                                    _ => (ph::WARNING_CIRCLE, pal.red_danger),
                                }
                            }
                        };
                        ui.painter().text(
                            Pos2::new(row_rect.left() + 10.0, row_rect.center().y),
                            Align2::CENTER_CENTER,
                            dir_icon,
                            FontId::proportional(TOKENS.font_heading),
                            dir_accent,
                        );

                        // 2. Three-line metadata block (Caller, Date/Time + Outcome, SIP Line + Codec)
                        let text_left = row_rect.left() + 28.0;
                        let text_right = (row_rect.right() - actions_w - 6.0).max(text_left + 72.0);
                        let text_rect = egui::Rect::from_min_max(
                            Pos2::new(text_left, row_rect.top() + 4.0),
                            Pos2::new(text_right, row_rect.bottom() - 4.0),
                        );
                        let mut text_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(text_rect)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        text_ui.spacing_mut().item_spacing.y = 1.0;
                        text_ui.add(
                            egui::Label::new(
                                RichText::new(title)
                                    .size(TOKENS.font_label)
                                    .color(title_col)
                                    .strong(),
                            )
                            .truncate(),
                        );
                        text_ui.add(
                            egui::Label::new(
                                RichText::new(&meta_line)
                                    .size(TOKENS.font_tiny)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                        text_ui.add(
                            egui::Label::new(
                                RichText::new(&line_meta)
                                    .monospace()
                                    .size(TOKENS.font_tiny)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );

                        let hover_resp = ui.interact(
                            text_rect,
                            ui.make_persistent_id(("rec-tip", &item.id)),
                            Sense::hover(),
                        );
                        if hover_resp.hovered() {
                            let full_ts = format_call_timestamp_full(item.started_at_epoch_ms);
                            let dir_lbl = if inbound { "Inbound" } else { "Outbound" };
                            hover_resp.on_hover_text(format!(
                                "{full_ts}\n{dir_lbl}: {}\nResult: {outcome_str}\nLine: {line_label}",
                                item.peer_target
                            ));
                        }

                        // 3. Right-side action buttons (`+ Save` & `Call`)
                        let actions_rect = egui::Rect::from_min_max(
                            Pos2::new(row_rect.right() - actions_w, row_rect.top()),
                            row_rect.max,
                        );
                        let mut act_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(actions_rect)
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        act_ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
                        if solid_button_sized(
                            &mut act_ui,
                            &format!("{} Call", ph::PHONE),
                            pal.accent_yaru,
                            Vec2::new(72.0, btn_h),
                        )
                        .clicked()
                        {
                            let account_enabled = snap
                                .accounts
                                .iter()
                                .any(|a| a.profile.id == item.account_id && a.profile.enabled);
                            let dial_acc = if account_enabled {
                                Some(item.account_id.clone())
                            } else {
                                None
                            };
                            pending_dial = Some((dial_acc, item.peer_target.clone()));
                        }
                        if !already_saved
                            && outline_icon_button(
                                &mut act_ui,
                                &pal,
                                ph::USER_PLUS,
                                btn_h,
                                false,
                                false,
                            )
                            .on_hover_text("Save to Contacts")
                            .clicked()
                        {
                            pending_save = Some(ContactDraft {
                                editing_id: None,
                                display_name: item.peer_display.clone().unwrap_or_default(),
                                target: item.peer_target.clone(),
                                group: String::new(),
                                preferred_account: Some(item.account_id.clone()),
                                blf_enabled: false,
                            });
                        }
                    }
                });
            });

        if let Some((dial_acc, target)) = pending_dial {
            if snap.active_calls.len() >= 2 {
                self.push_toast(
                    ToastKind::Error,
                    "Maximum of 2 call lines reached",
                    Some("End or transfer one active call first".to_string()),
                );
            } else {
                self.dismiss_call_overlay = false;
                self.dispatch(UiCommand::Dial {
                    account_id: dial_acc,
                    target,
                });
            }
        } else if let Some(draft) = pending_save {
            self.contact_draft = draft;
            self.contact_form_open = true;
            self.tab = PrimaryTab::Contacts;
        }
    }
}
