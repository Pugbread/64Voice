//! Colours of the settings window.

use super::canvas::Color;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub is_dark: bool,
    pub window: Color,
    pub sidebar: Color,
    pub card: Color,
    pub border: Color,
    pub text: Color,
    pub secondary: Color,
    pub accent: Color,
    /// Text and marks on top of `accent`.
    pub on_accent: Color,
    /// Buttons and text fields.
    pub control: Color,
    pub control_border: Color,
    pub hover: Color,
    pub good: Color,
    pub warning: Color,
    pub bad: Color,
}

impl Theme {
    pub const LIGHT: Self = Self {
        is_dark: false,
        window: Color::hex(0xF7_F7_F8),
        sidebar: Color::hex(0xEE_EE_F0),
        card: Color::hex(0xFF_FF_FF),
        border: Color::hex(0xE2_E2_E6),
        text: Color::hex(0x1B_1B_1F),
        secondary: Color::hex(0x63_63_6B),
        accent: Color::hex(0x4F_46_E5),
        on_accent: Color::hex(0xFF_FF_FF),
        control: Color::hex(0xFF_FF_FF),
        control_border: Color::hex(0xB9_B9_C2),
        hover: Color::hex(0xF1_F1_F4),
        good: Color::hex(0x15_80_3D),
        warning: Color::hex(0xB4_53_09),
        bad: Color::hex(0xC8_1E_1E),
    };

    pub const DARK: Self = Self {
        is_dark: true,
        window: Color::hex(0x1C_1C_1F),
        sidebar: Color::hex(0x16_16_19),
        card: Color::hex(0x26_26_2A),
        border: Color::hex(0x36_36_3C),
        text: Color::hex(0xF4_F4_F6),
        secondary: Color::hex(0xA6_A6_B0),
        accent: Color::hex(0x81_8C_F8),
        on_accent: Color::hex(0x12_12_1A),
        control: Color::hex(0x30_30_36),
        control_border: Color::hex(0x5C_5C_66),
        hover: Color::hex(0x2F_2F_35),
        good: Color::hex(0x4A_DE_80),
        warning: Color::hex(0xFB_BF_24),
        bad: Color::hex(0xF8_71_71),
    };

    /// For the high-contrast modes: only the colours the user chose.
    pub fn high_contrast(window: Color, text: Color, highlight: Color, highlight_text: Color) -> Self {
        Self {
            is_dark: window.r + window.g + window.b < 1.5,
            window,
            sidebar: window,
            card: window,
            border: text,
            text,
            secondary: text,
            accent: highlight,
            on_accent: highlight_text,
            control: window,
            control_border: text,
            hover: window,
            good: text,
            warning: text,
            bad: text,
        }
    }
}
