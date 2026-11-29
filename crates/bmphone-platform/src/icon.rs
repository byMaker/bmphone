//! MODULE_CONTRACT: Zero-dependency pure-Rust vector rasterizers for the `bmphone` app icon (`bm` 14-dot equalizer squircle with exact `15/128` margins) and Variant A `phone.svg` system tray icon (`handset` fill/color + top-right status dot).
//! INVARIANTS: `#![forbid(unsafe_code)]`; exact 5-column dot geometry (`128x128` grid, `r = 7.0`) scaled uniformly into the Yaru `112x112` tile (`APP_ICON_SQUIRCLE_SVG`); exact Phosphor `phone.svg` (`256x256`) outer/inner subpaths with `4x4` supersampled AA emitting premultiplied ARGB32 for SNI tray and unmultiplied RGBA8 for desktop icons; zero `.unwrap()`/`.expect()` in production paths.
//! SAFETY_AND_RT: Pure CPU rasterization invoked only at startup or discrete tray status transitions; zero audio or UI render-thread allocations.

use std::f64::consts::TAU;
use std::sync::OnceLock;

use crate::desktop::{TrayAccountStatus, TrayCallPhase, TrayState};

/// Simple 8-bit sRGB + Alpha color tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// Variant A tray visual attributes computed from [`TrayState`]:
/// - Outline vs solid handset fill indicates idle vs active/ringing call.
/// - Handset color indicates line registration / call / hold / DND state.
/// - Optional top-right status dot indicates unread alerts (`#E95420`), live call (`#62A0EA`), or `Mute` (`#E01B24`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayHandsetVisual {
    pub handset_color: RgbaColor,
    pub handset_filled: bool,
    pub badge_dot: Option<RgbaColor>,
}

pub const BRAND_SQUIRCLE_BG_RGBA: RgbaColor = RgbaColor::new(37, 44, 46, 255); // #252C2E
pub const BRAND_SQUIRCLE_BORDER_RGBA: RgbaColor = RgbaColor::new(54, 64, 67, 255); // #364043
pub const BRAND_ORANGE_B_RGBA: RgbaColor = RgbaColor::new(233, 84, 32, 255); // #E95420
pub const BRAND_BLUE_M_RGBA: RgbaColor = RgbaColor::new(98, 160, 234, 255); // #62A0EA

pub const TRAY_ONLINE_GREEN_RGBA: RgbaColor = RgbaColor::new(46, 194, 126, 255); // #2EC27E
pub const TRAY_DIM_GRAY_RGBA: RgbaColor = RgbaColor::new(122, 136, 152, 240); // #7A8898
pub const TRAY_ERROR_RED_RGBA: RgbaColor = RgbaColor::new(224, 27, 36, 255); // #E01B24
pub const TRAY_HOLD_AMBER_RGBA: RgbaColor = RgbaColor::new(245, 194, 17, 255); // #F5C211

/// Canonical standalone desktop/launcher icon SVG matching [`render_app_squircle_rgba`].
/// Preserves the exact 14-dot coordinates and `15/128` breathing margins inside an Ubuntu Yaru `112x112` tile.
pub const APP_ICON_SQUIRCLE_SVG: &str = r##"<svg width="128" height="128" viewBox="0 0 128 128" fill="none" xmlns="http://www.w3.org/2000/svg">
<g transform="translate(8 8) scale(0.875)">
<rect width="128" height="128" rx="20" fill="#252C2E"/>
<rect x="0.5" y="0.5" width="127" height="127" rx="19.5" stroke="#364043" stroke-opacity="0.7"/>
<circle cx="22" cy="43" r="7" fill="#E95420"/>
<circle cx="22" cy="64" r="7" fill="#E95420"/>
<circle cx="22" cy="85" r="7" fill="#E95420"/>
<circle cx="43" cy="85" r="7" fill="#E95420"/>
<circle cx="22" cy="106" r="7" fill="#E95420"/>
<circle cx="43" cy="106" r="7" fill="#E95420"/>
<circle cx="64" cy="64" r="7" fill="#62A0EA"/>
<circle cx="85" cy="64" r="7" fill="#62A0EA"/>
<circle cx="64" cy="85" r="7" fill="#62A0EA"/>
<circle cx="85" cy="85" r="7" fill="#62A0EA"/>
<circle cx="106" cy="85" r="7" fill="#62A0EA"/>
<circle cx="64" cy="106" r="7" fill="#62A0EA"/>
<circle cx="85" cy="106" r="7" fill="#62A0EA"/>
<circle cx="106" cy="106" r="7" fill="#62A0EA"/>
</g>
</svg>
"##;

const BASE_DOT_RADIUS: f32 = 7.0;

// Exact `(col_idx, cx, cy)` coordinates from the 128x128 reference grid.
const DOTS: [(usize, f32, f32); 14] = [
    // Column 0 (`b` stem, 4 dots)
    (0, 22.0, 43.0),
    (0, 22.0, 64.0),
    (0, 22.0, 85.0),
    (0, 22.0, 106.0),
    // Column 1 (`b` loop, 2 dots)
    (1, 43.0, 85.0),
    (1, 43.0, 106.0),
    // Column 2 (`m` left, 3 dots)
    (2, 64.0, 64.0),
    (2, 64.0, 85.0),
    (2, 64.0, 106.0),
    // Column 3 (`m` middle, 3 dots)
    (3, 85.0, 64.0),
    (3, 85.0, 85.0),
    (3, 85.0, 106.0),
    // Column 4 (`m` right, 2 dots)
    (4, 106.0, 85.0),
    (4, 106.0, 106.0),
];

// Exact Phosphor `phone.svg` (`256x256`) outer silhouette and inner hollow cavity subpaths.
const HANDSET_OUTER_PATH: &str = "M222.37,158.46l-47.11-21.11-.13-.06a16,16,0,0,0-15.17,1.4,8.12,8.12,0,0,0-.75.56L134.87,160c-15.42-7.49-31.34-23.29-38.83-38.51l20.78-24.71c.2-.25.39-.5.57-.77a16,16,0,0,0,1.32-15.06l0-.12L97.54,33.64a16,16,0,0,0-16.62-9.52A56.26,56.26,0,0,0,32,80c0,79.4,64.6,144,144,144a56.26,56.26,0,0,0,55.88-48.92A16,16,0,0,0,222.37,158.46Z";
const HANDSET_INNER_PATH: &str = "M176,208A128.14,128.14,0,0,1,48,80,40.2,40.2,0,0,1,82.87,40a.61.61,0,0,0,0,.12l21,47L83.2,111.86a6.13,6.13,0,0,0-.57.77,16,16,0,0,0-1,15.7c9.06,18.53,27.73,37.06,46.46,46.11a16,16,0,0,0,15.75-1.14,8.44,8.44,0,0,0,.74-.56L168.89,152l47,21.05h0s.08,0,.11,0A40.21,40.21,0,0,1,176,208Z";

// Framing in the `256x256` coordinate grid leaves ~1 px AA breathing room at 24x24 and places the
// status dot in the upper-right hollow cleanly separated from the earpiece and mouthpiece tips.
const TRAY_HANDSET_CENTER_X: f32 = 130.0;
const TRAY_HANDSET_CENTER_Y: f32 = 126.0;
const TRAY_HANDSET_SPAN: f32 = 224.0;
const TRAY_STATUS_DOT_CX: f32 = 196.0;
const TRAY_STATUS_DOT_CY: f32 = 60.0;
const TRAY_STATUS_DOT_R: f32 = 30.0;

struct Polygon2D {
    pts: Vec<(f32, f32)>,
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
}

impl Polygon2D {
    fn from_points(pts: Vec<(f32, f32)>) -> Self {
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(x, y) in &pts {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        Self {
            pts,
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    fn contains(&self, px: f32, py: f32) -> bool {
        if px < self.min_x || px > self.max_x || py < self.min_y || py > self.max_y {
            return false;
        }
        let n = self.pts.len();
        if n < 3 {
            return false;
        }
        let mut inside = false;
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = self.pts[i];
            let (xj, yj) = self.pts[j];
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
        inside
    }
}

struct HandsetPolygons {
    outer: Polygon2D,
    inner: Polygon2D,
}

fn handset_polygons() -> &'static HandsetPolygons {
    static CACHE: OnceLock<HandsetPolygons> = OnceLock::new();
    CACHE.get_or_init(|| HandsetPolygons {
        outer: Polygon2D::from_points(tessellate_svg_subpath(HANDSET_OUTER_PATH)),
        inner: Polygon2D::from_points(tessellate_svg_subpath(HANDSET_INNER_PATH)),
    })
}

struct SvgPathCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgPathCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws_commas(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn next_command_if_present(&mut self) -> Option<u8> {
        self.skip_ws_commas();
        let b = *self.bytes.get(self.pos)?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn has_more_numbers(&mut self) -> bool {
        self.skip_ws_commas();
        matches!(
            self.bytes.get(self.pos),
            Some(b'+' | b'-' | b'.' | b'0'..=b'9')
        )
    }

    fn next_number(&mut self) -> Option<f64> {
        self.skip_ws_commas();
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut seen_digit = false;
        while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
            seen_digit = true;
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                seen_digit = true;
                self.pos += 1;
            }
        }
        if !seen_digit {
            self.pos = start;
            return None;
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            let exp_pos = self.pos;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                self.pos = exp_pos;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        slice.parse::<f64>().ok()
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_ws_commas();
        match *self.bytes.get(self.pos)? {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }
}

fn push_point(pts: &mut Vec<(f32, f32)>, x: f64, y: f64) {
    let fx = x as f32;
    let fy = y as f32;
    if let Some(&(lx, ly)) = pts.last() {
        if (lx - fx).abs() < 1e-4 && (ly - fy).abs() < 1e-4 {
            return;
        }
    }
    pts.push((fx, fy));
}

#[allow(clippy::too_many_arguments)]
fn push_cubic(
    pts: &mut Vec<(f32, f32)>,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    x3: f64,
    y3: f64,
) {
    const STEPS: usize = 16;
    for step in 1..=STEPS {
        let t = (step as f64) / (STEPS as f64);
        let u = 1.0 - t;
        let u2 = u * u;
        let t2 = t * t;
        let x = u2 * u * x0 + 3.0 * u2 * t * x1 + 3.0 * u * t2 * x2 + t2 * t * x3;
        let y = u2 * u * y0 + 3.0 * u2 * t * y1 + 3.0 * u * t2 * y2 + t2 * t * y3;
        push_point(pts, x, y);
    }
}

fn vector_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
    if len <= 1e-18 {
        return 0.0;
    }
    let ang = (dot / len).clamp(-1.0, 1.0).acos();
    if ux * vy - uy * vx < 0.0 {
        -ang
    } else {
        ang
    }
}

#[allow(clippy::too_many_arguments)]
fn push_elliptical_arc(
    pts: &mut Vec<(f32, f32)>,
    x1: f64,
    y1: f64,
    mut rx: f64,
    mut ry: f64,
    phi_deg: f64,
    large_arc: bool,
    sweep: bool,
    x2: f64,
    y2: f64,
) {
    if (x1 - x2).abs() < 1e-9 && (y1 - y2).abs() < 1e-9 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-9 || ry < 1e-9 {
        push_point(pts, x2, y2);
        return;
    }

    let phi = phi_deg.to_radians();
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let lambda = x1p2 / rx2 + y1p2 / ry2;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = rx2 * y1p2 + ry2 * x1p2;
    let factor = if den > 1e-18 { (num / den).sqrt() } else { 0.0 };
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let cxp = sign * factor * (rx * y1p / ry);
    let cyp = sign * factor * -(ry * x1p / rx);

    let mid_x = (x1 + x2) * 0.5;
    let mid_y = (y1 + y2) * 0.5;
    let cx = cos_phi * cxp - sin_phi * cyp + mid_x;
    let cy = sin_phi * cxp + cos_phi * cyp + mid_y;

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vector_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vector_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    let steps = if rx.max(ry) > 64.0 { 48 } else { 16 };
    for i in 1..=steps {
        let theta = theta1 + dtheta * (i as f64 / steps as f64);
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let ex = cx + cos_phi * (rx * cos_t) - sin_phi * (ry * sin_t);
        let ey = cy + sin_phi * (rx * cos_t) + cos_phi * (ry * sin_t);
        push_point(pts, ex, ey);
    }
}

/// Tessellates an SVG single-contour path (`M/L/H/V/C/S/A/Z`) into a closed polygon without panicking.
fn tessellate_svg_subpath(d: &str) -> Vec<(f32, f32)> {
    let mut cur = SvgPathCursor::new(d);
    let mut pts: Vec<(f32, f32)> = Vec::new();
    let mut x = 0.0_f64;
    let mut y = 0.0_f64;
    let mut start_x = 0.0_f64;
    let mut start_y = 0.0_f64;
    let mut last_c2 = (0.0_f64, 0.0_f64);
    let mut last_cmd = b' ';
    let mut active_cmd = b' ';

    loop {
        if let Some(cmd) = cur.next_command_if_present() {
            active_cmd = cmd;
        } else if !cur.has_more_numbers() {
            break;
        } else if active_cmd == b'M' {
            active_cmd = b'L';
        } else if active_cmd == b'm' {
            active_cmd = b'l';
        }

        match active_cmd {
            b'M' | b'm' => {
                let Some(nx) = cur.next_number() else {
                    break;
                };
                let Some(ny) = cur.next_number() else {
                    break;
                };
                if active_cmd == b'm' {
                    x += nx;
                    y += ny;
                } else {
                    x = nx;
                    y = ny;
                }
                start_x = x;
                start_y = y;
                push_point(&mut pts, x, y);
                last_cmd = active_cmd;
            }
            b'L' | b'l' => {
                let Some(nx) = cur.next_number() else {
                    break;
                };
                let Some(ny) = cur.next_number() else {
                    break;
                };
                if active_cmd == b'l' {
                    x += nx;
                    y += ny;
                } else {
                    x = nx;
                    y = ny;
                }
                push_point(&mut pts, x, y);
                last_cmd = active_cmd;
            }
            b'H' | b'h' => {
                let Some(nx) = cur.next_number() else {
                    break;
                };
                x = if active_cmd == b'h' { x + nx } else { nx };
                push_point(&mut pts, x, y);
                last_cmd = active_cmd;
            }
            b'V' | b'v' => {
                let Some(ny) = cur.next_number() else {
                    break;
                };
                y = if active_cmd == b'v' { y + ny } else { ny };
                push_point(&mut pts, x, y);
                last_cmd = active_cmd;
            }
            b'C' | b'c' => {
                let Some(x1) = cur.next_number() else { break };
                let Some(y1) = cur.next_number() else { break };
                let Some(x2) = cur.next_number() else { break };
                let Some(y2) = cur.next_number() else { break };
                let Some(x3) = cur.next_number() else { break };
                let Some(y3) = cur.next_number() else { break };
                let rel = active_cmd == b'c';
                let ax1 = if rel { x + x1 } else { x1 };
                let ay1 = if rel { y + y1 } else { y1 };
                let ax2 = if rel { x + x2 } else { x2 };
                let ay2 = if rel { y + y2 } else { y2 };
                let ax3 = if rel { x + x3 } else { x3 };
                let ay3 = if rel { y + y3 } else { y3 };
                push_cubic(&mut pts, x, y, ax1, ay1, ax2, ay2, ax3, ay3);
                x = ax3;
                y = ay3;
                last_c2 = (ax2, ay2);
                last_cmd = active_cmd;
            }
            b'S' | b's' => {
                let Some(x2) = cur.next_number() else { break };
                let Some(y2) = cur.next_number() else { break };
                let Some(x3) = cur.next_number() else { break };
                let Some(y3) = cur.next_number() else { break };
                let (ax1, ay1) = if matches!(last_cmd, b'C' | b'c' | b'S' | b's') {
                    (2.0 * x - last_c2.0, 2.0 * y - last_c2.1)
                } else {
                    (x, y)
                };
                let rel = active_cmd == b's';
                let ax2 = if rel { x + x2 } else { x2 };
                let ay2 = if rel { y + y2 } else { y2 };
                let ax3 = if rel { x + x3 } else { x3 };
                let ay3 = if rel { y + y3 } else { y3 };
                push_cubic(&mut pts, x, y, ax1, ay1, ax2, ay2, ax3, ay3);
                x = ax3;
                y = ay3;
                last_c2 = (ax2, ay2);
                last_cmd = active_cmd;
            }
            b'A' | b'a' => {
                let Some(rx) = cur.next_number() else { break };
                let Some(ry) = cur.next_number() else { break };
                let Some(rot) = cur.next_number() else { break };
                let Some(large_arc) = cur.next_flag() else {
                    break;
                };
                let Some(sweep) = cur.next_flag() else {
                    break;
                };
                let Some(ex) = cur.next_number() else { break };
                let Some(ey) = cur.next_number() else { break };
                let rel = active_cmd == b'a';
                let ax = if rel { x + ex } else { ex };
                let ay = if rel { y + ey } else { ey };
                push_elliptical_arc(&mut pts, x, y, rx, ry, rot, large_arc, sweep, ax, ay);
                x = ax;
                y = ay;
                last_cmd = active_cmd;
            }
            b'Z' | b'z' => {
                push_point(&mut pts, start_x, start_y);
                break;
            }
            _ => break,
        }
    }

    if let (Some(&first), Some(&last)) = (pts.first(), pts.last()) {
        if (first.0 - last.0).abs() < 1e-4 && (first.1 - last.1).abs() < 1e-4 {
            pts.pop();
        }
    }
    pts
}

fn dist_sq(ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = ax - bx;
    let dy = ay - by;
    dx * dx + dy * dy
}

fn lerp_rgba(a: RgbaColor, b: RgbaColor, t: f32) -> RgbaColor {
    let k = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        ((x as f32) * (1.0 - k) + (y as f32) * k)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    RgbaColor::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a))
}

fn sample_dots(svg_x: f32, svg_y: f32, dot_r: f32, cols: &[RgbaColor; 5]) -> Option<RgbaColor> {
    let r2 = dot_r * dot_r;
    for &(col_idx, cx, cy) in &DOTS {
        if dist_sq(svg_x, svg_y, cx, cy) <= r2 {
            return Some(cols[col_idx]);
        }
    }
    None
}

/// Resolves the highest-priority active call phase surfaced by the tray icon and tooltip.
pub fn primary_call_phase(state: &TrayState) -> Option<TrayCallPhase> {
    state
        .calls
        .iter()
        .find(|c| matches!(c.phase, TrayCallPhase::Incoming))
        .or_else(|| state.calls.iter().find(|c| c.is_focused))
        .or_else(|| state.calls.first())
        .map(|c| c.phase)
        .or_else(|| state.in_call.then_some(TrayCallPhase::Active))
}

fn is_registering_state(state: &TrayState) -> bool {
    !state.has_error
        && state.total_enabled_accounts > 0
        && (state.online_accounts == 0
            || state
                .accounts
                .iter()
                .any(|a| a.status == TrayAccountStatus::Registering))
}

/// Returns `true` when the tray icon should run a periodic animation step (`Registering` breathing wave or `Ringing` fill blink).
pub fn tray_state_needs_animation(state: &TrayState) -> bool {
    match primary_call_phase(state) {
        Some(TrayCallPhase::Incoming | TrayCallPhase::OutboundRinging) => true,
        Some(TrayCallPhase::Active | TrayCallPhase::OnHold { .. }) => false,
        None => is_registering_state(state),
    }
}

/// Resolves Variant A visual attributes (`handset_color`, `handset_filled`, `badge_dot`) from [`TrayState`]:
///
/// 1. **Active Call (`In Call`):** solid orange `#E95420` handset + blue `#62A0EA` dot (or red `#E01B24` dot when `muted`).
/// 2. **Held Call (`OnHold`):** solid amber `#F5C211` handset + amber dot (or red `#E01B24` dot when `muted`).
/// 3. **Incoming / Outbound Ringing:** blinking hollow ↔ solid handset (`500 ms` cadence) in green (incoming) or orange (outbound), plus blinking blue `#62A0EA` dot.
/// 4. **Idle:** hollow outline handset colored by registration (`Online` green, `Registering` breathing gray ↔ green, `DND` blue `#62A0EA`, `Error` red `#E01B24`, `Offline` gray); top-right dot appears only on missed call or voicemail (`#E95420`).
pub fn resolve_tray_handset_visual(state: &TrayState, anim_tick: u8) -> TrayHandsetVisual {
    let active_line_dnd = state
        .accounts
        .iter()
        .find(|a| a.is_active_outbound)
        .is_some_and(|a| a.status == TrayAccountStatus::DoNotDisturb);

    match primary_call_phase(state) {
        Some(TrayCallPhase::Active) => TrayHandsetVisual {
            handset_color: BRAND_ORANGE_B_RGBA,
            handset_filled: true,
            badge_dot: Some(if state.muted {
                TRAY_ERROR_RED_RGBA
            } else {
                BRAND_BLUE_M_RGBA
            }),
        },
        Some(TrayCallPhase::OnHold { .. }) => TrayHandsetVisual {
            handset_color: TRAY_HOLD_AMBER_RGBA,
            handset_filled: true,
            badge_dot: Some(if state.muted {
                TRAY_ERROR_RED_RGBA
            } else {
                TRAY_HOLD_AMBER_RGBA
            }),
        },
        Some(TrayCallPhase::Incoming) => {
            let blink_on = (anim_tick / 2).is_multiple_of(2);
            TrayHandsetVisual {
                handset_color: TRAY_ONLINE_GREEN_RGBA,
                handset_filled: blink_on,
                badge_dot: blink_on.then_some(BRAND_BLUE_M_RGBA),
            }
        }
        Some(TrayCallPhase::OutboundRinging) => {
            let blink_on = (anim_tick / 2).is_multiple_of(2);
            TrayHandsetVisual {
                handset_color: BRAND_ORANGE_B_RGBA,
                handset_filled: blink_on,
                badge_dot: blink_on.then_some(BRAND_BLUE_M_RGBA),
            }
        }
        None => {
            const REG_BREATHE_WEIGHTS: [f32; 6] = [0.0, 0.33, 0.67, 1.0, 0.67, 0.33];
            let handset_color = if is_registering_state(state) {
                let w = REG_BREATHE_WEIGHTS[(anim_tick as usize) % REG_BREATHE_WEIGHTS.len()];
                lerp_rgba(TRAY_DIM_GRAY_RGBA, TRAY_ONLINE_GREEN_RGBA, w)
            } else if state.total_enabled_accounts == 0 {
                TRAY_DIM_GRAY_RGBA
            } else if state.has_error {
                TRAY_ERROR_RED_RGBA
            } else if state.online_accounts > 0 && (state.do_not_disturb || active_line_dnd) {
                BRAND_BLUE_M_RGBA
            } else {
                TRAY_ONLINE_GREEN_RGBA
            };
            let has_unread = state.unread_missed_calls > 0
                || (!state.do_not_disturb && state.unread_voicemails > 0);
            TrayHandsetVisual {
                handset_color,
                handset_filled: false,
                badge_dot: has_unread.then_some(BRAND_ORANGE_B_RGBA),
            }
        }
    }
}

/// Renders the transparent Variant A `phone.svg` + optional top-right status dot tray icon as premultiplied ARGB32 (`[A, R, G, B]`).
pub fn render_tray_handset_argb32(side: u32, visual: &TrayHandsetVisual) -> Vec<u8> {
    let s = side.max(16) as usize;
    let polys = handset_polygons();
    let dot_r2 = TRAY_STATUS_DOT_R * TRAY_STATUS_DOT_R;
    let mut out = vec![0u8; s * s * 4];
    const SS: usize = 4;
    const INV_N: f32 = 1.0 / ((SS * SS) as f32);

    for py in 0..s {
        for px in 0..s {
            let mut sum_a = 0.0_f32;
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;

            for sy in 0..SS {
                let fy = ((py as f32) + ((sy as f32) + 0.5) / (SS as f32)) / (s as f32);
                let svg_y = TRAY_HANDSET_CENTER_Y + (fy - 0.5) * TRAY_HANDSET_SPAN;
                for sx in 0..SS {
                    let fx = ((px as f32) + ((sx as f32) + 0.5) / (SS as f32)) / (s as f32);
                    let svg_x = TRAY_HANDSET_CENTER_X + (fx - 0.5) * TRAY_HANDSET_SPAN;

                    let sample = visual
                        .badge_dot
                        .filter(|_| {
                            dist_sq(svg_x, svg_y, TRAY_STATUS_DOT_CX, TRAY_STATUS_DOT_CY) <= dot_r2
                        })
                        .or_else(|| {
                            if polys.outer.contains(svg_x, svg_y)
                                && (visual.handset_filled || !polys.inner.contains(svg_x, svg_y))
                            {
                                Some(visual.handset_color)
                            } else {
                                None
                            }
                        });

                    if let Some(col) = sample {
                        let a = (col.a as f32) / 255.0;
                        sum_a += a;
                        sum_r += (col.r as f32) * a;
                        sum_g += (col.g as f32) * a;
                        sum_b += (col.b as f32) * a;
                    }
                }
            }

            let a_u8 = (sum_a * INV_N * 255.0).round().clamp(0.0, 255.0) as u8;
            if a_u8 > 0 {
                let idx = (py * s + px) * 4;
                out[idx] = a_u8;
                out[idx + 1] = (sum_r * INV_N).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (sum_g * INV_N).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (sum_b * INV_N).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn sd_rounded_box(px: f32, py: f32, half_extent: f32, radius: f32) -> f32 {
    let qx = px.abs() - (half_extent - radius);
    let qy = py.abs() - (half_extent - radius);
    let out_dx = qx.max(0.0);
    let out_dy = qy.max(0.0);
    (out_dx * out_dx + out_dy * out_dy).sqrt() + qx.max(qy).min(0.0) - radius
}

/// Renders the primary application brand icon (`#252C2E` rounded Yaru `112x112` tile with `#E95420` `b` and `#62A0EA` `m` dots
/// preserving the exact `15/128` breathing margins) as unmultiplied RGBA8 (`[R, G, B, A]`, `side * side * 4`) for windows & `Settings -> About`.
pub fn render_app_squircle_rgba(side: u32) -> Vec<u8> {
    let s = side.max(16) as usize;
    let sf = s as f32;
    let inv_s = 128.0 / sf;
    let border_col = lerp_rgba(BRAND_SQUIRCLE_BG_RGBA, BRAND_SQUIRCLE_BORDER_RGBA, 0.7);
    let cols = [
        BRAND_ORANGE_B_RGBA,
        BRAND_ORANGE_B_RGBA,
        BRAND_BLUE_M_RGBA,
        BRAND_BLUE_M_RGBA,
        BRAND_BLUE_M_RGBA,
    ];
    let mut out = vec![0u8; s * s * 4];
    const SS: usize = 4;
    const INV_N: f32 = 1.0 / ((SS * SS) as f32);

    for py in 0..s {
        for px in 0..s {
            let mut sum_a = 0.0_f32;
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;

            for sy in 0..SS {
                let svg_y = ((py as f32) + ((sy as f32) + 0.5) / (SS as f32)) * inv_s;
                let local_y = (svg_y - 8.0) / 0.875;
                for sx in 0..SS {
                    let svg_x = ((px as f32) + ((sx as f32) + 0.5) / (SS as f32)) * inv_s;
                    let local_x = (svg_x - 8.0) / 0.875;
                    let sd = sd_rounded_box(local_x - 64.0, local_y - 64.0, 64.0, 20.0);
                    if sd <= 0.0 {
                        let col = if let Some(fg) =
                            sample_dots(local_x, local_y, BASE_DOT_RADIUS, &cols)
                        {
                            fg
                        } else if sd >= -1.0 {
                            border_col
                        } else {
                            BRAND_SQUIRCLE_BG_RGBA
                        };
                        sum_a += 1.0;
                        sum_r += col.r as f32;
                        sum_g += col.g as f32;
                        sum_b += col.b as f32;
                    }
                }
            }

            let alpha_cov = sum_a * INV_N;
            if alpha_cov > 0.0 {
                let idx = (py * s + px) * 4;
                out[idx] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (alpha_cov * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::TrayCallSummary;

    fn sample_call(phase: TrayCallPhase) -> TrayCallSummary {
        TrayCallSummary {
            account_id: "acc-1".to_string(),
            account_label: "Work".to_string(),
            call_id: "c-1".to_string(),
            peer: "605@asterisk".to_string(),
            phase,
            is_focused: true,
        }
    }

    fn sample_px_argb(buf: &[u8], side: u32, svg_x: f32, svg_y: f32) -> [u8; 4] {
        let fx = (svg_x - TRAY_HANDSET_CENTER_X) / TRAY_HANDSET_SPAN + 0.5;
        let fy = (svg_y - TRAY_HANDSET_CENTER_Y) / TRAY_HANDSET_SPAN + 0.5;
        let px = ((fx * side as f32).floor() as isize).clamp(0, side as isize - 1) as usize;
        let py = ((fy * side as f32).floor() as isize).clamp(0, side as isize - 1) as usize;
        let idx = (py * side as usize + px) * 4;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    #[test]
    fn tray_handset_visual_covers_all_variant_a_states() {
        let offline = TrayState::default();
        assert!(!tray_state_needs_animation(&offline));
        assert_eq!(
            resolve_tray_handset_visual(&offline, 0),
            TrayHandsetVisual {
                handset_color: TRAY_DIM_GRAY_RGBA,
                handset_filled: false,
                badge_dot: None,
            }
        );

        let registering = TrayState {
            online_accounts: 0,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        assert!(tray_state_needs_animation(&registering));
        let reg_0 = resolve_tray_handset_visual(&registering, 0);
        let reg_3 = resolve_tray_handset_visual(&registering, 3);
        assert!(!reg_0.handset_filled);
        assert_eq!(reg_0.handset_color, TRAY_DIM_GRAY_RGBA);
        assert_eq!(reg_3.handset_color, TRAY_ONLINE_GREEN_RGBA);

        let online_idle = TrayState {
            online_accounts: 1,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        assert!(!tray_state_needs_animation(&online_idle));
        assert_eq!(
            resolve_tray_handset_visual(&online_idle, 0),
            TrayHandsetVisual {
                handset_color: TRAY_ONLINE_GREEN_RGBA,
                handset_filled: false,
                badge_dot: None,
            }
        );

        let online_missed = TrayState {
            unread_missed_calls: 2,
            ..online_idle.clone()
        };
        assert_eq!(
            resolve_tray_handset_visual(&online_missed, 0).badge_dot,
            Some(BRAND_ORANGE_B_RGBA)
        );

        let online_mwi = TrayState {
            unread_voicemails: 1,
            ..online_idle.clone()
        };
        assert_eq!(
            resolve_tray_handset_visual(&online_mwi, 0).badge_dot,
            Some(BRAND_ORANGE_B_RGBA)
        );

        let dnd = TrayState {
            do_not_disturb: true,
            ..online_mwi
        };
        assert_eq!(
            resolve_tray_handset_visual(&dnd, 0),
            TrayHandsetVisual {
                handset_color: BRAND_BLUE_M_RGBA,
                handset_filled: false,
                badge_dot: None,
            }
        );

        let err = TrayState {
            has_error: true,
            ..online_idle.clone()
        };
        assert_eq!(
            resolve_tray_handset_visual(&err, 0).handset_color,
            TRAY_ERROR_RED_RGBA
        );

        let incoming = TrayState {
            calls: vec![sample_call(TrayCallPhase::Incoming)],
            ..online_idle.clone()
        };
        assert!(tray_state_needs_animation(&incoming));
        assert_eq!(
            resolve_tray_handset_visual(&incoming, 0),
            TrayHandsetVisual {
                handset_color: TRAY_ONLINE_GREEN_RGBA,
                handset_filled: true,
                badge_dot: Some(BRAND_BLUE_M_RGBA),
            }
        );
        assert_eq!(
            resolve_tray_handset_visual(&incoming, 2),
            TrayHandsetVisual {
                handset_color: TRAY_ONLINE_GREEN_RGBA,
                handset_filled: false,
                badge_dot: None,
            }
        );

        let outbound = TrayState {
            calls: vec![sample_call(TrayCallPhase::OutboundRinging)],
            ..online_idle.clone()
        };
        assert!(tray_state_needs_animation(&outbound));
        assert_eq!(
            resolve_tray_handset_visual(&outbound, 0),
            TrayHandsetVisual {
                handset_color: BRAND_ORANGE_B_RGBA,
                handset_filled: true,
                badge_dot: Some(BRAND_BLUE_M_RGBA),
            }
        );

        let active = TrayState {
            in_call: true,
            calls: vec![sample_call(TrayCallPhase::Active)],
            ..online_idle.clone()
        };
        assert!(!tray_state_needs_animation(&active));
        assert_eq!(
            resolve_tray_handset_visual(&active, 0),
            TrayHandsetVisual {
                handset_color: BRAND_ORANGE_B_RGBA,
                handset_filled: true,
                badge_dot: Some(BRAND_BLUE_M_RGBA),
            }
        );

        let muted = TrayState {
            muted: true,
            ..active
        };
        assert_eq!(
            resolve_tray_handset_visual(&muted, 0),
            TrayHandsetVisual {
                handset_color: BRAND_ORANGE_B_RGBA,
                handset_filled: true,
                badge_dot: Some(TRAY_ERROR_RED_RGBA),
            }
        );

        let held = TrayState {
            in_call: true,
            calls: vec![sample_call(TrayCallPhase::OnHold {
                local_hold: true,
                remote_hold: false,
            })],
            ..online_idle
        };
        assert_eq!(
            resolve_tray_handset_visual(&held, 0),
            TrayHandsetVisual {
                handset_color: TRAY_HOLD_AMBER_RGBA,
                handset_filled: true,
                badge_dot: Some(TRAY_HOLD_AMBER_RGBA),
            }
        );
    }

    #[test]
    fn handset_tessellation_renders_hollow_vs_filled_and_top_right_dot() {
        // Idle online: hollow handset, transparent interior, transparent dot position.
        let idle = TrayHandsetVisual {
            handset_color: TRAY_ONLINE_GREEN_RGBA,
            handset_filled: false,
            badge_dot: None,
        };
        let idle_buf = render_tray_handset_argb32(48, &idle);
        assert_eq!(idle_buf.len(), 48 * 48 * 4);
        assert_eq!(idle_buf[0], 0);
        // Rim pixel at (79, 177) should be opaque green.
        let rim = sample_px_argb(&idle_buf, 48, 79.0, 177.0);
        assert_eq!(rim[0], 255);
        assert_eq!(rim[1..4], [46, 194, 126]);
        // Hollow interior pixel at (94, 162) should be transparent when unfilled.
        let hollow_mid = sample_px_argb(&idle_buf, 48, 94.0, 162.0);
        assert_eq!(hollow_mid[0], 0);
        // Top-right status dot center (196, 60) should be empty when badge_dot is None.
        assert_eq!(sample_px_argb(&idle_buf, 48, 196.0, 60.0)[0], 0);

        // Active call: filled orange handset + blue top-right dot.
        let in_call = TrayHandsetVisual {
            handset_color: BRAND_ORANGE_B_RGBA,
            handset_filled: true,
            badge_dot: Some(BRAND_BLUE_M_RGBA),
        };
        let call_buf = render_tray_handset_argb32(48, &in_call);
        let filled_mid = sample_px_argb(&call_buf, 48, 94.0, 162.0);
        assert_eq!(filled_mid, [255, 233, 84, 32]);
        let dot_mid = sample_px_argb(&call_buf, 48, 196.0, 60.0);
        assert_eq!(dot_mid, [255, 98, 160, 234]);
    }

    #[test]
    fn squircle_preserves_original_15_over_128_margins_in_yaru_tile() {
        let squircle128 = render_app_squircle_rgba(128);
        assert_eq!(squircle128.len(), 128 * 128 * 4);
        // Outer 8px padding is transparent.
        assert_eq!(squircle128[3], 0);
        assert_eq!(squircle128[(4 * 128 + 4) * 4 + 3], 0);
        // Inner `112x112` tile starts around px=8..120; exact center (64, 64) maps to local (64, 64) -> blue dot!
        let center = (64 * 128 + 64) * 4;
        assert_eq!(
            &squircle128[center..center + 4],
            &[
                BRAND_BLUE_M_RGBA.r,
                BRAND_BLUE_M_RGBA.g,
                BRAND_BLUE_M_RGBA.b,
                255
            ]
        );
        // Scaled top `b` dot at local (22, 43) -> outer (27.25, 45.625); check (27, 46) is orange.
        let b_top = (46 * 128 + 27) * 4;
        assert_eq!(
            &squircle128[b_top..b_top + 4],
            &[
                BRAND_ORANGE_B_RGBA.r,
                BRAND_ORANGE_B_RGBA.g,
                BRAND_ORANGE_B_RGBA.b,
                255
            ]
        );
        // Exact 15px margin left of `(22 - 7 = 15)` -> outer `8 + 15 * 0.875 = 21.125`; px=16 should be `#252C2E` bg.
        let margin_px = (64 * 128 + 16) * 4;
        assert_eq!(
            &squircle128[margin_px..margin_px + 4],
            &[
                BRAND_SQUIRCLE_BG_RGBA.r,
                BRAND_SQUIRCLE_BG_RGBA.g,
                BRAND_SQUIRCLE_BG_RGBA.b,
                255
            ]
        );
    }
}
