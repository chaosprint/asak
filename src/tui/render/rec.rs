use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::Style,
    symbols,
    text::{Line, Span},
    widgets::{canvas::Canvas, Block, BorderType, Clear, Padding, Paragraph},
};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::{column, row, split_line, WAVEFORM_ROWS};
use crate::tui::{
    build_waveform_cache_mono, char_to_byte_index, display_dir, draw_waveform, format_channels,
    format_duration, format_sample_rate, meter_rows, render_level_meter, text_width, theme,
    truncate_end, truncate_start, App, DiscardPrompt, RecField, RecordingSession,
    BRAILLE_PIXELS_PER_CELL_X, BRAILLE_PIXELS_PER_CELL_Y, RECENT_WAVEFORM_VIEW_SECONDS,
    WAVEFORM_BAR_GAP_DOTS, WAVEFORM_BAR_WIDTH_DOTS,
};

const REC_WIDTH: u16 = 72;
const REC_HEIGHT: u16 = 14;
/// While recording: header, waveform, time scale and level meter.
const RECORDING_HEIGHT: u16 = 16;
const LABEL_WIDTH: usize = 13;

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

/// Rows the level of the input being chosen takes.
pub(super) fn input_level_rows(app: &App) -> u16 {
    app.input_preview
        .as_ref()
        .map_or(1, |preview| meter_rows(preview.meter.peaks.len()))
}

/// The live level of the input being chosen, or why there is none.
pub(super) fn render_input_level(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    if let Some(preview) = &app.input_preview {
        render_level_meter(
            area,
            frame.buffer_mut(),
            &preview.meter.levels(Instant::now()),
        );
        return;
    }
    let (message, style) = match app.input_preview_failure() {
        Some(message) => (message, theme::error()),
        None => ("—", theme::faint()),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_end(message, area.width as usize),
            style,
        )),
        area,
    );
}

fn render_ready(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let level_rows = input_level_rows(app);
    let col = column(area, REC_WIDTH, REC_HEIGHT + level_rows);
    let width = col.width as usize;
    let focus = app.rec_focus;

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

    let name_focused = focus == RecField::Name;
    frame.render_widget(
        Paragraph::new(Span::styled("file name", label_style(name_focused))),
        row(col, 2),
    );

    // The file name, with a blinking block cursor while it has focus.
    let name = &app.rec_file_name;
    let cursor_byte = char_to_byte_index(name, app.rec_cursor_position);
    let next_char = name[cursor_byte..].chars().next();
    let after_start = cursor_byte + next_char.map(char::len_utf8).unwrap_or(0);
    let under_cursor = next_char
        .map(String::from)
        .unwrap_or_else(|| " ".to_string());
    let cursor_style = if name_focused && blink_on() {
        theme::cursor()
    } else {
        theme::strong()
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "› ",
                if name_focused {
                    theme::accent()
                } else {
                    theme::faint()
                },
            ),
            Span::styled(name[..cursor_byte].to_string(), theme::strong()),
            Span::styled(under_cursor, cursor_style),
            Span::styled(name[after_start..].to_string(), theme::strong()),
        ])),
        row(col, 3),
    );

    let settings = &app.device_settings;
    let options = &app.rec_options;
    let caps = app.rec_caps.as_ref();
    let value_width = width.saturating_sub(LABEL_WIDTH + 12);

    let device_count = settings.input_devices.len();
    let position = if device_count > 1 {
        format!("{} / {device_count}", settings.selected_input + 1)
    } else {
        String::new()
    };
    let device = settings.selected_input_name().unwrap_or("no input device");
    option_row(
        frame,
        row(col, 5),
        "input",
        truncate_end(device, value_width),
        focus == RecField::Input,
        device_count > 1,
        position,
    );

    // What the input hears right now, so the right one is easy to pick.
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!("{:<LABEL_WIDTH$}", "level"),
            theme::dim(),
        )),
        row(col, 6),
    );
    let level_area = Rect {
        x: col.x + LABEL_WIDTH as u16,
        y: col.y + 6,
        width: col.width.saturating_sub(LABEL_WIDTH as u16),
        height: level_rows,
    };
    render_input_level(level_area, frame, app);
    let shift = level_rows;

    option_row(
        frame,
        row(col, 6 + shift),
        "sample rate",
        options
            .sample_rate
            .map(|rate| format_sample_rate(rate as f64))
            .unwrap_or_else(|| "—".to_string()),
        focus == RecField::SampleRate,
        caps.is_some_and(|caps| caps.rates.len() > 1),
        String::new(),
    );

    option_row(
        frame,
        row(col, 7 + shift),
        "bit depth",
        options.wav_depth.label().to_string(),
        focus == RecField::BitDepth,
        true,
        String::new(),
    );

    // What a minute of this costs on disk, and the sum behind it.
    if let Some(caps) = caps {
        if let Some((size, how)) = options.minute_size_label(caps.channels) {
            let channels = format_channels(caps.channels);
            let left = format!("{size} · {channels}");
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(format!("{:<LABEL_WIDTH$}", "size"), theme::dim()),
                    Span::styled(left.clone(), theme::text()),
                ])),
                row(col, 9 + shift),
            );
            let room = width.saturating_sub(LABEL_WIDTH + text_width(&left) + 2);
            if text_width(&how) <= room {
                frame.render_widget(
                    Paragraph::new(Span::styled(how, theme::faint())).alignment(Alignment::Right),
                    row(col, 9 + shift),
                );
            }
        }
    }

    let mut next = 11 + shift;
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

fn label_style(focused: bool) -> Style {
    if focused {
        theme::accent()
    } else {
        theme::dim()
    }
}

/// "label   value" with ‹ › round the value while it has focus and can
/// change, and `note` on the right.
fn option_row(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    label: &str,
    value: String,
    focused: bool,
    changeable: bool,
    note: String,
) {
    let arrows = focused && changeable;
    let mut spans = vec![Span::styled(
        format!("{label:<LABEL_WIDTH$}"),
        label_style(focused),
    )];
    if arrows {
        spans.push(Span::styled("‹ ", theme::accent()));
    }
    spans.push(Span::styled(value, theme::strong()));
    if arrows {
        spans.push(Span::styled(" ›", theme::accent()));
    }
    split_line(
        frame,
        area,
        Line::from(spans),
        Line::from(Span::styled(note, theme::dim())),
    );
}

fn render_recording(
    area: Rect,
    frame: &mut ratatui::Frame<'_>,
    session: &RecordingSession,
    show_monitor: bool,
) {
    let meter_height = meter_rows(session.channels);
    let col = column(area, REC_WIDTH, RECORDING_HEIGHT + meter_height - 1);
    let width = col.width as usize;
    let [title, meta, _, monitor, _, scale, _, meter] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(WAVEFORM_ROWS),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(meter_height),
    ])
    .areas(col);

    let elapsed = format_duration(session.recorded_seconds() as f32);
    let state = if session.is_paused() {
        Span::styled("paused  ", theme::dim())
    } else {
        Span::styled(if blink_on() { "● " } else { "  " }, theme::accent())
    };
    let status = Line::from(vec![state, Span::styled(elapsed, theme::strong())]);
    // The file name sits centred between the title and the clock, kept
    // clear of both on either side so it stays centred.
    let side = text_width("record").max(status.width()) + 2;
    let file_name = session
        .output_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    split_line(
        frame,
        title,
        Line::from(Span::styled("record", theme::accent_bold())),
        status,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_start(&file_name, width.saturating_sub(side * 2)),
            theme::text(),
        ))
        .alignment(Alignment::Center),
        title,
    );

    // The whole second row is the device; its name gives way first, so the
    // rate, channels and bit depth always show in full.
    let suffix = format!(
        " · {} · {} · {}",
        format_sample_rate(session.sample_rate),
        format_channels(session.channels),
        session.wav_depth.label()
    );
    let device_room = width.saturating_sub(text_width(&suffix)).max(8);
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(
                "{}{suffix}",
                truncate_end(&session.device_name, device_room)
            ),
            theme::dim(),
        )),
        meta,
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

    render_level_meter(
        meter,
        frame.buffer_mut(),
        &session.meter.levels(Instant::now()),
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
