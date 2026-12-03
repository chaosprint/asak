use ratatui::{
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{
    column,
    rec::{input_level_rows, render_input_level},
    row, split_line,
};
use crate::tui::{theme, truncate_end, App, SettingsField};

const SETTINGS_WIDTH: u16 = 72;
const SETTINGS_HEIGHT: u16 = 24;
const LABEL_WIDTH: usize = 14;

fn field_label(field: SettingsField) -> &'static str {
    match field {
        SettingsField::PlaybackDevice => "playback",
        SettingsField::RecordingDevice => "recording",
    }
}

pub(super) fn render_settings(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let col = column(area, SETTINGS_WIDTH, SETTINGS_HEIGHT);
    let width = col.width as usize;
    let settings = &app.device_settings;
    let choosing = settings.is_selecting_device();

    split_line(
        frame,
        row(col, 0),
        Line::from(Span::styled("settings", theme::accent_bold())),
        Line::from(Span::styled("audio devices", theme::dim())),
    );

    let fields = [
        (
            SettingsField::PlaybackDevice,
            settings
                .selected_output_name()
                .unwrap_or("no output device"),
        ),
        (
            SettingsField::RecordingDevice,
            settings.selected_input_name().unwrap_or("no input device"),
        ),
    ];
    for (index, (field, value)) in fields.into_iter().enumerate() {
        let focused = settings.focused_field == field;
        let (marker, label_style) = match (focused, choosing) {
            (true, false) => ("▸ ", theme::accent_bold()),
            (true, true) => ("▾ ", theme::accent()),
            (false, _) => ("  ", theme::dim()),
        };
        let value = truncate_end(value, width.saturating_sub(LABEL_WIDTH + 2));
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(marker, theme::accent()),
                Span::styled(format!("{:<LABEL_WIDTH$}", field_label(field)), label_style),
                Span::styled(
                    value,
                    if focused {
                        theme::strong()
                    } else {
                        theme::text()
                    },
                ),
            ])),
            row(col, 2 + index as u16),
        );
    }

    let mut next = 5;
    if choosing {
        let (devices, selected) = match settings.focused_field {
            SettingsField::PlaybackDevice => (&settings.output_devices, settings.selected_output),
            SettingsField::RecordingDevice => (&settings.input_devices, settings.selected_input),
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!("choose a {} device", field_label(settings.focused_field)),
                theme::dim(),
            )),
            row(col, next),
        );
        next += 2;

        // The highlighted input's live level sits under the list.
        let level_rows = if settings.focused_field == SettingsField::RecordingDevice {
            input_level_rows(app) + 1
        } else {
            0
        };

        if devices.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled("    no devices found", theme::faint())),
                row(col, next),
            );
            next += 1;
        }

        // Keep the chosen device on screen when the list is longer than the space.
        let rows = (col.height.saturating_sub(next + 2 + level_rows)) as usize;
        let skip = selected.saturating_sub(rows.saturating_sub(1));
        for (index, device) in devices.iter().enumerate().skip(skip).take(rows) {
            let is_selected = index == selected;
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(if is_selected { "▸ " } else { "  " }, theme::accent()),
                Span::styled(
                    truncate_end(device, width.saturating_sub(4)),
                    if is_selected {
                        theme::accent_bold()
                    } else {
                        theme::text()
                    },
                ),
            ]);
            frame.render_widget(Paragraph::new(line), row(col, next));
            next += 1;
        }

        if level_rows > 0 {
            next += 1;
            let label = 6u16;
            frame.render_widget(
                Paragraph::new(Span::styled("  level", theme::dim())),
                row(col, next),
            );
            let area = Rect {
                x: col.x + label + 2,
                y: col.y + next,
                width: col.width.saturating_sub(label + 2),
                height: level_rows - 1,
            };
            render_input_level(area, frame, app);
        }
    }

    if let Some(message) = &settings.status_message {
        frame.render_widget(
            Paragraph::new(Span::styled(truncate_end(message, width), theme::error())),
            row(col, col.height.saturating_sub(1)),
        );
    }
}
