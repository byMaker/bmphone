//! MODULE_CONTRACT: Single-line text & password inputs (`styled_input_clearable`, `labeled_input_row`, `labeled_password_row`), labeled form rows (`labeled_control_row`), and unity-detent gain sliders (`percentage_gain_slider`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; single-line inputs center text vertically via font row-height metrics and use layer-aware `.on_hover_cursor(CursorIcon::Text)`.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking operations.

use bmphone_core::{clamp_chars_in_place, MAX_SIP_TARGET_CHARS};
use egui::emath::GuiRounding as _;
use egui::epaint::RectShape;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, Margin, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::components::buttons::{control_radius, lerp_color, tint_surface};
use crate::components::icons::{paint_close_x, paint_lock_badge};
use crate::theme::{GnomeYaruPalette, TOKENS};

/// Standard left label column width in two-column form/setting rows.
pub const FORM_LABEL_WIDTH: f32 = 104.0;
/// Standard single-line form control height (`38 px`) matching Audio Settings controls & ComboBoxes.
pub const COMPACT_INPUT_HEIGHT: f32 = 38.0;

/// Phone/URI/search input field (`TOKENS.input_height` tall) with an inline `[×]` clear button when non-empty.
pub fn styled_input_clearable(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    hint: &str,
    monospace: bool,
    width: f32,
) -> Response {
    styled_input_clearable_max(ui, pal, value, hint, monospace, width, MAX_SIP_TARGET_CHARS)
}

/// Variant of [`styled_input_clearable`] with an explicit maximum character count.
pub fn styled_input_clearable_max(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    hint: &str,
    monospace: bool,
    width: f32,
    max_chars: usize,
) -> Response {
    styled_input_custom(
        ui,
        pal,
        value,
        hint,
        hint,
        false,
        monospace,
        false,
        true,
        max_chars,
        width,
        TOKENS.input_height,
    )
}

/// Compact labeled form row (`label` on the left, arbitrary `COMPACT_INPUT_HEIGHT` control on the right)
/// whose control column aligns to the exact same X-origin and width as [`labeled_input_row`] and [`crate::components::inline_pill_selector`].
pub fn labeled_control_row<R>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    enabled: bool,
    add_control: impl FnOnce(&mut Ui, f32) -> R,
) -> R {
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let label_w = FORM_LABEL_WIDTH.min((total_w * 0.38).max(68.0));
    let ctrl_w = (total_w - label_w - 8.0).max(68.0);
    let lbl_col = if enabled {
        pal.fg_muted
    } else {
        pal.fg_disabled()
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(label_w, row_h), Sense::hover());
        ui.painter().text(
            Pos2::new(lbl_rect.left(), lbl_rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(TOKENS.font_label),
            lbl_col,
        );
        ui.spacing_mut().interact_size.y = row_h;
        ui.add_enabled_ui(enabled, |ui| add_control(ui, ctrl_w))
            .inner
    })
    .inner
}

/// Compact labeled form input row (`label` on the left, `COMPACT_INPUT_HEIGHT` input box on the right).
#[allow(clippy::too_many_arguments)]
pub fn labeled_input_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    value: &mut String,
    hint: &str,
    password: bool,
    trailing_lock: bool,
    clearable: bool,
    max_chars: usize,
) -> Response {
    labeled_control_row(ui, pal, label, true, |ui, ctrl_w| {
        styled_input_custom(
            ui,
            pal,
            value,
            id_salt,
            hint,
            password,
            false,
            trailing_lock,
            clearable,
            max_chars,
            ctrl_w,
            COMPACT_INPUT_HEIGHT,
        )
    })
}

/// Compact labeled password row visualizing whether a SIP secret is already saved in OS Keyring.
#[allow(clippy::too_many_arguments)]
pub fn labeled_password_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    value: &mut String,
    has_saved_password: bool,
    is_editing_existing: bool,
    max_chars: usize,
) -> Response {
    let (hint, hint_color, idle_border_tint, lock_color, tip, clear_tip) = if !value.is_empty() {
        let clear_tip = if has_saved_password {
            "Clear typed replacement (keep saved password)"
        } else {
            "Clear password"
        };
        (
            "",
            pal.fg_muted,
            None,
            None,
            "Type new SIP password",
            clear_tip,
        )
    } else if has_saved_password {
        (
            "••••••••  Saved (type to change)",
            tint_surface(pal.fg_muted, pal.green_online, 0.55),
            Some(tint_surface(pal.border, pal.green_online, 0.35)),
            Some(pal.green_online),
            "A SIP password is saved in OS Keyring. Leave blank to keep it, or type a new one to replace it.",
            "Clear",
        )
    } else if is_editing_existing {
        (
            "Not set — enter password",
            tint_surface(pal.fg_muted, pal.amber_warn, 0.62),
            Some(tint_surface(pal.border, pal.amber_warn, 0.30)),
            Some(pal.amber_warn),
            "No SIP password is stored in OS Keyring for this account yet.",
            "Clear",
        )
    } else {
        (
            "Enter password (OS Keyring)",
            pal.fg_muted,
            None,
            Some(pal.fg_muted),
            "Stored securely in OS Keyring.",
            "Clear",
        )
    };

    labeled_control_row(ui, pal, label, true, |ui, ctrl_w| {
        let style = InputBoxStyle {
            hint_color,
            idle_border_tint,
            lock_color,
            allow_clear_password: true,
            clear_hover_text: clear_tip,
        };
        let resp = styled_input_custom_with_style(
            ui,
            pal,
            value,
            id_salt,
            hint,
            true,
            false,
            lock_color.is_some(),
            true,
            max_chars,
            ctrl_w,
            COMPACT_INPUT_HEIGHT,
            style,
        );
        if value.is_empty() {
            resp.on_hover_text(tip)
        } else {
            resp
        }
    })
}

/// Compact standalone input box (`COMPACT_INPUT_HEIGHT` tall) for custom multi-input rows (e.g. `Registrar Host : Port`).
#[allow(clippy::too_many_arguments)]
pub fn compact_input_with(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    value: &mut String,
    hint: &str,
    monospace: bool,
    clearable: bool,
    max_chars: usize,
    width: f32,
) -> Response {
    styled_input_custom(
        ui,
        pal,
        value,
        id_salt,
        hint,
        false,
        monospace,
        false,
        clearable,
        max_chars,
        width,
        COMPACT_INPUT_HEIGHT,
    )
}

#[derive(Clone, Copy)]
struct InputBoxStyle {
    hint_color: Color32,
    idle_border_tint: Option<Color32>,
    lock_color: Option<Color32>,
    allow_clear_password: bool,
    clear_hover_text: &'static str,
}

#[allow(clippy::too_many_arguments)]
fn styled_input_custom(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    id_salt: &str,
    hint: &str,
    password: bool,
    monospace: bool,
    trailing_lock: bool,
    clearable: bool,
    max_chars: usize,
    width: f32,
    height: f32,
) -> Response {
    let style = InputBoxStyle {
        hint_color: pal.fg_muted,
        idle_border_tint: None,
        lock_color: trailing_lock.then_some(pal.fg_muted),
        allow_clear_password: false,
        clear_hover_text: "Clear",
    };
    styled_input_custom_with_style(
        ui,
        pal,
        value,
        id_salt,
        hint,
        password,
        monospace,
        trailing_lock,
        clearable,
        max_chars,
        width,
        height,
        style,
    )
}

#[allow(clippy::too_many_arguments)]
fn styled_input_custom_with_style(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    value: &mut String,
    id_salt: &str,
    hint: &str,
    password: bool,
    monospace: bool,
    trailing_lock: bool,
    clearable: bool,
    max_chars: usize,
    width: f32,
    height: f32,
    box_style: InputBoxStyle,
) -> Response {
    let cap = max_chars.max(1);
    clamp_chars_in_place(value, cap);
    let edit_id: Id = ui.make_persistent_id(("bmphone_input", id_salt));
    let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));
    let ppp = ui.painter().pixels_per_point();
    let h = height;

    let (raw_outer_rect, _) = ui.allocate_exact_size(Vec2::new(width.max(44.0), h), Sense::hover());
    let outer_rect = raw_outer_rect.round_to_pixels(ppp);
    let show_clear =
        clearable && (!password || box_style.allow_clear_password) && !value.is_empty();
    let icon_inset_x = (h * 0.5).clamp(17.0, 21.0);
    let clear_hit_w = if show_clear { icon_inset_x + 11.0 } else { 0.0 };
    let bg_hit_rect = Rect::from_min_max(
        outer_rect.min,
        Pos2::new(
            (outer_rect.right() - clear_hit_w).max(outer_rect.left() + 12.0),
            outer_rect.bottom(),
        ),
    );
    let bg_click = ui
        .interact(bg_hit_rect, edit_id.with("bg"), Sense::CLICK)
        .on_hover_cursor(CursorIcon::Text);
    if bg_click.clicked() {
        ui.memory_mut(|m| m.request_focus(edit_id));
    }

    let focus_t = ui
        .ctx()
        .animate_bool_responsive(edit_id.with("focus_anim"), has_focus);
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(edit_id.with("hover_anim"), bg_click.hovered());

    let box_radius = control_radius(h);
    if focus_t > 0.01 {
        let spread = 1.5 * focus_t;
        ui.painter().add(
            RectShape::filled(
                outer_rect.expand(spread),
                CornerRadius::same(box_radius.saturating_add(1)),
                pal.accent_yaru.gamma_multiply(0.24 * focus_t),
            )
            .with_blur_width(3.0 * focus_t),
        );
    }

    let base_border = box_style.idle_border_tint.unwrap_or(pal.border);
    let idle_hover_border = lerp_color(base_border, pal.tinted_border(pal.accent_yaru), hover_t);
    let border_col = lerp_color(idle_hover_border, pal.accent_yaru, focus_t);
    ui.painter().rect(
        outer_rect,
        CornerRadius::same(box_radius),
        pal.bg_input,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    let font_style = if monospace {
        egui::TextStyle::Monospace
    } else {
        egui::TextStyle::Body
    };
    let font_id = font_style.resolve(ui.style());
    let row_h = ui.fonts(|f| f.row_height(&font_id)).max(14.0);
    let box_h = (row_h + 2.0).min(outer_rect.height() - 4.0);

    let trailing_pad = if trailing_lock || show_clear {
        icon_inset_x + 10.0
    } else {
        0.0
    };
    let horiz_pad = if h < 36.0 { 10.0 } else { 13.0 };
    let left_x = outer_rect.left() + horiz_pad;
    let right_x = (outer_rect.right() - horiz_pad - trailing_pad).max(left_x + 20.0);
    let cy = outer_rect.center().y;
    let text_rect = Rect::from_min_max(
        Pos2::new(left_x, cy - box_h * 0.5),
        Pos2::new(right_x, cy + box_h * 0.5),
    );

    let mut child_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let mut text_resp = child_ui
        .add(
            TextEdit::singleline(value)
                .id(edit_id)
                .char_limit(cap)
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .password(password)
                .font(font_style)
                .text_color(pal.fg_primary)
                .hint_text(RichText::new(hint).color(box_style.hint_color))
                .desired_width(text_rect.width()),
        )
        .on_hover_cursor(CursorIcon::Text);
    clamp_chars_in_place(value, cap);

    if show_clear {
        let btn_center = Pos2::new(outer_rect.right() - icon_inset_x, cy);
        let clear_rect = Rect::from_center_size(btn_center, Vec2::splat(20.0));
        let clear_resp = ui
            .interact(clear_rect, edit_id.with("clear_btn"), Sense::CLICK)
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(box_style.clear_hover_text);
        let ch_hover = ui
            .ctx()
            .animate_bool_responsive(edit_id.with("clear_h"), clear_resp.hovered());
        if ch_hover > 0.02 {
            ui.painter().circle_filled(
                btn_center,
                9.0,
                pal.fg_muted.gamma_multiply(0.18 * ch_hover),
            );
        }
        let x_col = lerp_color(pal.fg_muted, pal.fg_primary, ch_hover);
        paint_close_x(ui.painter(), btn_center, 8.5, x_col);
        if clear_resp.clicked() {
            value.clear();
            text_resp.mark_changed();
            ui.memory_mut(|m| m.request_focus(edit_id));
        }
    } else if trailing_lock {
        let lock_center = Pos2::new(outer_rect.right() - icon_inset_x, cy);
        paint_lock_badge(
            ui.painter(),
            lock_center,
            15.5,
            box_style.lock_color.unwrap_or(pal.fg_muted),
        );
    }

    text_resp
}

fn gain_db_to_pct(db: f32) -> i32 {
    if !db.is_finite() {
        return 100;
    }
    if db <= -20.0 {
        0
    } else if db < 0.0 {
        (100.0 + db / 0.20).round().clamp(1.0, 100.0) as i32
    } else {
        (100.0 + db / 0.12).round().clamp(100.0, 200.0) as i32
    }
}

fn gain_pct_to_db(pct: i32) -> f32 {
    let p = pct.clamp(0, 200);
    if p == 0 {
        -60.0
    } else if p <= 100 {
        ((p - 100) as f32) * 0.20
    } else {
        ((p - 100) as f32) * 0.12
    }
}

/// Full-width gain slider (`0%..=200%`, `100%` = `0 dB` unity) with a `100%` center detent tick mark
/// and magnetic snap around `100%` (plus double-click reset to `100%`).
pub fn percentage_gain_slider(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    gain_db: &mut f32,
    auto_controlled: bool,
) -> bool {
    use egui::emath::GuiRounding as _;

    let row_h = 26.0;
    let total_w = ui.available_width();
    let label_w = 92.0_f32.min((total_w * 0.34).max(68.0));
    let pct_w = 42.0_f32;
    let gap = 8.0_f32;
    let slider_w = (total_w - label_w - pct_w - gap * 2.0).max(80.0);

    let mut pct = gain_db_to_pct(*gain_db);
    let prev_pct = pct;

    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(label_w, row_h), Sense::hover());
            ui.painter().text(
                Pos2::new(lbl_rect.left(), lbl_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(TOKENS.font_sub),
                pal.fg_muted,
            );

            let sense = if auto_controlled {
                Sense::hover()
            } else {
                Sense::click_and_drag()
            };
            let (raw_track_rect, resp) = ui.allocate_exact_size(Vec2::new(slider_w, row_h), sense);
            let resp = if auto_controlled {
                resp.on_hover_text(
                    "Controlled automatically while Auto Mic Gain is active (set Auto Mic Gain to Off for manual trim)",
                )
            } else {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            };
            let ppp = ui.painter().pixels_per_point();
            let track_rect = raw_track_rect.round_to_pixels(ppp);

            let handle_r = 9.0_f32;
            let rail_left = track_rect.left() + handle_r;
            let rail_right = (track_rect.right() - handle_r).max(rail_left + 20.0);
            let rail_w = rail_right - rail_left;
            let cy = track_rect.center().y;

            if !auto_controlled {
                if resp.double_clicked() {
                    pct = 100;
                } else if resp.dragged() || resp.clicked() {
                    if let Some(ptr) = resp.interact_pointer_pos() {
                        let raw_pct = (((ptr.x - rail_left) / rail_w).clamp(0.0, 1.0)) * 200.0;
                        // Magnetic sticky snap zone (`±5%`) around 100% unity gain
                        pct = if (raw_pct - 100.0).abs() <= 5.0 {
                            100
                        } else {
                            raw_pct.round().clamp(0.0, 200.0) as i32
                        };
                    }
                }
            }

            let painter = ui.painter();
            let mid_x = (rail_left + rail_w * 0.5).round_to_pixels(ppp);

            // 1. Center 100% detent tick mark (painted behind rail & knob so tips peek cleanly above/below)
            let tick_col = if auto_controlled {
                pal.fg_disabled()
            } else if pct == 100 {
                pal.accent_yaru.gamma_multiply(0.85)
            } else {
                pal.fg_subtle()
            };
            painter.line_segment(
                [Pos2::new(mid_x, cy - 11.5), Pos2::new(mid_x, cy + 11.5)],
                Stroke::new(1.5_f32, tick_col),
            );

            // 2. Horizontal rounded slider rail
            let rail_rect = egui::Rect::from_min_max(
                Pos2::new(rail_left - 3.0, cy - 3.0),
                Pos2::new(rail_right + 3.0, cy + 3.0),
            );
            painter.rect_filled(rail_rect, CornerRadius::same(TOKENS.radius_xs), pal.bg_subtle);

            // 3. Circular handle
            let shown_pct = if auto_controlled { 100 } else { pct };
            let knob_x = rail_left + ((shown_pct as f32) / 200.0) * rail_w;
            let knob_center = Pos2::new(knob_x, cy);
            let is_down = !auto_controlled && resp.is_pointer_button_down_on();
            let is_hovered = !auto_controlled && resp.hovered();
            let knob_fill = if is_down {
                tint_surface(
                    pal.bg_card,
                    pal.accent_yaru,
                    if pal.is_dark { 0.24 } else { 0.12 },
                )
            } else if is_hovered {
                pal.bg_card
            } else {
                pal.bg_subtle
            };
            let knob_stroke = if auto_controlled {
                Stroke::new(1.0_f32, pal.border)
            } else if is_down || is_hovered {
                Stroke::new(1.5_f32, pal.accent_yaru)
            } else {
                Stroke::new(1.0_f32, lerp_color(pal.border, pal.fg_primary, 0.65))
            };
            painter.circle(knob_center, handle_r, knob_fill, knob_stroke);

            let (pct_rect, _) = ui.allocate_exact_size(Vec2::new(pct_w, row_h), Sense::hover());
            let (right_text, pct_col) = if auto_controlled {
                ("Auto".to_string(), pal.accent_yaru)
            } else if pct == 100 {
                (format!("{pct}%"), pal.fg_primary)
            } else {
                (
                    format!("{pct}%"),
                    lerp_color(pal.fg_primary, pal.accent_yaru, 0.35),
                )
            };
            ui.painter().text(
                Pos2::new(pct_rect.right(), pct_rect.center().y),
                Align2::RIGHT_CENTER,
                right_text,
                FontId::proportional(TOKENS.font_sub),
                pct_col,
            );
        });
    });

    if pct != prev_pct {
        *gain_db = gain_pct_to_db(pct);
        true
    } else {
        false
    }
}
