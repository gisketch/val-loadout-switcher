//! Colors. One dark theme, tuned to sit nicely next to the Riot Client.

use gpui::{Hsla, hsla, rgb};

fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

pub fn alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

pub fn bg() -> Hsla {
    hex(0x0C0E13)
}
pub fn surface() -> Hsla {
    hex(0x14171F)
}
pub fn surface_hi() -> Hsla {
    hex(0x1A1E28)
}
pub fn field() -> Hsla {
    hex(0x0F1218)
}
pub fn border() -> Hsla {
    hex(0x232838)
}
pub fn border_hi() -> Hsla {
    hex(0x343B52)
}
pub fn text() -> Hsla {
    hex(0xEDEFF5)
}
pub fn muted() -> Hsla {
    hex(0x9097AD)
}
pub fn faint() -> Hsla {
    hex(0x5B6179)
}
pub fn accent() -> Hsla {
    hex(0xFF5A66)
}
pub fn accent_hi() -> Hsla {
    hex(0xFF737D)
}
pub fn green() -> Hsla {
    hex(0x3DDC97)
}
pub fn amber() -> Hsla {
    hex(0xFFB547)
}
pub fn red() -> Hsla {
    hex(0xFF5C5C)
}

/// Avatar hues people can pick for their profile.
pub const HUES: [f32; 8] = [0.99, 0.06, 0.12, 0.30, 0.47, 0.57, 0.72, 0.87];

pub fn avatar(hue: f32) -> Hsla {
    hsla(hue, 0.85, 0.62, 1.)
}

pub fn avatar_deep(hue: f32) -> Hsla {
    hsla((hue + 0.04) % 1.0, 0.75, 0.42, 1.)
}
