//! Full-screen, borderless UI: every screen is a centred column of text with a
//! single line of key hints at the bottom.

mod home;
mod play;
mod rec;
mod settings;

use ratatui::{
    layout::{Alignment, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::tui::{theme, ActiveTab, App, NavigationLevel, PlayFocus, PlayView, RecField};

pub(crate) use play::play_list_rows;

pub(crate) fn render(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let body = body_area(area);

    match app.navigation_level {
        NavigationLevel::TabSelect => home::render_home(body, frame, app),
        NavigationLevel::TabContent => match app.active_tab {
            ActiveTab::Play => play::render_play(body, frame, app),
            ActiveTab::Rec => rec::render_rec(body, frame, app),
            ActiveTab::Settings => settings::render_settings(body, frame, app),
            ActiveTab::About => home::render_about(body, frame),
        },
    }

    render_hints(footer_area(area), frame, &hints(app));
}

/// Rows of braille for the waveforms in Play and Rec (4 dots each).
const WAVEFORM_ROWS: u16 = 6;

/// Everything above the hint line.
fn body_area(area: Rect) -> Rect {
    Rect {
        height: area.height.saturating_sub(1),
        ..area
    }
}

fn footer_area(area: Rect) -> Rect {
    Rect {
        y: area.bottom().saturating_sub(1),
        height: area.height.min(1),
        ..area
    }
}

/// A `max_width` x `max_height` box centred in `area`, keeping a small margin.
fn column(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = area
        .width
        .saturating_sub(4)
        .min(max_width)
        .max(area.width.min(20));
    let height = area
        .height
        .saturating_sub(2)
        .min(max_height)
        .max(area.height.min(8));
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// The `index`-th one-row strip of `area` (clipped to it).
fn row(area: Rect, index: u16) -> Rect {
    if index >= area.height {
        return Rect {
            y: area.bottom(),
            height: 0,
            ..area
        };
    }
    Rect {
        y: area.y + index,
        height: 1,
        ..area
    }
}

/// Draws `left` flush left and `right` flush right on one row.
fn split_line(frame: &mut ratatui::Frame<'_>, area: Rect, left: Line<'_>, right: Line<'_>) {
    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), area);
}

type Hint = (&'static str, &'static str);

fn hints(app: &App) -> Vec<Hint> {
    match app.navigation_level {
        NavigationLevel::TabSelect => vec![("↑↓", "select"), ("enter", "open"), ("q", "quit")],
        NavigationLevel::TabContent => match app.active_tab {
            ActiveTab::Play => match (&app.play_view, app.play_focus) {
                (PlayView::Browser, PlayFocus::Filter) if app.play_filter.is_empty() => vec![
                    ("type", "search"),
                    ("↓", "files"),
                    ("⌫", "up a folder"),
                    ("esc", "home"),
                ],
                (PlayView::Browser, PlayFocus::Filter) => vec![
                    ("type", "search"),
                    ("↓", "files"),
                    ("⌫", "delete"),
                    ("esc", "clear"),
                ],
                (PlayView::Browser, PlayFocus::List) => vec![
                    ("↑↓", "move"),
                    ("pgup pgdn", "page"),
                    ("enter", "open"),
                    ("/", "search"),
                    ("⌫", "up"),
                    ("esc", "home"),
                ],
                (PlayView::Preview(_), _) => vec![
                    (
                        "space",
                        if app.is_playback_finished() {
                            "replay"
                        } else if app.is_playback_paused() {
                            "resume"
                        } else {
                            "pause"
                        },
                    ),
                    ("←→", "scrub"),
                    ("↑↓", "±1s"),
                    ("⇧↑↓", "3s"),
                    ("⌥↑↓", "10s"),
                    (
                        "l",
                        if app.is_playback_looping() {
                            "loop off"
                        } else {
                            "loop"
                        },
                    ),
                    ("esc", "back"),
                ],
                (PlayView::PreviewError { .. }, _) => vec![("esc", "back to files")],
            },
            ActiveTab::Rec if app.rec_discard_prompt.is_some() => {
                vec![("←→", "choose"), ("enter", "confirm"), ("esc", "keep")]
            }
            ActiveTab::Rec if app.recording_session.is_some() => vec![
                (
                    "space",
                    if app.is_recording_paused() {
                        "resume"
                    } else {
                        "pause"
                    },
                ),
                ("enter", "save"),
                ("esc", "discard"),
            ],
            ActiveTab::Rec if app.rec_focus == RecField::Name => vec![
                ("type", "file name"),
                ("←→", "cursor"),
                ("↓", "options"),
                ("enter", "record"),
                ("esc", "home"),
            ],
            ActiveTab::Rec => vec![
                ("↑↓", "move"),
                ("←→", "change"),
                ("enter", "record"),
                ("esc", "home"),
            ],
            ActiveTab::Settings if app.device_settings.is_selecting_device() => vec![
                ("↑↓", "device"),
                ("enter", "done"),
                ("r", "rescan"),
                ("esc", "back"),
            ],
            ActiveTab::Settings => vec![
                ("↑↓", "choose"),
                ("enter", "change"),
                ("r", "rescan"),
                ("esc", "home"),
            ],
            ActiveTab::About => vec![("esc", "home")],
        },
    }
}

fn render_hints(area: Rect, frame: &mut ratatui::Frame<'_>, hints: &[Hint]) {
    let mut spans = Vec::new();
    for (index, (key, action)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("   ", theme::faint()));
        }
        spans.push(Span::styled(*key, theme::text()));
        spans.push(Span::styled(format!(" {action}"), theme::dim()));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
        area,
    );
}
