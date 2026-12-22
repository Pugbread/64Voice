//! The notch: the pill that appears at the cursor while dictating.

pub mod layout;
pub mod motion;
pub mod paint;
pub mod spring;

/// What the notch shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Listening,
    Transcribing,
    Done,
    Error(String),
}
