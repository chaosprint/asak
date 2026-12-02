use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    symbols,
    text::{Line, Span},
    widgets::{canvas::Canvas, Block, BorderType, Clear, Padding, Paragraph},
};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{column, row, split_line, WAVEFORM_ROWS};
use crate::tui::{
    build_waveform_cache_mono, char_to_byte_index, display_dir, draw_waveform, format_channels,
    format_duration, format_sample_rate, text_width, theme, truncate_end, truncate_start, App,
    DiscardPrompt, RecordingSession, BRAILLE_PIXELS_PER_CELL_X, BRAILLE_PIXELS_PER_CELL_Y,
    RECENT_WAVEFORM_VIEW_SECONDS, WAVEFORM_BAR_GAP_DOTS, WAVEFORM_BAR_WIDTH_DOTS,
};

const REC_WIDTH: u16 = 72;
const REC_HEIGHT: u16 = 14;
const LABEL_WIDTH: usize = 10;

/// True for half of every second; drives the cursor and the recording dot.
fn blink_on() -> bool {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| (duration.as_millis() / 500) % 2 == 0)
        .unwrap_or(true)
}

pub(super) fn render_rec(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    match &app.recording_session {
        Some(session) => {
            // While asking, the waveform steps aside so the card stands alone.
            render_recording(area, frame, session, app.rec_discard_prompt.is_none());
            if let Some(prompt) = &app.rec_discard_prompt {
                render_discard_prompt(area, frame, prompt, session);
            }
        }
        None => render_ready(area, frame, app),
    }
}

fn field(label: &str, value: String, value_style: Style) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<LABEL_WIDTH$}"), theme::dim()),
        Span::styled(value, value_style),
    ])
}

fn render_ready(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let col = column(area, REC_WIDTH, REC_HEIGHT);
    let width = col.width as usize;

    // Only say something when there is something to say: finishing the last take.
    let status = match &app.pending_recording_stop {
        Some(pending) if pending.discard => Line::from(Span::styled("discarding…", theme::dim())),
        Some(_) => Line::from(Span::styled("saving…", theme::accent())),
        None => Line::default(),
    };
    split_line(
        frame,
        row(col, 0),
        Line::from(Span::styled("record", theme::accent_bold())),
        status,
    );

    frame.render_widget(
        Paragraph::new(Span::styled("file name", theme::dim())),
        row(col, 2),
    );

    // The file name with a blinking block cursor, then an accent underline.
    let name = &app.rec_file_name;
    let cursor_byte = char_to_byte_index(name, app.rec_cursor_position);
    let next_char = name[cursor_byte..].chars().next();
    let after_start = cursor_byte + next_char.map(char::len_utf8).unwrap_or(0);
    let under_cursor = next_char
        .map(String::from)
        .unwrap_or_else(|| " ".to_string());
    let cursor_style = if blink_on() {
        theme::cursor()
    } else {
        theme::strong()
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("› ", theme::accent()),
            Span::styled(name[..cursor_byte].to_string(), theme::strong()),
            Span::styled(under_cursor, cursor_style),
            Span::styled(name[after_start..].to_string(), theme::strong()),
        ])),
        row(col, 3),
    );

    // Input device, switchable with ↑↓ before recording starts.
    let settings = &app.device_settings;
    let device_count = settings.input_devices.len();
    let switcher = if device_count > 1 {
        Line::from(vec![
            Span::styled("↑↓  ", theme::faint()),
            Span::styled(
                format!("{} / {device_count}", settings.selected_input + 1),
                theme::dim(),
            ),
        ])
    } else {
        Line::default()
    };
    let device = settings.selected_input_name().unwrap_or("no input device");
    split_line(
        frame,
        row(col, 5),
        field(
            "input",
            truncate_end(device, width.saturating_sub(LABEL_WIDTH + 12)),
            theme::strong(),
        ),
        switcher,
    );

    let mut next = 7;
    if let Some(path) = &app.last_recording_path {
        frame.render_widget(
            Paragraph::new(field(
                "saved",
                truncate_start(&display_dir(path), width.saturating_sub(LABEL_WIDTH)),
                theme::accent(),
            )),
            row(col, next),
        );
        next += 1;
    }
    if let Some(message) = &app.recording_error {
        frame.render_widget(
            Paragraph::new(field(
                "error",
                truncate_end(message, width.saturating_sub(LABEL_WIDTH)),
                theme::error(),
            )),
            row(col, next),
        );
    }
}

fn render_recording(
    area: Rect,
    frame: &mut ratatui::Frame<'_>,
    session: &RecordingSession,
    show_monitor: bool,
) {
    let col = column(area, REC_WIDTH, REC_HEIGHT);
    let width = col.width as usize;
    let [title, meta, _, monitor, _, scale] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(WAVEFORM_ROWS),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(col);

    let elapsed = format_duration(session.recorded_seconds() as f32);
    let state = if session.is_paused() {
        Span::styled("paused  ", theme::dim())
    } else {
        Span::styled(if blink_on() { "● " } else { "  " }, theme::accent())
    };
    split_line(
        frame,
        title,
        Line::from(Span::styled("record", theme::accent_bold())),
        Line::from(vec![state, Span::styled(elapsed, theme::strong())]),
    );

    let details = format!(
        "{} · {} · {}",
        session.device_name,
        format_sample_rate(session.sample_rate),
        format_channels(session.channels)
    );
    let details = truncate_end(&details, width / 2);
    split_line(
        frame,
        meta,
        Line::from(Span::styled(
            truncate_start(
                &display_dir(&session.output_path),
                width.saturating_sub(text_width(&details) + 2),
            ),
            theme::dim(),
        )),
        Line::from(Span::styled(details, theme::dim())),
    );

    if !show_monitor {
        return;
    }

    // The last few seconds, filling from the left, then scrolling with the
    // newest audio at the right edge.
    let window_frames =
        ((session.sample_rate * RECENT_WAVEFORM_VIEW_SECONDS).round() as usize).max(1);
    let dot_width = monitor.width as usize * BRAILLE_PIXELS_PER_CELL_X;
    let dot_height = monitor.height as usize * BRAILLE_PIXELS_PER_CELL_Y;
    let bucket_count =
        (dot_width + WAVEFORM_BAR_GAP_DOTS) / (WAVEFORM_BAR_WIDTH_DOTS + WAVEFORM_BAR_GAP_DOTS);
    let (levels, head) =
        build_recent_monitor_levels(&session.recent_samples, window_frames, bucket_count);
    frame.render_widget(
        Canvas::default()
            .marker(symbols::Marker::Braille)
            .x_bounds([0.0, dot_width.max(1) as f64 - 1.0])
            .y_bounds([0.0, dot_height.max(1) as f64 - 1.0])
            .paint(move |ctx| draw_waveform(ctx, &levels, head, dot_width, dot_height)),
        monitor,
    );

    split_line(
        frame,
        scale,
        Line::from(Span::styled(
            format!("−{}s", RECENT_WAVEFORM_VIEW_SECONDS as u32),
            theme::faint(),
        )),
        Line::from(Span::styled("now", theme::faint())),
    );
}

const PROMPT_WIDTH: u16 = 40;
const PROMPT_HEIGHT: u16 = 8;

/// A small framed card over the recording: "discard this take?" with
/// keep / discard, keep highlighted by default.
fn render_discard_prompt(
    area: Rect,
    frame: &mut ratatui::Frame<'_>,
    prompt: &DiscardPrompt,
    session: &RecordingSession,
) {
    let width = PROMPT_WIDTH.min(area.width);
    let height = PROMPT_HEIGHT.min(area.height);
    let card = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::faint())
        .padding(Padding::new(2, 2, 1, 0));
    let inner = block.inner(card);
    frame.render_widget(Clear, card);
    frame.render_widget(block, card);

    let choice = |label: &'static str, selected: bool| -> [Span<'static>; 2] {
        if selected {
            [
                Span::styled("▸ ", theme::accent()),
                Span::styled(label, theme::accent_bold()),
            ]
        } else {
            [Span::raw("  "), Span::styled(label, theme::text())]
        }
    };
    let mut choices = Vec::new();
    choices.extend(choice("keep", !prompt.discard_selected));
    choices.push(Span::raw("      "));
    choices.extend(choice("discard", prompt.discard_selected));

    let length = format_duration(session.recorded_seconds() as f32);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled("discard this take?", theme::strong())),
            Line::from(Span::styled(
                format!("{length} will be deleted"),
                theme::dim(),
            )),
            Line::default(),
            Line::from(choices),
        ]),
        inner,
    );
}

/// Levels for the most recent `window_frames` samples spread over
/// `bucket_count` bars, and the index just past the newest bar.
fn build_recent_monitor_levels(
    samples: &[f32],
    window_frames: usize,
    bucket_count: usize,
) -> (Vec<f32>, usize) {
    if bucket_count == 0 {
        return (Vec::new(), 0);
    }

    let visible = &samples[samples.len().saturating_sub(window_frames)..];
    if visible.is_empty() {
        return (vec![0.0; bucket_count], 0);
    }

    let filled = ((visible.len() as f64 / window_frames.max(1) as f64) * bucket_count as f64).ceil()
        as usize;
    let filled = filled.clamp(1, bucket_count);

    let mut levels = build_waveform_cache_mono(visible, filled);
    levels.resize(bucket_count, 0.0);
    (levels, filled)
}
