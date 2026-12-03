//! How a new recording is written: sample rate and WAV bit depth, chosen on
//! the record screen before a take.

use crate::tui::format_size;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WavDepth {
    Int16,
    Int24,
    Float32,
}

impl WavDepth {
    const ALL: [Self; 3] = [Self::Int16, Self::Int24, Self::Float32];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Int16 => "16-bit",
            Self::Int24 => "24-bit",
            Self::Float32 => "32-bit float",
        }
    }

    pub(crate) fn bytes(self) -> u64 {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Float32 => 4,
        }
    }
}

/// What the selected input device can record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputCaps {
    /// Supported rates, ascending; always contains `default_rate`.
    pub(crate) rates: Vec<u32>,
    pub(crate) default_rate: u32,
    pub(crate) channels: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordOptions {
    /// None until a device is known: then the device's own rate is used.
    pub(crate) sample_rate: Option<u32>,
    pub(crate) wav_depth: WavDepth,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            sample_rate: None,
            wav_depth: WavDepth::Int24,
        }
    }
}

impl RecordOptions {
    /// Keeps the chosen rate if the device has it, else takes the device's own.
    pub(crate) fn fit(&mut self, caps: &InputCaps) {
        if !self
            .sample_rate
            .is_some_and(|rate| caps.rates.contains(&rate))
        {
            self.sample_rate = Some(caps.default_rate);
        }
    }

    pub(crate) fn cycle_rate(&mut self, caps: &InputCaps, forward: bool) {
        self.sample_rate = cycle(&caps.rates, self.sample_rate, forward).or(self.sample_rate);
    }

    pub(crate) fn cycle_depth(&mut self, forward: bool) {
        self.wav_depth =
            cycle(&WavDepth::ALL, Some(self.wav_depth), forward).unwrap_or(self.wav_depth);
    }

    /// Expected size of one minute, and how it is worked out.
    pub(crate) fn minute_estimate(&self, channels: usize) -> Option<(u64, String)> {
        let rate = self.sample_rate?;
        let bytes = self.wav_depth.bytes();
        let size = u64::from(rate) * channels as u64 * bytes * 60;
        Some((
            size,
            format!("{rate} × {bytes} bytes × {channels} ch × 60 s"),
        ))
    }

    pub(crate) fn minute_size_label(&self, channels: usize) -> Option<(String, String)> {
        self.minute_estimate(channels)
            .map(|(bytes, how)| (format!("≈ {} per minute", format_size(bytes)), how))
    }
}

/// The item after (or before) `current`, wrapping round. With `current`
/// missing from `items`, the first one.
fn cycle<T: Copy + PartialEq>(items: &[T], current: Option<T>, forward: bool) -> Option<T> {
    if items.is_empty() {
        return None;
    }
    let Some(index) = current.and_then(|current| items.iter().position(|item| *item == current))
    else {
        return items.first().copied();
    };
    let len = items.len();
    let next = if forward {
        (index + 1) % len
    } else {
        (index + len - 1) % len
    };
    Some(items[next])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(rates: &[u32], default_rate: u32) -> InputCaps {
        InputCaps {
            rates: rates.to_vec(),
            default_rate,
            channels: 1,
        }
    }

    #[test]
    fn starts_at_the_device_rate_and_keeps_a_supported_choice() {
        let mut options = RecordOptions::default();
        options.fit(&caps(&[44_100, 48_000, 96_000], 48_000));
        assert_eq!(options.sample_rate, Some(48_000));

        options.cycle_rate(&caps(&[44_100, 48_000, 96_000], 48_000), true);
        assert_eq!(options.sample_rate, Some(96_000));
        options.fit(&caps(&[44_100, 96_000], 44_100));
        assert_eq!(options.sample_rate, Some(96_000));
        // A device without that rate falls back to its own.
        options.fit(&caps(&[16_000], 16_000));
        assert_eq!(options.sample_rate, Some(16_000));
    }

    #[test]
    fn one_minute_size() {
        let wav = RecordOptions {
            sample_rate: Some(44_100),
            wav_depth: WavDepth::Int16,
        };
        // 44100 × 2 bytes × 2 ch × 60 s, the CD figure.
        assert_eq!(wav.minute_estimate(2).unwrap().0, 10_584_000);
    }
}
