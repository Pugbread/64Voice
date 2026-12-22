//! Drawing without a GPU: everything 64Voice shows is painted by the CPU into a bitmap, so it looks the same
//! over Remote Desktop, in virtual machines and with broken graphics drivers.

pub mod canvas;
pub mod icon;
pub mod png;
pub mod settings;
pub mod text;
pub mod theme;

pub use canvas::{Canvas, Color, Fill, Shape};
pub use text::Fonts;
pub use theme::Theme;
