use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::Style,
    symbols,
    text::{Line, Span},
    widgets::{canvas::Canvas, Paragraph},
};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{column, row, split_line};
use crate::tui::{
    build_waveform_cache_mono, char_to_byte_index, display_dir, draw_waveform, format_channels,
    format_duration, format_sample_rate, text_width, theme, truncate_end, truncate_start, App,
    RecordingSession, BRAILLE_PIXELS_PER_CELL_X, BRAILLE_PIXELS_PER_CELL_Y,
    RECENT_WAVEFORM_VIEW_SECONDS, WAVEFORM_BAR_GAP_DOTS, WAVEFORM_BAR_WIDTH_DOTS,
};

const REC_WIDTH: u16 = 100;
const REC_HEIGHT: u16 = 28;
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
        Some(session) => render_recording(area, frame, session),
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
    let col = column(area, REC_WIDTH.min(72), 14);
    let width = col.width as usize;

    // Only say something when there is something to say: finishing the last take.
    let status = if app.pending_recording_stop.is_some() {
        Line::from(Span::styled("saving…", theme::accent()))
    } else {
        Line::default()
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

fn render_recording(area: Rect, frame: &mut ratatui::Frame<'_>, session: &RecordingSession) {
    let col = column(area, REC_WIDTH, REC_HEIGHT);
    let width = col.width as usize;
    let [title, meta, _, monitor, _, timeline_label, timeline] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
    ])
    .areas(col);

    let elapsed = format_duration(session.started_at.elapsed().as_secs_f32());
    split_line(
        frame,
        title,
        Line::from(Span::styled("record", theme::accent_bold())),
        Line::from(vec![
            Span::styled(if blink_on() { "● " } else { "  " }, theme::accent()),
            Span::styled("rec  ", theme::accent()),
            Span::styled(elapsed.clone(), theme::strong()),
        ]),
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

    // Rolling monitor: the last few seconds, newest audio at the centre line.
    let window_frames =
        ((session.sample_rate * RECENT_WAVEFORM_VIEW_SECONDS).round() as usize).max(1);
    let dot_width = monitor.width as usize * BRAILLE_PIXELS_PER_CELL_X;
    let dot_height = monitor.height as usize * BRAILLE_PIXELS_PER_CELL_Y;
    let bucket_count =
        (dot_width + WAVEFORM_BAR_GAP_DOTS) / (WAVEFORM_BAR_WIDTH_DOTS + WAVEFORM_BAR_GAP_DOTS);
    let (levels, playhead) =
        build_recent_monitor_levels(&session.recent_samples, window_frames, bucket_count);
    frame.render_widget(
        Canvas::default()
            .marker(symbols::Marker::Braille)
            .x_bounds([0.0, dot_width.max(1) as f64 - 1.0])
            .y_bounds([0.0, dot_height.max(1) as f64 - 1.0])
            .paint(move |ctx| draw_waveform(ctx, &levels, playhead, dot_width, dot_height)),
        monitor,
    );

    // Whole take so far, squeezed into one strip.
    split_line(
        frame,
        timeline_label,
        Line::from(Span::styled("whole take", theme::faint())),
        Line::from(Span::styled(format!("00:00 – {elapsed}"), theme::faint())),
    );
    let dot_width = timeline.width as usize * BRAILLE_PIXELS_PER_CELL_X;
    let dot_height = timeline.height as usize * BRAILLE_PIXELS_PER_CELL_Y;
    let bucket_count =
        (dot_width + WAVEFORM_BAR_GAP_DOTS) / (WAVEFORM_BAR_WIDTH_DOTS + WAVEFORM_BAR_GAP_DOTS);
    let levels = build_waveform_cache_mono(&session.session_samples, bucket_count);
    let playhead = bucket_count.saturating_sub(1);
    frame.render_widget(
        Canvas::default()
            .marker(symbols::Marker::Braille)
            .x_bounds([0.0, dot_width.max(1) as f64 - 1.0])
            .y_bounds([0.0, dot_height.max(1) as f64 - 1.0])
            .paint(move |ctx| draw_waveform(ctx, &levels, playhead, dot_width, dot_height)),
        timeline,
    );
}

fn build_recent_monitor_levels(
    samples: &[f32],
    window_frames: usize,
    bucket_count: usize,
) -> (Vec<f32>, usize) {
    if bucket_count == 0 {
        return (Vec::new(), 0);
    }

    let playhead_index = bucket_count / 2;
    if samples.is_empty() {
        return (vec![0.0; bucket_count], playhead_index);
    }

    let history_frames = (window_frames / 2).max(1);
    let history_bucket_count = (playhead_index + 1).max(1);
    let visible_samples = if samples.len() > history_frames {
        &samples[samples.len() - history_frames..]
    } else {
        samples
    };

    let filled_bucket_count = (((visible_samples.len().min(history_frames)) as f32
        / history_frames as f32)
        * history_bucket_count as f32)
        .ceil() as usize;
    let filled_bucket_count = filled_bucket_count.clamp(1, history_bucket_count);

    let active_levels = build_waveform_cache_mono(visible_samples, filled_bucket_count);
    let mut levels = vec![0.0; bucket_count];
    levels[..filled_bucket_count].copy_from_slice(&active_levels);
    (levels, playhead_index)
}
