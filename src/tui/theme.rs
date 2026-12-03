//! Palette: a grey scale plus one surf-blue accent, and red kept for the
//! clip light alone.
//!
//! 256-colour indexes are used instead of true colour so the palette looks the
//! same in terminals without 24-bit support (e.g. macOS Terminal).

use ratatui::style::{Color, Modifier, Style};

/// Brightest text: titles, values that matter, the playhead.
pub(crate) const STRONG: Color = Color::Indexed(255);
/// Regular text.
pub(crate) const TEXT: Color = Color::Indexed(250);
/// Secondary text: labels, metadata, hints.
pub(crate) const DIM: Color = Color::Indexed(244);
/// Barely there: separators, placeholders, inactive meter segments.
pub(crate) const FAINT: Color = Color::Indexed(238);
/// Surf blue (#87d7ff): selection, focus, played audio.
pub(crate) const ACCENT: Color = Color::Indexed(117);
/// Coral red (#ff5f5f): an input that clipped. Used for nothing else.
pub(crate) const CLIP: Color = Color::Indexed(203);
/// Text drawn on an accent background (the text cursor).
pub(crate) const ON_ACCENT: Color = Color::Indexed(234);

pub(crate) fn strong() -> Style {
    Style::default().fg(STRONG)
}

pub(crate) fn text() -> Style {
    Style::default().fg(TEXT)
}

pub(crate) fn dim() -> Style {
    Style::default().fg(DIM)
}

pub(crate) fn faint() -> Style {
    Style::default().fg(FAINT)
}

pub(crate) fn accent() -> Style {
    Style::default().fg(ACCENT)
}

/// Screen titles and the selected row.
pub(crate) fn accent_bold() -> Style {
    accent().add_modifier(Modifier::BOLD)
}

pub(crate) fn clip() -> Style {
    Style::default().fg(CLIP)
}

pub(crate) fn cursor() -> Style {
    Style::default().fg(ON_ACCENT).bg(ACCENT)
}

pub(crate) fn error() -> Style {
    Style::default().fg(STRONG).add_modifier(Modifier::BOLD)
}
