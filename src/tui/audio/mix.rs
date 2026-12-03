//! Maps a file's channels onto the output device's channels.
//!
//! With as many outputs as channels (or more), each channel plays on its
//! own output and mono plays on both left and right. With fewer outputs,
//! the file is mixed down to stereo (or mono) so no channel goes unheard.

use symphonia::core::audio::{ChannelLabel, Channels, Position};

/// Where a channel sits in a stereo downmix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelPan {
    Left,
    Right,
    Centre,
}

const LEFT: Position = Position::FRONT_LEFT
    .union(Position::REAR_LEFT)
    .union(Position::FRONT_LEFT_CENTER)
    .union(Position::SIDE_LEFT)
    .union(Position::TOP_FRONT_LEFT)
    .union(Position::TOP_REAR_LEFT)
    .union(Position::TOP_SIDE_LEFT)
    .union(Position::BOTTOM_FRONT_LEFT)
    .union(Position::FRONT_LEFT_WIDE);

const RIGHT: Position = Position::FRONT_RIGHT
    .union(Position::REAR_RIGHT)
    .union(Position::FRONT_RIGHT_CENTER)
    .union(Position::SIDE_RIGHT)
    .union(Position::TOP_FRONT_RIGHT)
    .union(Position::TOP_REAR_RIGHT)
    .union(Position::TOP_SIDE_RIGHT)
    .union(Position::BOTTOM_FRONT_RIGHT)
    .union(Position::FRONT_RIGHT_WIDE);

fn pan_of(position: Position) -> ChannelPan {
    if LEFT.contains(position) {
        ChannelPan::Left
    } else if RIGHT.contains(position) {
        ChannelPan::Right
    } else {
        ChannelPan::Centre
    }
}

/// Pans for `count` channels laid out as `layout` (one position per
/// channel, in order). Anything not on the left or right, the LFE
/// included, goes to the centre: a multitrack take is often labelled as
/// surround by its channel count, and dropping "LFE" would silence a mic.
/// Unpositioned (discrete, ambisonic) channels get the usual WAV layout
/// for their count.
pub(crate) fn channel_pans(layout: Option<&Channels>, count: usize) -> Vec<ChannelPan> {
    let mut pans: Vec<ChannelPan> = match layout.filter(|layout| layout.count() == count) {
        Some(Channels::Custom(labels)) => labels
            .iter()
            .map(|label| match label {
                ChannelLabel::Positioned(position) => pan_of(*position),
                _ => ChannelPan::Centre,
            })
            .collect(),
        Some(Channels::Positioned(positions)) => positions.iter().map(pan_of).collect(),
        _ => u32::try_from(count)
            .ok()
            .and_then(Position::from_count)
            .map(|positions| positions.iter().map(pan_of).collect())
            .unwrap_or_default(),
    };
    pans.resize(count, ChannelPan::Centre);
    pans
}

/// Gains from each file channel (columns) to each output (rows).
pub(crate) fn mix_matrix(pans: &[ChannelPan], outputs: usize) -> Vec<Vec<f32>> {
    let sources = pans.len();
    let mut matrix = vec![vec![0.0f32; sources]; outputs];
    if sources == 0 || outputs == 0 {
        return matrix;
    }

    if sources <= outputs {
        for (channel, row) in matrix.iter_mut().enumerate().take(sources) {
            row[channel] = 1.0;
        }
        if sources == 1 && outputs >= 2 {
            matrix[1][0] = 1.0;
        }
        return matrix;
    }

    if outputs == 1 {
        matrix[0] = vec![1.0 / sources as f32; sources];
        return matrix;
    }

    // Down to stereo on the first two outputs. Each side is scaled so its
    // gains add up to one: the mix cannot clip, at the cost of level.
    let side = std::f32::consts::FRAC_1_SQRT_2;
    for (output, own) in [(0, ChannelPan::Left), (1, ChannelPan::Right)] {
        let gains = pans
            .iter()
            .map(|pan| match pan {
                pan if *pan == own => 1.0,
                ChannelPan::Centre => side,
                _ => 0.0,
            })
            .collect::<Vec<f32>>();
        let total = gains.iter().sum::<f32>();
        if total > 0.0 {
            matrix[output] = gains.into_iter().map(|gain| gain / total).collect();
        }
    }
    matrix
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChannelPan::*;

    #[test]
    fn plain_counts_get_the_usual_wav_layout() {
        // FL FR FC LFE BL BR: centre and LFE both go to the middle.
        assert_eq!(
            channel_pans(None, 6),
            vec![Left, Right, Centre, Centre, Left, Right]
        );
        assert_eq!(channel_pans(None, 1), vec![Left]);
    }

    #[test]
    fn mono_plays_on_both_sides_and_stereo_passes_through() {
        assert_eq!(mix_matrix(&[Left], 2), vec![vec![1.0], vec![1.0]]);
        assert_eq!(
            mix_matrix(&[Left, Right], 4),
            vec![
                vec![1.0, 0.0],
                vec![0.0, 1.0],
                vec![0.0, 0.0],
                vec![0.0, 0.0]
            ]
        );
    }

    #[test]
    fn extra_channels_are_mixed_down_and_none_is_dropped() {
        let pans = channel_pans(None, 6);
        let matrix = mix_matrix(&pans, 2);
        for (channel, pan) in pans.iter().enumerate() {
            let heard = matrix[0][channel] + matrix[1][channel];
            assert!(heard > 0.0, "channel {channel} ({pan:?}) is silent");
        }
        for row in &matrix {
            assert!((row.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        }
        // Front left only reaches the left output.
        assert_eq!(matrix[1][0], 0.0);
    }

    #[test]
    fn mono_output_averages_everything() {
        assert_eq!(mix_matrix(&[Left, Right], 1), vec![vec![0.5, 0.5]]);
    }
}
