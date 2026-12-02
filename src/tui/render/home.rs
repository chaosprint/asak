use ratatui::{
    layout::{Alignment, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::row;
use crate::tui::{theme, ActiveTab, App};

const TITLE: &str = "a s a k";
const SUBTITLE: &str = "audio swiss army knife";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// One line of a centred block: either centred on its own, or part of a
/// left-aligned group whose widest line is centred.
enum Placed<'a> {
    Center(Line<'a>),
    Left(Line<'a>),
}

/// Stacks `lines` in the middle of `area`. All `Left` lines share one left
/// edge, chosen so the widest of them is centred: the group as a whole is
/// centred while its text stays left-aligned.
fn render_block(area: Rect, frame: &mut ratatui::Frame<'_>, lines: Vec<Placed<'_>>) {
    let height = lines.len() as u16;
    let top = area.y + area.height.saturating_sub(height) / 2;
    let group_width = lines
        .iter()
        .filter_map(|line| match line {
            Placed::Left(line) => Some(line.width() as u16),
            Placed::Center(_) => None,
        })
        .max()
        .unwrap_or(0)
        .min(area.width);
    let group_x = area.x + (area.width - group_width) / 2;

    let block = Rect {
        y: top,
        height: height.min(area.height),
        ..area
    };
    for (index, line) in lines.into_iter().enumerate() {
        let strip = row(block, index as u16);
        match line {
            Placed::Center(line) => {
                frame.render_widget(Paragraph::new(line).alignment(Alignment::Center), strip)
            }
            Placed::Left(line) => frame.render_widget(
                Paragraph::new(line),
                Rect {
                    x: group_x,
                    width: strip.width - (group_x - strip.x),
                    ..strip
                },
            ),
        }
    }
}

fn title_lines() -> [Placed<'static>; 2] {
    [
        Placed::Center(Line::from(Span::styled(TITLE, theme::accent_bold()))),
        Placed::Center(Line::from(Span::styled(SUBTITLE, theme::dim()))),
    ]
}

pub(super) fn render_home(area: Rect, frame: &mut ratatui::Frame<'_>, app: &App) {
    let mut lines: Vec<Placed<'_>> = title_lines().into_iter().collect();
    lines.push(Placed::Center(Line::from("")));
    lines.push(Placed::Center(Line::from("")));

    for tab in ActiveTab::ALL {
        let line = if tab == app.active_tab {
            Line::from(vec![
                Span::styled("▸ ", theme::accent()),
                Span::styled(tab.title(), theme::accent_bold()),
            ])
        } else {
            Line::from(vec![
                Span::raw("  "),
                Span::styled(tab.title(), theme::text()),
            ])
        };
        lines.push(Placed::Left(line));
    }

    lines.push(Placed::Center(Line::from("")));
    lines.push(Placed::Center(Line::from(Span::styled(
        app.active_tab.tagline(),
        theme::dim(),
    ))));
    lines.push(Placed::Center(Line::from("")));
    lines.push(Placed::Center(Line::from(Span::styled(
        format!("v{VERSION}"),
        theme::faint(),
    ))));

    render_block(area, frame, lines);
}

pub(super) fn render_about(area: Rect, frame: &mut ratatui::Frame<'_>) {
    let repository = env!("CARGO_PKG_REPOSITORY")
        .trim_start_matches("https://")
        .trim_end_matches(".git");
    let field = |label: &'static str, value: String| {
        Placed::Left(Line::from(vec![
            Span::styled(format!("{label:<10}"), theme::dim()),
            Span::styled(value, theme::text()),
        ]))
    };

    let mut lines: Vec<Placed<'_>> = title_lines().into_iter().collect();
    lines.push(Placed::Center(Line::from("")));
    lines.push(Placed::Center(Line::from("")));
    lines.push(field("version", VERSION.to_string()));
    lines.push(field("source", repository.to_string()));
    lines.push(field("license", "MIT".to_string()));
    lines.push(Placed::Center(Line::from("")));
    let note = "record, play and inspect audio in the terminal";
    lines.push(Placed::Center(Line::from(Span::styled(
        note,
        theme::faint(),
    ))));

    render_block(area, frame, lines);
}
