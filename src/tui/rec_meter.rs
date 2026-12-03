//! The input level meter on the record screen: a peak meter per channel
//! (the first two) with a clip light that stays on for a moment.

use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    prelude::{Buffer, Widget},
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::time::{Duration, Instant};

use crate::tui::theme;

/// A sample at or above this is counted as clipped (about -0.01 dBFS):
/// converters and drivers stop just short of exactly 1.0.
const CLIP_LEVEL: f32 = 0.999;
/// How long the clip light stays on after the last clipped sample.
const CLIP_HOLD: Duration = Duration::from_secs(2);
/// How fast the meter falls back once the sound gets quieter.
const FALL_DB_PER_SECOND: f32 = 24.0;
/// Bottom of the scale; the top is 0 dBFS, the most a take can hold.
const FLOOR_DB: f32 = -60.0;
/// Columns for the "clip" light.
const CLIP_LABEL: &str = "clip";

#[derive(Debug, Clone)]
pub(crate) struct RecMeter {
    /// Per channel: the level shown, 0..1 of full scale.
    pub(crate) peaks: Vec<f32>,
    /// Per channel: when its clip light goes out.
    clip_until: Vec<Option<Instant>>,
    updated: Instant,
}

impl RecMeter {
    pub(crate) fn new(channels: usize) -> Self {
        let channels = channels.clamp(1, 2);
        Self {
            peaks: vec![0.0; channels],
            clip_until: vec![None; channels],
            updated: Instant::now(),
        }
    }

    /// Takes the audio received since the last update (interleaved, with
    /// `channels` per frame): peaks rise at once and fall back gradually.
    pub(crate) fn update<'a>(
        &mut self,
        chunks: impl IntoIterator<Item = &'a [f32]>,
        channels: usize,
        now: Instant,
    ) {
        let mut fresh = vec![0.0f32; self.peaks.len()];
        for chunk in chunks {
            for frame in chunk.chunks(channels.max(1)) {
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

    pub(crate) fn is_clipping(&self, channel: usize, now: Instant) -> bool {
        self.clip_until
            .get(channel)
            .copied()
            .flatten()
            .is_some_and(|until| now < until)
    }
}

/// Lit cells for `peak` on a bar `width` cells wide, on a scale that
/// spreads out the loud end like the playback meter.
fn lit_cells(peak: f32, width: usize) -> usize {
    let db = (20.0 * (peak + 1e-10).log10()).clamp(FLOOR_DB, 0.0);
    let curve = |db: f32| 10f32.powf(db / -FLOOR_DB);
    let fraction = (curve(db) - curve(FLOOR_DB)) / (1.0 - curve(FLOOR_DB));
    ((fraction * width as f32).round() as usize).min(width)
}

fn bar(peak: f32, width: usize, clipping: bool, grow_left: bool) -> Line<'static> {
    let lit = lit_cells(peak, width);
    let lit_style = if clipping {
        theme::clip()
    } else {
        theme::accent()
    };
    let lit = Span::styled("▮".repeat(lit), lit_style);
    let unlit = Span::styled(
        "▮".repeat(width - lit.content.chars().count()),
        theme::faint(),
    );
    if grow_left {
        Line::from(vec![unlit, lit])
    } else {
        Line::from(vec![lit, unlit])
    }
}

fn clip_light(on: bool) -> Span<'static> {
    let style = if on {
        theme::clip().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme::FAINT)
    };
    Span::styled(CLIP_LABEL, style)
}

/// Mono fills left to right with the clip light at the end; stereo grows
/// out from the clip light in the middle, left channel leftwards.
pub(crate) fn render_rec_meter(area: Rect, buf: &mut Buffer, meter: &RecMeter, now: Instant) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let label = CLIP_LABEL.len() as u16;

    if let [peak] = meter.peaks[..] {
        let clipping = meter.is_clipping(0, now);
        let [bar_area, light_area] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(label)])
                .spacing(2)
                .areas(area);
        bar(peak, bar_area.width as usize, clipping, false).render(bar_area, buf);
        Line::from(clip_light(clipping))
            .alignment(Alignment::Right)
            .render(light_area, buf);
        return;
    }

    let [left_area, light_area, right_area] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(label),
        Constraint::Fill(1),
    ])
    .spacing(2)
    .areas(area);
    let left_clip = meter.is_clipping(0, now);
    let right_clip = meter.is_clipping(1, now);
    bar(meter.peaks[0], left_area.width as usize, left_clip, true).render(left_area, buf);
    Line::from(clip_light(left_clip || right_clip)).render(light_area, buf);
    bar(meter.peaks[1], right_area.width as usize, right_clip, false).render(right_area, buf);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rises_at_once_falls_slowly_and_holds_the_clip_light() {
        let start = Instant::now();
        let mut meter = RecMeter::new(1);
        meter.update([[0.5, -1.0, 0.2].as_slice()], 1, start);
        assert_eq!(meter.peaks[0], 1.0);
        assert!(meter.is_clipping(0, start));

        // Half a second of silence: 12 dB down, about a quarter.
        meter.update([], 1, start + Duration::from_millis(500));
        assert!((meter.peaks[0] - 0.251).abs() < 0.01, "{}", meter.peaks[0]);
        assert!(meter.is_clipping(0, start + Duration::from_millis(500)));
        assert!(!meter.is_clipping(0, start + CLIP_HOLD));
    }

    #[test]
    fn stereo_channels_are_metered_apart() {
        let now = Instant::now();
        let mut meter = RecMeter::new(2);
        meter.update([[0.1, 1.0, -0.3, 0.0].as_slice()], 2, now);
        assert_eq!(meter.peaks, vec![0.3, 1.0]);
        assert!(!meter.is_clipping(0, now));
        assert!(meter.is_clipping(1, now));
    }

    #[test]
    fn more_than_two_channels_meter_the_first_two() {
        let now = Instant::now();
        let mut meter = RecMeter::new(4);
        meter.update([[0.1, 0.2, 1.0, 1.0].as_slice()], 4, now);
        assert_eq!(meter.peaks, vec![0.1, 0.2]);
        assert!(!meter.is_clipping(0, now) && !meter.is_clipping(1, now));
    }

    #[test]
    fn scale_ends() {
        assert_eq!(lit_cells(0.0, 40), 0);
        assert_eq!(lit_cells(1.0, 40), 40);
        assert_eq!(lit_cells(2.0, 40), 40);
        assert!(lit_cells(0.5, 40) > 30);
    }
}
