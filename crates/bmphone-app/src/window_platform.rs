//! MODULE_CONTRACT: Linux display-server environment helpers (`is_wayland_session`, `supports_transparent_rounded_window`) for Wayland/X11 window behavior.
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses pure-Rust `x11rb::rust_connection::RustConnection` without C `dlopen` assumptions to probe `_NET_WM_CM_S<screen>`.
//! SAFETY_AND_RT: Synchronous startup/window-open check only; never called on real-time audio paths.

/// Returns `true` when running inside a Wayland desktop session (`WAYLAND_DISPLAY` is non-empty).
pub fn is_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// Returns `true` if the active display server supports alpha-composited transparent rounded CSD corners.
///
/// Wayland compositors always alpha-composite surfaces; on X11 this probes `_NET_WM_CM_S<screen>`
/// so non-composited WMs (e.g. bare `i3` without `picom`) fall back cleanly to square opaque corners.
pub fn supports_transparent_rounded_window() -> bool {
    if is_wayland_session() {
        return true;
    }
    has_x11_compositor()
}

fn has_x11_compositor() -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;

    let Ok((conn, screen_num)) = x11rb::rust_connection::RustConnection::connect(None) else {
        return false;
    };
    let atom_name = format!("_NET_WM_CM_S{screen_num}");
    let Ok(atom_cookie) = conn.intern_atom(false, atom_name.as_bytes()) else {
        return false;
    };
    let Ok(atom_reply) = atom_cookie.reply() else {
        return false;
    };
    if atom_reply.atom == x11rb::NONE {
        return false;
    }
    let Ok(owner_cookie) = conn.get_selection_owner(atom_reply.atom) else {
        return false;
    };
    owner_cookie
        .reply()
        .is_ok_and(|reply| reply.owner != x11rb::NONE)
}
