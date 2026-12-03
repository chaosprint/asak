use anyhow::{Context, Result};
use std::{fs::File, path::Path};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    errors::Error as SymphoniaError,
    formats::{probe::Hint, FormatOptions, TrackType},
    io::MediaSourceStream,
    meta::MetadataOptions,
};
use symphonia::default::get_probe;

use super::mix::channel_pans;
use crate::tui::{build_waveform_cache, file_levels, AudioPreview, WAVEFORM_CACHE_BUCKETS};

pub(crate) fn load_audio_preview(path: &Path) -> Result<AudioPreview> {
    // The extension is only a hint: a file opened by path may have none.
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());

    let file = File::open(path)
        .with_context(|| format!("Failed to open audio file '{}'", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(extension) = &extension {
        hint.with_extension(extension);
    }

    let mut format = get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .with_context(|| format!("Failed to probe '{}'", path.display()))?;

    let track = format
        .default_track(TrackType::Audio)
        .context("No audio track found")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("No audio track found")?;

    // The container's rate can be wrong (ALAC in M4A); the decoded packets
    // carry the real one, so it is replaced below once the first one arrives.
    let mut sample_rate = params.sample_rate;
    let n_frames = track.num_frames;
    let track_id = track.id;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("Failed to create decoder")?;

    // MP4/M4A tracks (AAC, ALAC) leave the channel count to the codec, so it
    // may only be known from the decoder or from the first decoded packet.
    let mut layout = params
        .channels
        .clone()
        .or_else(|| decoder.codec_params().channels.clone());
    let mut channels = layout.as_ref().map(|channels| channels.count());
    let mut samples = vec![Vec::new(); channels.unwrap_or(0)];
    // One packet's audio, one plane per channel, converted to f32.
    let mut planes: Vec<Vec<f32>> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(ref err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(err) => return Err(err).context("Failed while reading audio packets"),
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = decoder
            .decode(&packet)
            .context("Failed to decode audio packet")?;
        let spec = decoded.spec();
        sample_rate = Some(spec.rate());
        if layout.is_none() {
            layout = Some(spec.channels().clone());
        }
        let channels = *channels.get_or_insert_with(|| {
            let count = spec.channels().count();
            samples = vec![Vec::new(); count];
            count
        });
        decoded.copy_to_vecs_planar(&mut planes);
        for (channel_samples, plane) in samples.iter_mut().zip(&planes).take(channels) {
            channel_samples.extend_from_slice(plane);
        }
    }

    let channels = channels.context("Missing channel count")?;
    let sample_rate = sample_rate.context("Missing sample rate")? as f64;
    let duration = n_frames
        .map(|frames| frames as f32 / sample_rate as f32)
        .unwrap_or_else(|| {
            samples
                .first()
                .map(|channel| channel.len() as f32 / sample_rate as f32)
                .unwrap_or(0.0)
        });

    let waveform = build_waveform_cache(&samples, WAVEFORM_CACHE_BUCKETS);
    let meters = file_levels(&samples);

    Ok(AudioPreview {
        name: path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string(),
        path: path.to_path_buf(),
        format: extension.unwrap_or_default().to_ascii_uppercase(),
        duration,
        sample_rate,
        channels,
        channel_pans: channel_pans(layout.as_ref(), channels),
        samples,
        waveform,
        meters,
    })
}
