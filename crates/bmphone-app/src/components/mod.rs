//! MODULE_CONTRACT: Standardized Svelte-style reusable UI component library (`icons`, `buttons`, `inputs`, `containers`) built on `GnomeYaruPalette` and `UiTokens`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces uniform rounded geometry (`control_radius`), pointer hand cursors, pixel-snapped borders, and slot-based composition across all views.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; zero blocking I/O.

pub mod buttons;
pub mod containers;
pub mod icons;
pub mod inputs;

pub use buttons::{
    circle_icon_button, dropdown_account_row, lerp_color, outline_button_sized,
    outline_icon_button, outline_icon_button_enabled, outline_pill_button, outline_pill_sized,
    solid_button, solid_button_enabled, solid_button_sized, solid_button_sized_enabled,
    status_dropdown_pill, tint_surface,
};
pub use containers::{
    animated_collapsible, card_frame, confirm_modal, empty_state_card, floating_toast_overlay,
    list_row, list_row_3line, paint_tinted_badge, popover_frame, section_header,
    ConfirmModalOutcome, ToastKind,
};
pub use icons::{
    icon_badge, paint_backspace_icon, paint_close_x, paint_hash_icon, paint_minimize_dash,
};
pub use inputs::{
    bottom_nav_bar, compact_input_with, inline_pill_selector, labeled_control_row,
    labeled_input_row, labeled_password_row, paint_segmented_track, scrollable_segmented_tabs,
    segmented_tabs, segmented_tabs_compact, styled_input_clearable, styled_input_clearable_max,
    COMPACT_INPUT_HEIGHT, COMPACT_SEGMENTED_HEIGHT,
};
