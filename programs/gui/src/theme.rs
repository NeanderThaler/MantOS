use crate::canvas::Color;

/// Shared colors for applications using the Nightfall desktop style.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    pub background: Color,
    pub surface: Color,
    pub surface_active: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub border: Color,
    pub selection: Color,
    pub error: Color,
}

impl Theme {
    pub const NIGHTFALL: Self = Self {
        background: [0x07, 0x11, 0x0f],
        surface: [0x17, 0x45, 0x34],
        surface_active: [0x2b, 0x63, 0x49],
        text: [0xf1, 0xf7, 0xee],
        muted: [0xa4, 0xb8, 0xaf],
        accent: [0xbc, 0xfa, 0x73],
        border: [0x4b, 0x7f, 0x56],
        selection: [0x2b, 0x63, 0x49],
        error: [0xfa, 0x73, 0x73],
    };
}
