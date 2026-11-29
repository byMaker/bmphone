//! MODULE_CONTRACT: `Settings -> About` identity card, `AGPL-3.0-only` + commercial licensing notice, author/repository links, and collapsible third-party credits.
//! INVARIANTS: `#![forbid(unsafe_code)]`; opens external URLs exclusively via `egui::OpenUrl::new_tab`.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking operations.

use egui::{
    Align, Context, CornerRadius, CursorIcon, Frame, Layout, Margin, OpenUrl, RichText, ScrollArea,
    Sense, Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, outline_button_sized, outline_icon_button, section_header,
    ToastKind,
};
use crate::theme::{ControlSize, GnomeYaruPalette, TOKENS};
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_settings_about(&mut self, ui: &mut Ui, ctx: &Context) {
        let pal = self.palette;
        let version_badge = concat!("v", env!("CARGO_PKG_VERSION"));

        ScrollArea::vertical()
            .id_salt("settings-about-scroll")
            .show(ui, |ui| {
                // Hero App Identity Card (GNOME / Libadwaita About style)
                card_frame(&pal).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(6.0);
                        let logo_tex = self.about_logo_tex.get_or_insert_with(|| {
                            let side = 128usize;
                            let rgba = bmphone_core::render_app_squircle_rgba(side as u32);
                            let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
                            ctx.load_texture(
                                "bmphone-about-logo",
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        });
                        ui.image((logo_tex.id(), Vec2::splat(60.0)));
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("bmphone")
                                .size(TOKENS.font_heading)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(version_badge)
                                .monospace()
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Minimalist Linux Desktop SIP Softphone")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_primary),
                        );
                        ui.label(
                            RichText::new("Powered by bmsip · 100% Safe Rust · PipeWire / ALSA")
                                .size(TOKENS.font_tiny)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(4.0);
                    });
                });

                ui.add_space(TOKENS.section_gap);

                // Author & Project Links Card
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Author & Project",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );
                    ui.add_space(2.0);

                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::USER_CIRCLE,
                        "Author",
                        "Sergei Z. (byMaker)",
                        None,
                        None,
                    );
                    ui.separator();

                    let mut open_web = false;
                    let mut copy_web = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::GLOBE,
                        "Website",
                        "bymaker.com",
                        Some("Open https://bymaker.com"),
                        Some((&mut open_web, &mut copy_web)),
                    );
                    if open_web {
                        ctx.open_url(OpenUrl::new_tab("https://bymaker.com"));
                    } else if copy_web {
                        ctx.copy_text("https://bymaker.com".to_string());
                        self.push_toast(ToastKind::Success, "Copied website URL", None);
                    }
                    ui.separator();

                    let mut open_gh = false;
                    let mut copy_gh = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::GITHUB_LOGO,
                        "GitHub",
                        "github.com/byMaker/bmphone",
                        Some("Open https://github.com/byMaker/bmphone"),
                        Some((&mut open_gh, &mut copy_gh)),
                    );
                    if open_gh {
                        ctx.open_url(OpenUrl::new_tab("https://github.com/byMaker/bmphone"));
                    } else if copy_gh {
                        ctx.copy_text("https://github.com/byMaker/bmphone".to_string());
                        self.push_toast(ToastKind::Success, "Copied GitHub repository URL", None);
                    }
                    ui.separator();

                    let mut open_mail = false;
                    let mut copy_mail = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::ENVELOPE_SIMPLE,
                        "Contact",
                        "git@bymaker.com",
                        Some("Send email to git@bymaker.com"),
                        Some((&mut open_mail, &mut copy_mail)),
                    );
                    if open_mail {
                        ctx.open_url(OpenUrl::new_tab("mailto:git@bymaker.com"));
                    } else if copy_mail {
                        ctx.copy_text("git@bymaker.com".to_string());
                        self.push_toast(ToastKind::Success, "Copied git@bymaker.com", None);
                    }
                });

                ui.add_space(TOKENS.section_gap);

                // License & Commercial Terms Card
                card_frame(&pal).show(ui, |ui| {
                    section_header(ui, &pal, "License", TOKENS.font_body, 24.0, |ui| {
                        let (lic_bg, lic_border) = pal.tinted_pair(pal.green_online);
                        Frame::new()
                            .fill(lic_bg)
                            .stroke(Stroke::new(1.0_f32, lic_border))
                            .corner_radius(CornerRadius::same(TOKENS.radius_sm))
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("AGPL-3.0-only")
                                        .monospace()
                                        .size(TOKENS.font_micro)
                                        .color(pal.green_online)
                                        .strong(),
                                );
                            });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Copyright © 2026 Sergei Z. (byMaker)")
                            .size(TOKENS.font_sub)
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "This program is free software distributed under the GNU Affero General Public License v3.0 (AGPL-3.0-only), without any warranty.",
                        )
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Commercial Licensing: Dual-licensing for closed-source or proprietary integrations is available from the copyright holder at git@bymaker.com.",
                        )
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                    );
                });

                ui.add_space(TOKENS.section_gap);

                // Third-Party Open-Source Notices Card
                card_frame(&pal).show(ui, |ui| {
                    let toggle_lbl = if self.about_notices_open {
                        format!("{} Hide", ph::CARET_UP)
                    } else {
                        format!("{} Show", ph::CARET_DOWN)
                    };
                    let mut toggle_notices = false;
                    section_header(
                        ui,
                        &pal,
                        "Third-Party Credits",
                        TOKENS.font_body,
                        28.0,
                        |ui| {
                            if outline_button_sized(
                                ui,
                                &pal,
                                &toggle_lbl,
                                self.about_notices_open,
                                74.0,
                                ControlSize::Sm,
                            )
                            .clicked()
                            {
                                toggle_notices = true;
                            }
                        },
                    );
                    if toggle_notices {
                        self.about_notices_open = !self.about_notices_open;
                    }

                    animated_collapsible(
                        ui,
                        "about_third_party_notices",
                        self.about_notices_open,
                        |ui| {
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);
                            for (idx, (crate_name, license_tag, desc, url)) in [
                                (
                                    "bmsip",
                                    "AGPL-3.0-only",
                                    "byMaker Sans-I/O SIP, SDP, RTP/SRTP & audio core",
                                    "https://github.com/byMaker/bmsip",
                                ),
                                (
                                    "sonora",
                                    "BSD-3-Clause",
                                    "Pure-Rust WebRTC AudioProcessing (AEC3, AGC2 & NS)",
                                    "https://github.com/dignifiedquire/sonora",
                                ),
                                (
                                    "aec3",
                                    "MIT OR BSD-3-Clause",
                                    "Pure-Rust WebRTC AEC3 pipeline port",
                                    "https://github.com/RubyBit/aec3-rs",
                                ),
                                (
                                    "opus-pure",
                                    "MIT OR Apache-2.0",
                                    "Pure-Rust RFC 6716 Opus audio codec",
                                    "https://github.com/stephenberry/opus-pure",
                                ),
                                (
                                    "symphonia",
                                    "MPL-2.0",
                                    "Pure-Rust MP3, WAV, FLAC, OGG & M4A audio decoding",
                                    "https://github.com/pdeljanov/Symphonia",
                                ),
                                (
                                    "cpal",
                                    "Apache-2.0",
                                    "Cross-platform low-latency audio I/O",
                                    "https://github.com/RustAudio/cpal",
                                ),
                                (
                                    "rtrb",
                                    "MIT OR Apache-2.0",
                                    "Wait-free realtime SPSC ring buffer",
                                    "https://github.com/mgeier/rtrb",
                                ),
                                (
                                    "egui & eframe",
                                    "MIT OR Apache-2.0",
                                    "Immediate-mode Linux Wayland/X11 GUI",
                                    "https://github.com/emilk/egui",
                                ),
                                (
                                    "egui-phosphor",
                                    "MIT",
                                    "Phosphor icon set for egui",
                                    "https://github.com/amPerl/egui-phosphor",
                                ),
                                (
                                    "rustls",
                                    "Apache-2.0 / ISC / MIT",
                                    "Modern memory-safe TLS 1.2 & 1.3",
                                    "https://github.com/rustls/rustls",
                                ),
                                (
                                    "keyring",
                                    "MIT OR Apache-2.0",
                                    "Linux Secret Service / OS Keyring storage",
                                    "https://github.com/hwchen/keyring-rs",
                                ),
                                (
                                    "ksni",
                                    "Apache-2.0",
                                    "StatusNotifierItem D-Bus system tray",
                                    "https://github.com/iovxw/ksni",
                                ),
                                (
                                    "ctrlc",
                                    "MIT OR Apache-2.0",
                                    "Graceful POSIX SIGINT / SIGTERM signal handling",
                                    "https://github.com/Detegr/rust-ctrlc",
                                ),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                if idx > 0 {
                                    ui.add_space(2.0);
                                    ui.separator();
                                    ui.add_space(2.0);
                                }
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(crate_name)
                                            .monospace()
                                            .size(TOKENS.font_sub)
                                            .color(pal.fg_primary)
                                            .strong(),
                                    );
                                    ui.label(
                                        RichText::new(format!("({license_tag})"))
                                            .monospace()
                                            .size(TOKENS.font_tiny)
                                            .color(pal.accent_yaru),
                                    );
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if outline_icon_button(
                                                ui,
                                                &pal,
                                                ph::ARROW_SQUARE_OUT,
                                                26.0,
                                                false,
                                                false,
                                            )
                                            .on_hover_text(format!("Open {url}"))
                                            .clicked()
                                            {
                                                ctx.open_url(OpenUrl::new_tab(url));
                                            }
                                        },
                                    );
                                });
                                ui.label(
                                    RichText::new(desc)
                                        .size(TOKENS.font_tiny)
                                        .color(pal.fg_muted),
                                );
                                let short_url = url.strip_prefix("https://").unwrap_or(url);
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(short_url)
                                                .monospace()
                                                .size(TOKENS.font_tiny)
                                                .color(pal.accent_yaru)
                                                .underline(),
                                        )
                                        .sense(Sense::CLICK)
                                        .truncate(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(format!("Open {url}"))
                                    .clicked()
                                {
                                    ctx.open_url(OpenUrl::new_tab(url));
                                }
                                ui.add_space(2.0);
                            }
                        },
                    );
                });
            });
    }
}

fn render_about_kv_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    label: &str,
    value: &str,
    open_tip: Option<&str>,
    actions: Option<(&mut bool, &mut bool)>,
) {
    let reserve_w = if actions.is_some() { 66.0 } else { 4.0 };
    ui.horizontal(|ui| {
        let left_w = (ui.available_width() - reserve_w).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, 34.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(
                    RichText::new(icon)
                        .size(TOKENS.font_section)
                        .color(pal.fg_muted),
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(64.0, 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(label)
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                    },
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(value)
                            .size(TOKENS.font_sub)
                            .color(pal.fg_primary)
                            .strong(),
                    )
                    .truncate(),
                );
            },
        );
        if let Some((open_clicked, copy_clicked)) = actions {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if outline_icon_button(ui, pal, ph::COPY, 28.0, false, false)
                    .on_hover_text("Copy to clipboard")
                    .clicked()
                {
                    *copy_clicked = true;
                }
                if outline_icon_button(ui, pal, ph::ARROW_SQUARE_OUT, 28.0, false, false)
                    .on_hover_text(open_tip.unwrap_or("Open"))
                    .clicked()
                {
                    *open_clicked = true;
                }
            });
        }
    });
}
