//! MODULE_CONTRACT: Frameless CSD 8-direction window resize grips (`install_window_resize_grips`), cubic-out section cross-fade easing (`compute_section_fade`), and wall-clock millisecond helper (`now_ms`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; resize grips sit on `Order::Tooltip` after panel rendering so bottom/corner borders capture pointer resize cleanly on Wayland and X11.
//! SAFETY_AND_RT: Pure immediate-mode geometry and viewport commands; zero blocking operations.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Context, CursorIcon, Id, Order, Pos2, Rect, ResizeDirection, Sense, Vec2};

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Schedules a delayed repaint compensating for `egui::Context::request_repaint_after`'s
/// internal subtraction of `input.predicted_dt` (`16.67 ms`), preventing `<= 16 ms` delays
/// from collapsing to `Duration::ZERO` (uncapped spin loop) when `vsync` is `false`.
pub(crate) fn request_paced_repaint(ctx: &Context, interval: Duration) {
    let predicted =
        ctx.input(|i| Duration::try_from_secs_f32(i.predicted_dt.max(0.0)).unwrap_or_default());
    ctx.request_repaint_after(interval.saturating_add(predicted));
}

pub(crate) fn compute_section_fade(ctx: &Context, fade_start: &mut Option<Instant>) -> f32 {
    let Some(start) = *fade_start else {
        return 1.0;
    };
    let duration = 0.17_f64;
    let t = (start.elapsed().as_secs_f64() / duration).clamp(0.0, 1.0);
    if t >= 1.0 {
        *fade_start = None;
        return 1.0;
    }
    request_paced_repaint(ctx, Duration::from_millis(20));
    let eased = 1.0 - (1.0 - t).powi(3);
    (0.18 + 0.82 * eased) as f32
}

/// Foreground 8-direction resize grip overlay rendered after all panels so bottom corners and edges
/// always capture resize cursors and drag initiation cleanly over rounded CSD borders.
pub(crate) fn install_window_resize_grips(ctx: &Context) {
    let rect = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()))
    else {
        return;
    };
    let edge = 7.0_f32;
    let corner = 16.0_f32;
    let on_left = pos.x <= rect.left() + edge;
    let on_right = pos.x >= rect.right() - edge;
    let on_top = pos.y <= rect.top() + edge;
    let on_bottom = pos.y >= rect.bottom() - edge;
    let in_nw =
        pos.x <= rect.left() + corner && pos.y <= rect.top() + corner && (on_left || on_top);
    let in_ne =
        pos.x >= rect.right() - corner && pos.y <= rect.top() + corner && (on_right || on_top);
    let in_sw =
        pos.x <= rect.left() + corner && pos.y >= rect.bottom() - corner && (on_left || on_bottom);
    let in_se = pos.x >= rect.right() - corner
        && pos.y >= rect.bottom() - corner
        && (on_right || on_bottom);

    let (dir, grip_rect) = if in_nw {
        (
            ResizeDirection::NorthWest,
            Rect::from_min_size(rect.min, Vec2::splat(corner)),
        )
    } else if in_ne {
        (
            ResizeDirection::NorthEast,
            Rect::from_min_size(
                Pos2::new(rect.right() - corner, rect.top()),
                Vec2::splat(corner),
            ),
        )
    } else if in_sw {
        (
            ResizeDirection::SouthWest,
            Rect::from_min_size(
                Pos2::new(rect.left(), rect.bottom() - corner),
                Vec2::splat(corner),
            ),
        )
    } else if in_se {
        (
            ResizeDirection::SouthEast,
            Rect::from_min_size(
                Pos2::new(rect.right() - corner, rect.bottom() - corner),
                Vec2::splat(corner),
            ),
        )
    } else if on_top {
        (
            ResizeDirection::North,
            Rect::from_min_max(
                Pos2::new(rect.left() + corner, rect.top()),
                Pos2::new(rect.right() - corner, rect.top() + edge),
            ),
        )
    } else if on_bottom {
        (
            ResizeDirection::South,
            Rect::from_min_max(
                Pos2::new(rect.left() + corner, rect.bottom() - edge),
                Pos2::new(rect.right() - corner, rect.bottom()),
            ),
        )
    } else if on_left {
        (
            ResizeDirection::West,
            Rect::from_min_max(
                Pos2::new(rect.left(), rect.top() + corner),
                Pos2::new(rect.left() + edge, rect.bottom() - corner),
            ),
        )
    } else if on_right {
        (
            ResizeDirection::East,
            Rect::from_min_max(
                Pos2::new(rect.right() - edge, rect.top() + corner),
                Pos2::new(rect.right(), rect.bottom() - corner),
            ),
        )
    } else {
        return;
    };

    let cursor = match dir {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    };

    egui::Area::new(Id::new(("window-resize-grip", dir as u8)))
        .order(Order::Tooltip)
        .fixed_pos(grip_rect.min)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(grip_rect.size(), Sense::click_and_drag());
            let resp = resp.on_hover_cursor(cursor);
            if (resp.hovered() && ctx.input(|i| i.pointer.primary_pressed())) || resp.drag_started()
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        });
    ctx.set_cursor_icon(cursor);
}
