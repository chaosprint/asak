use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    symbols,
    text::{Line, Span},
    widgets::{canvas::Canvas, Paragraph, Wrap},
};

use super::{body_area, column, row, split_line, WAVEFORM_ROWS};
use crate::tui::{
    display_dir, draw_waveform, format_channels, format_duration, format_modified,
    format_sample_rate, format_size, meter_rows, playback_levels, render_level_meter,
    resample_levels, text_width, theme, truncate_end, truncate_start, App, AudioPreview,
    BrowserEntry, BrowserEntryKind, PlayFocus, PlayView, PlaybackSnapshot,
    BRAILLE_PIXELS_PER_CELL_X, BRAILLE_PIXELS_PER_CELL_Y, WAVEFORM_BAR_GAP_DOTS,
    WAVEFORM_BAR_WIDTH_DOTS,
};

const BROWSER_WIDTH: u16 = 88;
const BROWSER_HEIGHT: u16 = 30;
/// Title, gap, search, gap.
const BROWSER_HEADER_ROWS: u16 = 4;
const PREVIEW_WIDTH: u16 = 100;
const PREVIEW_HEIGHT: u16 = 15;
/// Room kept for the file's path before the output device's name is cut.
const MIN_PATH_WIDTH: usize = 24;

const MARKER_WIDTH: usize = 2;
const SIZE_WIDTH: usize = 9;
const DATE_WIDTH: usize = 12;
/// Right margin kept free for the ↑/↓ scroll hints.
const SCROLL_HINT_WIDTH: usize = 2;

fn browser_column(body: Rect) -> Rect {
    column(body, BROWSER_WIDTH, BROWSER_HEIGHT)
}

/// Number of list rows the browser shows on a screen of this size; also the
/// distance PageUp/PageDown move.
pub(crate) fn play_list_rows(screen: Rect) -> usize {
    let list = browser_column(body_area(screen))
        .height
        .saturating_sub(BROWSER_HEADER_ROWS);
    (list as usize).max(1)
}

pub(super) fn render_play(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    match &app.play_view {
        PlayView::Browser => render_browser(area, frame, app),
        PlayView::Preview(preview) => render_preview(
            area,
            frame,
            preview,
            playback_status(app),
            app.playback_snapshot(),
            app.playback_device(),
        ),
        PlayView::PreviewError { path, message } => {
            render_preview_error(area, frame, path, message)
        }
    }
}

fn render_browser(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let col = browser_column(area);
    let width = col.width as usize;
    let searching = app.play_focus == PlayFocus::Filter;

    // Title and current folder.
    let dir = truncate_start(&display_dir(&app.play_dir), width.saturating_sub(8));
    split_line(
        frame,
        row(col, 0),
        Line::from(Span::styled("play", theme::accent_bold())),
        Line::from(Span::styled(dir, theme::dim())),
    );

    // Search box: a prompt, the typed text and an underline, no frame.
    let mut search = vec![Span::styled(
        "› ",
        if searching {
            theme::accent()
        } else {
            theme::faint()
        },
    )];
    search.push(Span::styled(app.play_filter.clone(), theme::strong()));
    if searching {
        search.push(Span::styled(" ", theme::cursor()));
    }
    if app.play_filter.is_empty() {
        let placeholder = if searching {
            " type to search"
        } else {
            "press / to search"
        };
        search.push(Span::styled(placeholder, theme::faint()));
    }

    let total = count_items(app.play_entries.iter());
    let shown = count_items(app.visible_entries());
    let count = if app.play_filter.is_empty() {
        format!("{total} items")
    } else {
        format!("{shown} of {total}")
    };
    split_line(
        frame,
        row(col, 2),
        Line::from(search),
        Line::from(Span::styled(count, theme::dim())),
    );

    let list_area = Rect {
        y: col.y + BROWSER_HEADER_ROWS,
        height: col.height.saturating_sub(BROWSER_HEADER_ROWS),
        ..col
    };
    render_entries(list_area, frame, app);
}

/// Counts real items, leaving out the `..` row.
fn count_items<'a>(entries: impl Iterator<Item = &'a BrowserEntry>) -> usize {
    entries
        .filter(|entry| !matches!(entry.kind, BrowserEntryKind::Parent))
        .count()
}

fn render_entries(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let rows = area.height as usize;
    if rows == 0 {
        return;
    }

    let len = app.play_visible.len();
    if len == 0 {
        let message = if app.play_filter.is_empty() {
            "no folders or audio files here".to_string()
        } else {
            format!("nothing matches “{}”", app.play_filter)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(message, theme::dim())).alignment(Alignment::Center),
            row(area, 1),
        );
        return;
    }

    let selected = app.play_list_state.selected();
    // The state keeps the offset; re-clamp in case the terminal was resized.
    let mut offset = app.play_list_state.offset();
    if let Some(selected) = selected {
        if selected < offset {
            offset = selected;
        } else if selected >= offset + rows {
            offset = selected + 1 - rows;
        }
    }
    let offset = offset.min(len.saturating_sub(rows));

    let content_width = (area.width as usize).saturating_sub(SCROLL_HINT_WIDTH);
    let show_date = content_width >= 52;
    let show_size = content_width >= 36;
    let meta_width =
        if show_size { SIZE_WIDTH } else { 0 } + if show_date { 2 + DATE_WIDTH } else { 0 };
    let name_width = content_width
        .saturating_sub(MARKER_WIDTH + meta_width + 2)
        .max(4);
    let needle = app.play_filter.to_lowercase();

    for (line_index, entry) in app.visible_entries().skip(offset).take(rows).enumerate() {
        let is_selected =
            app.play_focus == PlayFocus::List && selected == Some(offset + line_index);
        let line = entry_line(
            entry,
            is_selected,
            &needle,
            name_width,
            show_size,
            show_date,
        );
        frame.render_widget(Paragraph::new(line), row(area, line_index as u16));
    }

    let hint_x = area.right().saturating_sub(1);
    if offset > 0 {
        frame.render_widget(
            Paragraph::new(Span::styled("↑", theme::dim())),
            Rect::new(hint_x, area.y, 1, 1),
        );
    }
    if offset + rows < len {
        frame.render_widget(
            Paragraph::new(Span::styled("↓", theme::dim())),
            Rect::new(hint_x, area.bottom() - 1, 1, 1),
        );
    }
}

fn entry_line(
    entry: &BrowserEntry,
    is_selected: bool,
    needle: &str,
    name_width: usize,
    show_size: bool,
    show_date: bool,
) -> Line<'static> {
    let label = match entry.kind {
        BrowserEntryKind::Parent => "../".to_string(),
        BrowserEntryKind::Directory => format!("{}/", entry.name),
        BrowserEntryKind::AudioFile => entry.name.clone(),
    };
    let label = truncate_end(&label, name_width);

    let (name_style, meta_style) = match (is_selected, &entry.kind) {
        (true, _) => (theme::accent_bold(), theme::text()),
        (false, BrowserEntryKind::Parent) => (theme::dim(), theme::dim()),
        (false, BrowserEntryKind::Directory) => (theme::strong(), theme::dim()),
        (false, BrowserEntryKind::AudioFile) => (theme::text(), theme::dim()),
    };
    let match_style = if is_selected {
        theme::accent_bold().add_modifier(Modifier::UNDERLINED)
    } else {
        theme::accent()
    };

    let mut spans = vec![Span::styled(
        if is_selected { "▸ " } else { "  " },
        theme::accent(),
    )];
    spans.extend(highlight_match(&label, needle, name_style, match_style));
    spans.push(Span::raw(
        " ".repeat(name_width.saturating_sub(text_width(&label)) + 2),
    ));

    if show_size {
        let size = entry.size.map(format_size).unwrap_or_default();
        spans.push(Span::styled(format!("{size:>SIZE_WIDTH$}"), meta_style));
    }
    if show_date {
        let date = entry.modified.map(format_modified).unwrap_or_default();
        spans.push(Span::styled(format!("  {date:>DATE_WIDTH$}"), meta_style));
    }
    Line::from(spans)
}

/// Splits `label` so the first case-insensitive match of `needle` gets
/// `match_style`.
fn highlight_match(
    label: &str,
    needle: &str,
    base: Style,
    match_style: Style,
) -> Vec<Span<'static>> {
    let lower = label.to_lowercase();
    // Byte offsets only line up when lowercasing kept every character's length.
    let found = (!needle.is_empty() && lower.len() == label.len())
        .then(|| lower.find(needle))
        .flatten()
        .filter(|start| {
            label.is_char_boundary(*start) && label.is_char_boundary(start + needle.len())
        });

    match found {
        Some(start) => {
            let end = start + needle.len();
            vec![
                Span::styled(label[..start].to_string(), base),
                Span::styled(label[start..end].to_string(), match_style),
                Span::styled(label[end..].to_string(), base),
            ]
        }
        None => vec![Span::styled(label.to_string(), base)],
    }
}

/// "⟲ loop  ▶ playing": the loop mark only while looping is on.
fn playback_status(app: &App) -> Line<'static> {
    let mut spans = Vec::new();
    if app.is_playback_looping() {
        spans.push(Span::styled("⟲ loop   ", theme::accent()));
    }
    if let Some(fault) = app.playback_fault() {
        spans.push(Span::styled(
            format!("output stopped: {fault}"),
            theme::error(),
        ));
        return Line::from(spans);
    }
    spans.push(if app.is_playback_finished() {
        Span::styled("■ ended", theme::dim())
    } else if app.is_playback_paused() {
        Span::styled("❚❚ paused", theme::dim())
    } else {
        Span::styled("▶ playing", theme::accent())
    });
    Line::from(spans)
}

fn render_preview(
    area: Rect,
    frame: &mut ratatui::Frame<'_>,
    preview: &AudioPreview,
    status: Line<'static>,
    playback: Option<PlaybackSnapshot>,
    device: Option<&str>,
) {
    let meter_levels = playback
        .as_ref()
        .map(playback_levels)
        .unwrap_or_else(|| preview.meters.clone());
    let meter_height = meter_rows(meter_levels.len());
    let col = column(area, PREVIEW_WIDTH, PREVIEW_HEIGHT + meter_height - 1);
    let width = col.width as usize;

    let position = playback
        .as_ref()
        .map(|snapshot| {
            if snapshot.sample_rate > 0.0 {
                snapshot.pointer as f32 / snapshot.sample_rate as f32
            } else {
                0.0
            }
        })
        .unwrap_or(0.0)
        .min(preview.duration.max(0.0));

    let [title, meta, _, wave, _, meters, _, path] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(WAVEFORM_ROWS),
        Constraint::Length(1),
        Constraint::Length(meter_height),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(col);

    split_line(
        frame,
        title,
        Line::from(Span::styled(
            truncate_end(&preview.name, width.saturating_sub(status.width() + 4)),
            theme::strong().add_modifier(Modifier::BOLD),
        )),
        status,
    );

    let details = format!(
        "{} · {} · {}",
        preview.format.to_lowercase(),
        format_sample_rate(preview.sample_rate),
        format_channels(preview.channels)
    );
    split_line(
        frame,
        meta,
        Line::from(Span::styled(details, theme::dim())),
        Line::from(vec![
            Span::styled(format_duration(position), theme::strong()),
            Span::styled(
                format!(" / {}", format_duration(preview.duration)),
                theme::dim(),
            ),
        ]),
    );

    let dot_width = wave.width as usize * BRAILLE_PIXELS_PER_CELL_X;
    let dot_height = wave.height as usize * BRAILLE_PIXELS_PER_CELL_Y;
    let bucket_count =
        (dot_width + WAVEFORM_BAR_GAP_DOTS) / (WAVEFORM_BAR_WIDTH_DOTS + WAVEFORM_BAR_GAP_DOTS);
    let levels = resample_levels(&preview.waveform, bucket_count);
    let playhead = playback
        .as_ref()
        .map(|snapshot| {
            if snapshot.frame_len <= 1 || bucket_count <= 1 {
                0
            } else {
                ((snapshot.pointer.min(snapshot.frame_len - 1) as f32
                    / (snapshot.frame_len - 1) as f32)
                    * (bucket_count - 1) as f32)
                    .round() as usize
            }
        })
        .unwrap_or(0)
        .min(bucket_count.saturating_sub(1));

    let waveform = Canvas::default()
        .marker(symbols::Marker::Braille)
        .x_bounds([0.0, dot_width.max(1) as f64 - 1.0])
        .y_bounds([0.0, dot_height.max(1) as f64 - 1.0])
        .paint(move |ctx| draw_waveform(ctx, &levels, playhead, dot_width, dot_height));
    frame.render_widget(waveform, wave);

    render_level_meter(meters, frame.buffer_mut(), &meter_levels);

    // The file's path, and on the right the output it plays on; the device
    // name gives way first, down to a few characters, then the path.
    let device = device
        .map(|name| {
            let room = width.saturating_sub(MIN_PATH_WIDTH + 4).max(8);
            format!("→ {}", truncate_end(name, room))
        })
        .unwrap_or_default();
    let path_room = width.saturating_sub(text_width(&device) + 2);
    split_line(
        frame,
        path,
        Line::from(Span::styled(
            truncate_start(&display_dir(&preview.path), path_room),
            theme::faint(),
        )),
        Line::from(Span::styled(device, theme::dim())),
    );
}

fn render_preview_error(
    area: Rect,
    frame: &mut ratatui::Frame<'_>,
    path: &std::path::Path,
    message: &str,
) {
    let col = column(area, PREVIEW_WIDTH, 8);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    split_line(
        frame,
        row(col, 0),
        Line::from(Span::styled(name, theme::strong())),
        Line::from(Span::styled("can't play this file", theme::dim())),
    );
    frame.render_widget(
        Paragraph::new(Span::styled(message.to_string(), theme::error()))
            .wrap(Wrap { trim: false }),
        Rect {
            y: col.y + 2,
            height: col.height.saturating_sub(2),
            ..col
        },
    );
}
