//! MODULE_CONTRACT: Standardized Svelte-style reusable UI component library (`icons`, `buttons`, `inputs`, `containers`) built on `GnomeYaruPalette` and `UiTokens`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces uniform rounded geometry (`control_radius`), pointer hand cursors, pixel-snapped borders, and slot-based composition across all views.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking I/O.

pub mod buttons;
pub mod containers;
pub mod icons;
pub mod inputs;

pub use buttons::{
    circle_icon_button, dropdown_account_row, outline_button_sized, outline_icon_button,
    outline_pill_button, outline_pill_sized, solid_button, solid_button_enabled,
    solid_button_sized, status_dropdown_pill,
};
pub use containers::{
    animated_collapsible, card_frame, confirm_modal, empty_state_card, floating_toast_overlay,
    list_row, list_row_3line, list_row_with_leading, section_header, ConfirmModalOutcome,
    ToastKind,
};
pub use icons::{
    icon_badge, paint_backspace_icon, paint_call_arrow, paint_close_x, paint_hash_icon,
    paint_minimize_dash,
};
pub use inputs::{
    bottom_nav_bar, inline_pill_selector, segmented_tabs, styled_input, styled_input_with,
};
