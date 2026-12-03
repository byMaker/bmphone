//! MODULE_CONTRACT: Standardized Svelte-style reusable UI component library (`icons`, `buttons`, `inputs`, `navigation`, `containers`) built on `GnomeYaruPalette` and `UiTokens`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces uniform rounded geometry (`control_radius`), pointer hand cursors, pixel-snapped borders, and slot-based composition across all views.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking I/O.

pub mod buttons;
pub mod containers;
pub mod icons;
pub mod inputs;
pub mod navigation;

pub(crate) use buttons::fit_galley_with_dots;
pub use buttons::{
    circle_icon_button, dropdown_account_row, outline_button_sized, outline_icon_button,
    outline_icon_button_enabled, outline_pill_button, outline_pill_sized, solid_button,
    solid_button_enabled, solid_button_sized, solid_button_sized_enabled, status_dropdown_pill,
    tint_surface,
};
pub use containers::{
    anchored_popover, animated_collapsible, card_frame, confirm_modal, empty_state_card,
    floating_toast_overlay, help_popover, list_row, list_row_3line, paint_tinted_badge,
    section_header, ConfirmModalOutcome, ToastKind,
};
pub use icons::{
    icon_badge, paint_backspace_icon, paint_close_x, paint_hash_icon, paint_minimize_dash,
};
pub use inputs::{
    compact_input_with, labeled_control_row, labeled_input_row, labeled_password_row,
    percentage_gain_slider, styled_input_clearable, styled_input_clearable_max,
    COMPACT_INPUT_HEIGHT,
};
pub use navigation::{
    bottom_nav_bar, inline_pill_selector, paint_segmented_track, scrollable_segmented_tabs,
    segmented_tabs, segmented_tabs_compact, COMPACT_SEGMENTED_HEIGHT,
};
