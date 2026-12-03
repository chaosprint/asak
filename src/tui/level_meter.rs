//! Peak level meters for recording and playback, one per channel, with a
//! clip light.
//!
//! Mono is one bar filling left to right; stereo grows outwards from the
//! middle, left channel leftwards. From three channels on, each channel gets
//! its own numbered row, and past eight, two channels share a row (upper and
//! lower half of each cell) so the meter stays a sensible height.

use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    prelude::{Buffer, Widget},
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::time::{Duration, Instant};

use crate::tui::{theme, PlaybackSnapshot, METER_WINDOW_MS};

/// A sample at or above this is counted as clipped (about -0.01 dBFS):
/// converters and drivers stop just short of exactly 1.0.
const CLIP_LEVEL: f32 = 0.999;
/// How long the clip light stays on after the last clipped sample.
const CLIP_HOLD: Duration = Duration::from_secs(2);
/// How fast the recording meter falls back once the sound gets quieter.
const FALL_DB_PER_SECOND: f32 = 24.0;
/// Bottom of the scale; the top is 0 dBFS (full scale).
const FLOOR_DB: f32 = -60.0;
const CLIP_LABEL: &str = "clip";
/// Up to this many channels get a row each; more share rows in pairs.
const MAX_FULL_ROWS: usize = 8;

/// What one channel's meter shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChannelLevel {
    /// 0..1 of full scale (more for a float file that goes over).
    pub(crate) peak: f32,
    /// The clip light: full scale was reached in the last two seconds.
    pub(crate) clipping: bool,
}

/// Rows the meter needs for `channels`.
pub(crate) fn meter_rows(channels: usize) -> u16 {
    match channels {
        0..=2 => 1,
        3..=MAX_FULL_ROWS => channels as u16,
        _ => channels.div_ceil(2) as u16,
    }
}

/// The recording meter: peaks rise at once, fall back gradually, and the
/// clip light is held.
#[derive(Debug, Clone)]
pub(crate) struct RecMeter {
    pub(crate) peaks: Vec<f32>,
    clip_until: Vec<Option<Instant>>,
    updated: Instant,
}

impl RecMeter {
    pub(crate) fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            peaks: vec![0.0; channels],
            clip_until: vec![None; channels],
            updated: Instant::now(),
        }
    }

    /// Takes the audio received since the last update, interleaved with
    /// one sample per channel in each frame.
    pub(crate) fn update<'a>(&mut self, chunks: impl IntoIterator<Item = &'a [f32]>, now: Instant) {
        let channels = self.peaks.len();
        let mut fresh = vec![0.0f32; channels];
        for chunk in chunks {
            for frame in chunk.chunks(channels) {
                for (peak, sample) in fresh.iter_mut().zip(frame) {
                    *peak = peak.max(sample.abs());
                }
            }
        }

        let elapsed = now.saturating_duration_since(self.updated).as_secs_f32();
        let fall = 10f32.powf(-FALL_DB_PER_SECOND * elapsed / 20.0);
        for (index, fresh) in fresh.into_iter().enumerate() {
            self.peaks[index] = fresh.max(self.peaks[index] * fall);
            if fresh >= CLIP_LEVEL {
                self.clip_until[index] = Some(now + CLIP_HOLD);
            }
        }
        self.updated = now;
    }

    pub(crate) fn levels(&self, now: Instant) -> Vec<ChannelLevel> {
        self.peaks
            .iter()
            .zip(&self.clip_until)
            .map(|(&peak, until)| ChannelLevel {
                peak,
                clipping: until.is_some_and(|until| now < until),
            })
            .collect()
    }
}

/// Levels at the playhead: the peak of the last few milliseconds, and the
/// clip light if full scale was reached in the two seconds before.
pub(crate) fn playback_levels(snapshot: &PlaybackSnapshot) -> Vec<ChannelLevel> {
    let rate = snapshot.sample_rate.max(1.0);
    let window = ((rate * METER_WINDOW_MS as f64 / 1000.0).round() as usize).max(64);
    let hold = (rate * CLIP_HOLD.as_secs_f64()) as usize;
    let end = snapshot.pointer.min(snapshot.frame_len);

    snapshot
        .samples
        .iter()
        .map(|channel| {
            let end = end.min(channel.len());
            let peak = channel[end.saturating_sub(window)..end]
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            let clipping = channel[end.saturating_sub(hold)..end]
                .iter()
                .any(|sample| sample.abs() >= CLIP_LEVEL);
            ChannelLevel { peak, clipping }
        })
        .collect()
}

/// Whole-file levels, shown before playback starts.
pub(crate) fn file_levels(channels: &[Vec<f32>]) -> Vec<ChannelLevel> {
    channels
        .iter()
        .map(|channel| {
            let peak = channel
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            ChannelLevel {
                peak,
                clipping: peak >= CLIP_LEVEL,
            }
        })
        .collect()
}

/// Lit cells for `peak` on a bar `width` cells wide, on a scale that
/// spreads out the loud end.
fn lit_cells(peak: f32, width: usize) -> usize {
    let db = (20.0 * (peak + 1e-10).log10()).clamp(FLOOR_DB, 0.0);
    let curve = |db: f32| 10f32.powf(db / -FLOOR_DB);
    let fraction = (curve(db) - curve(FLOOR_DB)) / (1.0 - curve(FLOOR_DB));
    ((fraction * width as f32).round() as usize).min(width)
}

fn lit_colour(level: ChannelLevel) -> Color {
    if level.clipping {
        theme::CLIP
    } else {
        theme::ACCENT
    }
}

fn bar(level: ChannelLevel, width: usize, grow_left: bool) -> Line<'static> {
    let lit = lit_cells(level.peak, width);
    let lit_span = Span::styled("▮".repeat(lit), Style::default().fg(lit_colour(level)));
    let unlit = Span::styled("▮".repeat(width - lit), theme::faint());
    if grow_left {
        Line::from(vec![unlit, lit_span])
    } else {
        Line::from(vec![lit_span, unlit])
    }
}

/// Two channels in one row: `top` in the upper half of each cell,
/// `bottom` in the lower half.
fn paired_bar(top: ChannelLevel, bottom: Option<ChannelLevel>, width: usize) -> Line<'static> {
    let top_lit = lit_cells(top.peak, width);
    let bottom_lit = bottom.map(|level| lit_cells(level.peak, width));
    let spans = (0..width)
        .map(|cell| {
            let fg = if cell < top_lit {
                lit_colour(top)
            } else {
                theme::FAINT
            };
            let bg = match (bottom, bottom_lit) {
                (Some(level), Some(lit)) if cell < lit => lit_colour(level),
                (Some(_), _) => theme::FAINT,
                _ => Color::Reset,
            };
            Span::styled("▀", Style::default().fg(fg).bg(bg))
        })
        .collect::<Vec<_>>();
    Line::from(spans)
}

fn clip_light(on: bool) -> Span<'static> {
    let style = if on {
        theme::clip().add_modifier(Modifier::BOLD)
    } else {
        theme::faint()
    };
    Span::styled(CLIP_LABEL, style)
}

pub(crate) fn render_level_meter(area: Rect, buf: &mut Buffer, levels: &[ChannelLevel]) {
    if area.width == 0 || area.height == 0 || levels.is_empty() {
        return;
    }
    let light = CLIP_LABEL.len() as u16;

    match levels {
        [mono] => {
            let [bar_area, light_area] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(light)])
                    .spacing(2)
                    .areas(area);
            bar(*mono, bar_area.width as usize, false).render(bar_area, buf);
            Line::from(clip_light(mono.clipping))
                .alignment(Alignment::Right)
                .render(light_area, buf);
        }
        [left, right] => {
            let [left_area, light_area, right_area] = Layout::horizontal([
                Constraint::Fill(1),
                Constraint::Length(light),
                Constraint::Fill(1),
            ])
            .spacing(2)
            .areas(area);
            bar(*left, left_area.width as usize, true).render(left_area, buf);
            Line::from(clip_light(left.clipping || right.clipping)).render(light_area, buf);
            bar(*right, right_area.width as usize, false).render(right_area, buf);
        }
        _ if levels.len() <= MAX_FULL_ROWS => {
            for (index, level) in levels.iter().enumerate() {
                let row = row_of(area, index);
                if row.height == 0 {
                    break;
                }
                render_numbered_row(row, buf, &(index + 1).to_string(), 2, light, |width| {
                    (bar(*level, width, false), level.clipping)
                });
            }
        }
        _ => {
            for (index, pair) in levels.chunks(2).enumerate() {
                let row = row_of(area, index);
                if row.height == 0 {
                    break;
                }
                let first = index * 2 + 1;
                let label = if pair.len() == 2 {
                    format!("{first}·{}", first + 1)
                } else {
                    first.to_string()
                };
                let (top, bottom) = (pair[0], pair.get(1).copied());
                render_numbered_row(row, buf, &label, 5, light, |width| {
                    (
                        paired_bar(top, bottom, width),
                        top.clipping || bottom.is_some_and(|level| level.clipping),
                    )
                });
            }
        }
    }
}

fn row_of(area: Rect, index: usize) -> Rect {
    let index = index as u16;
    if index >= area.height {
        return Rect { height: 0, ..area };
    }
    Rect {
        y: area.y + index,
        height: 1,
        ..area
    }
}

/// "  3  ▮▮▮▮▮▮▮▮      clip": channel number, bar, clip light.
fn render_numbered_row(
    row: Rect,
    buf: &mut Buffer,
    label: &str,
    label_width: u16,
    light: u16,
    bar_for_width: impl FnOnce(usize) -> (Line<'static>, bool),
) {
    let [label_area, bar_area, light_area] = Layout::horizontal([
        Constraint::Length(label_width),
        Constraint::Fill(1),
        Constraint::Length(light),
    ])
    .spacing(2)
    .areas(row);
    Line::from(Span::styled(label.to_string(), theme::dim()))
        .alignment(Alignment::Right)
        .render(label_area, buf);
    let (line, clipping) = bar_for_width(bar_area.width as usize);
    line.render(bar_area, buf);
    Line::from(clip_light(clipping))
        .alignment(Alignment::Right)
        .render(light_area, buf);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn rises_at_once_falls_slowly_and_holds_the_clip_light() {
        let start = Instant::now();
        let mut meter = RecMeter::new(1);
        meter.update([[0.5, -1.0, 0.2].as_slice()], start);
        assert_eq!(meter.peaks[0], 1.0);
        assert!(meter.levels(start)[0].clipping);

        // Half a second of silence: 12 dB down, about a quarter.
        let later = start + Duration::from_millis(500);
        meter.update([], later);
        assert!((meter.peaks[0] - 0.251).abs() < 0.01, "{}", meter.peaks[0]);
        assert!(meter.levels(later)[0].clipping);
        assert!(!meter.levels(start + CLIP_HOLD)[0].clipping);
    }

    #[test]
    fn every_recorded_channel_is_metered() {
        let now = Instant::now();
        let mut meter = RecMeter::new(4);
        meter.update([[0.1, 0.2, 1.0, -0.4].as_slice()], now);
        let levels = meter.levels(now);
        assert_eq!(meter.peaks, vec![0.1, 0.2, 1.0, 0.4]);
        assert_eq!(
            levels
                .iter()
                .map(|level| level.clipping)
                .collect::<Vec<_>>(),
            vec![false, false, true, false]
        );
    }

    #[test]
    fn playback_clip_light_looks_back_two_seconds() {
        let rate = 1000.0;
        let mut channel = vec![0.1f32; 5000];
        channel[1000] = 1.0;
        let snapshot = |pointer| PlaybackSnapshot {
            pointer,
            frame_len: 5000,
            sample_rate: rate,
            samples: Arc::new(vec![channel.clone()]),
        };
        assert!(playback_levels(&snapshot(2500))[0].clipping);
        assert!(!playback_levels(&snapshot(3500))[0].clipping);
        assert!((playback_levels(&snapshot(3500))[0].peak - 0.1).abs() < 1e-6);
    }

    #[test]
    fn rows_per_channel_count() {
        assert_eq!(meter_rows(1), 1);
        assert_eq!(meter_rows(2), 1);
        assert_eq!(meter_rows(6), 6);
        assert_eq!(meter_rows(8), 8);
        assert_eq!(meter_rows(9), 5);
        assert_eq!(meter_rows(16), 8);
    }

    #[test]
    fn scale_ends() {
        assert_eq!(lit_cells(0.0, 40), 0);
        assert_eq!(lit_cells(1.0, 40), 40);
        assert_eq!(lit_cells(2.0, 40), 40);
        assert!(lit_cells(0.5, 40) > 30);
    }
}
