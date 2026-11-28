//! MODULE_CONTRACT: `Settings -> Logs` redacted diagnostic log viewer, level filter (`INFO+ | WARN+ | ERROR`), clipboard export, Black-Box JSON export, and developer-only 5-WAV AEC Call Dump controls.
//! INVARIANTS: `#![forbid(unsafe_code)]`; top-down `ScrollArea` layout reserves measured footer height so bottom dev/export controls stay anchored above the bottom nav bar without overlapping the log card.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering over zero-copy `Arc<[LogEntry]>` snapshots.

use bmphone_core::{AppStateSnapshot, LogLevel, UiCommand};
use egui::{Align, Context, Layout, RichText, ScrollArea, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, inline_pill_selector, outline_pill_button, outline_pill_sized,
    segmented_tabs_compact, solid_button, ToastKind, COMPACT_SEGMENTED_HEIGHT,
};
use crate::theme::TOKENS;
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_settings_logs(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
        let pal = self.palette;
        let prev_level = self.log_level_filter;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 166.0).clamp(150.0, 214.0);
            segmented_tabs_compact(
                ui,
                &pal,
                "log_level_tabs",
                seg_w,
                &[
                    (LogLevel::Info, "INFO+"),
                    (LogLevel::Warn, "WARN+"),
                    (LogLevel::Error, "ERROR"),
                ],
                &mut self.log_level_filter,
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} Clear", ph::TRASH),
                    false,
                    Vec2::new(76.0, COMPACT_SEGMENTED_HEIGHT),
                    TOKENS.font_sub,
                )
                .clicked()
                {
                    self.dispatch(UiCommand::ClearLogs);
                }
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} Copy", ph::COPY),
                    false,
                    Vec2::new(74.0, COMPACT_SEGMENTED_HEIGHT),
                    TOKENS.font_sub,
                )
                .clicked()
                {
                    let txt = self
                        .controller
                        .log_buffer()
                        .export_text(self.log_level_filter);
                    ctx.copy_text(txt);
                    self.push_toast(
                        ToastKind::Success,
                        "Copied redacted logs to clipboard",
                        None,
                    );
                }
            });
        });

        if self.log_level_filter != prev_level {
            self.dispatch(UiCommand::SetLogFilterLevel {
                level: self.log_level_filter,
            });
        }

        ui.add_space(TOKENS.section_gap.min(8.0));
        let avail_h = ui.available_height();
        let item_gap = ui.spacing().item_spacing.y;
        let has_dump = crate::IS_DEV_MODE;
        let has_export = snap.last_black_box_call.is_some();
        let has_footer = has_dump || has_export;
        let footer_id = ui.id().with(("logs_footer_h", has_dump, has_export));
        let est_footer_h =
            (if has_dump { 142.0 } else { 0.0 }) + (if has_export { 44.0 } else { 0.0 });
        let measured_footer_h = if has_footer {
            ui.ctx()
                .data(|d| d.get_temp::<f32>(footer_id))
                .unwrap_or(est_footer_h)
        } else {
            0.0
        };
        let log_card_chrome = f32::from(TOKENS.card_margin) * 2.0 + 4.0;
        let gap_to_footer = if has_footer {
            (TOKENS.section_gap - item_gap).max(0.0)
        } else {
            0.0
        };
        let footer_reserve = if has_footer {
            measured_footer_h + gap_to_footer + item_gap * 2.0
        } else {
            0.0
        };
        let log_scroll_h = (avail_h - footer_reserve - log_card_chrome - 4.0).max(72.0);

        ScrollArea::vertical()
            .id_salt("logs-page-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("logs-scroll")
                        .max_height(log_scroll_h)
                        .min_scrolled_height(log_scroll_h)
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if snap.logs.is_empty() {
                                ui.label(
                                    RichText::new("No log entries at selected level.")
                                        .monospace()
                                        .size(TOKENS.font_sub)
                                        .color(pal.fg_muted),
                                );
                            } else {
                                for entry in snap.logs.iter() {
                                    let col = match entry.level {
                                        LogLevel::Info => pal.fg_primary,
                                        LogLevel::Warn => pal.amber_warn,
                                        LogLevel::Error => pal.red_danger,
                                    };
                                    ui.label(
                                        RichText::new(entry.format_line())
                                            .monospace()
                                            .size(TOKENS.font_sub)
                                            .color(col),
                                    );
                                }
                            }
                        });
                });

                if has_footer {
                    ui.add_space(gap_to_footer);
                    let footer_resp = ui.vertical(|ui| {
                        if crate::IS_DEV_MODE {
                            card_frame(&pal).show(ui, |ui| {
                                let mut auto_dump = snap.aec_dump.auto_record_calls;
                                let prev_auto = auto_dump;
                                inline_pill_selector(
                                    ui,
                                    &pal,
                                    "aec_dump_auto_calls",
                                    "AEC Call Dump",
                                    &[(false, "Manual"), (true, "Auto")],
                                    &mut auto_dump,
                                );
                                if auto_dump != prev_auto {
                                    self.dispatch(UiCommand::SetAecDumpAuto { enabled: auto_dump });
                                }

                                ui.add_space(4.0);
                                if snap.aec_dump.is_recording {
                                    let secs = snap.aec_dump.recorded_ms / 1_000;
                                    let tenths = (snap.aec_dump.recorded_ms % 1_000) / 100;
                                    if solid_button(
                                        ui,
                                        &format!(
                                            "{}  Stop & Save 5-WAV Stack ({secs}.{tenths}s)",
                                            ph::STOP_CIRCLE
                                        ),
                                        pal.red_danger,
                                        34.0,
                                    )
                                    .clicked()
                                    {
                                        self.dispatch(UiCommand::StopAecDump);
                                    }
                                } else if outline_pill_button(
                                    ui,
                                    &pal,
                                    &format!("{}  Start New 5-WAV AEC Dump", ph::RECORD),
                                    false,
                                    34.0,
                                )
                                .clicked()
                                {
                                    self.dispatch(UiCommand::StartAecDump);
                                }

                                let status_note = if let Some(ref folder) =
                                    snap.aec_dump.last_saved_folder
                                {
                                    format!(
                                        "Saved {} · {}/{folder}",
                                        snap.aec_dump.saved_count, snap.aec_dump.base_dir_display
                                    )
                                } else {
                                    format!(
                                        "Output: {}/<date>_dump-NNN/ (5 WAV + meta.json)",
                                        snap.aec_dump.base_dir_display
                                    )
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status_note)
                                            .monospace()
                                            .size(TOKENS.font_tiny)
                                            .color(pal.fg_muted),
                                    )
                                    .truncate(),
                                );
                            });
                        }

                        if let Some((acc_id, call_id)) = snap.last_black_box_call.clone() {
                            if crate::IS_DEV_MODE {
                                ui.add_space(TOKENS.section_gap);
                            }
                            if outline_pill_button(
                                ui,
                                &pal,
                                &format!("{}  Export Call Black-Box JSON", ph::DOWNLOAD_SIMPLE),
                                false,
                                34.0,
                            )
                            .clicked()
                            {
                                self.dispatch(UiCommand::ExportCallBlackBox {
                                    account_id: acc_id,
                                    call_id,
                                });
                            }
                        }
                    });

                    let actual_footer_h = footer_resp.response.rect.height();
                    if (actual_footer_h - measured_footer_h).abs() > 0.5 {
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(footer_id, actual_footer_h));
                        ui.ctx().request_repaint();
                    }
                }
            });
    }
}
