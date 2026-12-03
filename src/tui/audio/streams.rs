use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, StreamTrait};
use crossbeam::channel::{unbounded, Receiver};
use dasp_interpolate::linear::Linear;
use dasp_signal::Signal as DaspSignal;
use hound::{SampleFormat as WavSampleFormat, WavSpec, WavWriter};
use std::{
    fs::File,
    io::BufWriter,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
};

use crate::tui::{
    default_recording_name, AudioPreview, PlaybackControl, PlaybackSession, RecMeter,
    RecordOptions, RecordingMessage, RecordingSession, WavDepth,
};

use super::devices::{device_name, input_config_at, resolve_input_device, resolve_output_device};
use super::mix::{mix_matrix, ChannelPan};

/// The first serious error a stream reported, such as its device going away
/// or changing sample rate, kept for the UI to show. Written from cpal's
/// error callback instead of stderr, which would draw over the screen.
#[derive(Clone, Default)]
pub(crate) struct StreamFault(Arc<parking_lot::Mutex<Option<String>>>);

impl StreamFault {
    pub(crate) fn get(&self) -> Option<String> {
        self.0.lock().clone()
    }

    /// The error callback for a stream. Glitches and notices that leave the
    /// stream running are not kept.
    fn reporter(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let fault = self.0.clone();
        move |err: cpal::Error| {
            use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
            if matches!(err.kind(), Xrun | RealtimeDenied | DeviceChanged) {
                return;
            }
            fault.lock().get_or_insert_with(|| err.to_string());
        }
    }
}

/// A cpal stream that is stopped when it is dropped.
///
/// cpal 0.15 on macOS leaked every stream opened on a device chosen by name:
/// its device-disconnect listener held a clone of the stream, so dropping it
/// never stopped the audio unit and playback (or the microphone) carried on.
/// That is fixed upstream since cpal 0.16. Pausing on drop stays as a cheap
/// safeguard against any backend that is slow or late to stop.
pub(crate) struct OwnedStream(cpal::Stream);

impl Drop for OwnedStream {
    fn drop(&mut self) {
        let _ = self.0.pause();
    }
}

pub(crate) fn start_playback(
    preview: &AudioPreview,
    preferred_device_name: Option<&str>,
) -> Result<PlaybackSession> {
    let device = resolve_output_device(preferred_device_name)
        .context("No configured playback device available")?;
    let device_name = device_name(&device).unwrap_or_else(|| "Unknown output device".to_string());
    let config = device.default_output_config()?;

    let output_channels = config.channels() as usize;
    let output_sample_rate = config.sample_rate() as f64;

    // The file's own channels at the output rate; they are mapped onto the
    // device's channels in the callback, so the meter can show the file.
    let resampled_data = preview
        .samples
        .iter()
        .map(|channel| {
            let mut source = dasp_signal::from_iter(channel.iter().copied());
            let a = DaspSignal::next(&mut source);
            let b = DaspSignal::next(&mut source);
            let interp = Linear::new(a, b);
            DaspSignal::from_hz_to_hz(source, interp, preview.sample_rate, output_sample_rate)
                .until_exhausted()
                .collect::<Vec<f32>>()
        })
        .collect::<Vec<_>>();
    let mut pans = preview.channel_pans.clone();
    pans.resize(resampled_data.len(), ChannelPan::Centre);
    let mix = mix_matrix(&pans, output_channels);

    let frame_len = resampled_data
        .first()
        .map(|channel| channel.len())
        .context("Decoded audio had no samples")?;
    let samples = Arc::new(resampled_data);
    let control = Arc::new(PlaybackControl::default());

    let fault = StreamFault::default();
    let err_fn = fault.reporter();

    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build_stream::<f32>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::I16 => build_stream::<i16>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::U16 => build_stream::<u16>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::I32 => build_stream::<i32>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::U32 => build_stream::<u32>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::I24 => build_stream::<cpal::I24>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        cpal::SampleFormat::F64 => build_stream::<f64>(
            &device,
            config.into(),
            Arc::downgrade(&samples),
            mix.clone(),
            control.clone(),
            err_fn,
        )?,
        _ => anyhow::bail!("Unsupported output sample format"),
    };

    stream.play()?;

    Ok(PlaybackSession {
        _stream: OwnedStream(stream),
        control,
        samples,
        frame_len,
        sample_rate: output_sample_rate,
        device_name,
        fault,
    })
}

pub(crate) fn start_recording_session(
    name: &str,
    preferred_device_name: Option<&str>,
    options: &RecordOptions,
) -> Result<RecordingSession> {
    let device = resolve_input_device(preferred_device_name)
        .context("No configured recording device available")?;
    let device_name = device_name(&device).unwrap_or_else(|| "Unknown input device".to_string());
    let config = match options.sample_rate {
        Some(rate) => input_config_at(&device, rate)?,
        None => device.default_input_config()?,
    };
    let sample_rate = config.sample_rate() as f64;
    let channels = config.channels() as usize;

    let output_path = recording_output_path(name)?;
    let mut file_writer = WavFile::create(
        &output_path,
        config.sample_rate(),
        channels,
        options.wav_depth,
    )?;
    let (ui_tx, rx) = unbounded();
    let (writer_tx, writer_rx) = unbounded();
    let is_paused = Arc::new(AtomicBool::new(false));

    let writer_thread = std::thread::spawn(move || -> Result<()> {
        while let Ok(message) = writer_rx.recv() {
            match message {
                RecordingMessage::Samples(chunk) => file_writer.write(&chunk)?,
                RecordingMessage::Stop => break,
            }
        }
        file_writer.finish()
    });

    let fault = StreamFault::default();
    let stream = {
        let writer_tx = writer_tx.clone();
        let is_paused = is_paused.clone();
        open_input_stream(&device, config, &fault, move |chunk| {
            // Paused: the microphone keeps running, its audio is dropped.
            if is_paused.load(Ordering::Relaxed) {
                return;
            }
            let _ = ui_tx.send(chunk.clone());
            let _ = writer_tx.send(RecordingMessage::Samples(chunk));
        })?
    };

    stream.play()?;

    Ok(RecordingSession {
        _stream: OwnedStream(stream),
        rx,
        writer_tx,
        output_path,
        writer_thread,
        is_paused,
        recorded_frames: 0,
        sample_rate,
        channels,
        device_name,
        recent_samples: Vec::new(),
        meter: RecMeter::new(channels),
        wav_depth: options.wav_depth,
        fault,
    })
}

/// An input opened only to show its level while it is being chosen.
pub(crate) struct InputPreview {
    _stream: OwnedStream,
    rx: Receiver<Vec<f32>>,
    /// The device asked for; None for the default input.
    pub(crate) device_name: Option<String>,
    pub(crate) meter: RecMeter,
    pub(crate) fault: StreamFault,
}

impl InputPreview {
    /// Takes the audio that arrived since the last call into the meter.
    pub(crate) fn poll(&mut self) {
        let chunks = self.rx.try_iter().collect::<Vec<_>>();
        self.meter
            .update(chunks.iter().map(Vec::as_slice), std::time::Instant::now());
    }
}

pub(crate) fn start_input_preview(preferred_device_name: Option<&str>) -> Result<InputPreview> {
    let device = resolve_input_device(preferred_device_name)?;
    let config = device.default_input_config()?;
    let channels = config.channels() as usize;
    let (tx, rx) = unbounded();
    let fault = StreamFault::default();
    let stream = open_input_stream(&device, config, &fault, move |chunk| {
        let _ = tx.send(chunk);
    })?;
    stream.play()?;
    Ok(InputPreview {
        _stream: OwnedStream(stream),
        rx,
        device_name: preferred_device_name.map(str::to_owned),
        meter: RecMeter::new(channels),
        fault,
    })
}

/// Opens `device` for recording in `config` and hands every buffer to
/// `deliver` as interleaved f32, where ±1.0 is full scale.
fn open_input_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    fault: &StreamFault,
    deliver: impl FnMut(Vec<f32>) + Send + 'static,
) -> Result<cpal::Stream> {
    let err_fn = fault.reporter();
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    Ok(match format {
        cpal::SampleFormat::F32 => {
            build_input_stream::<f32, _>(device, config, |sample| sample, deliver, err_fn)?
        }
        cpal::SampleFormat::I8 => build_input_stream::<i8, _>(
            device,
            config,
            |sample| sample as f32 / i8::MAX as f32,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::I16 => build_input_stream::<i16, _>(
            device,
            config,
            |sample| sample as f32 / i16::MAX as f32,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::I32 => build_input_stream::<i32, _>(
            device,
            config,
            |sample| sample as f32 / i32::MAX as f32,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::U16 => build_input_stream::<u16, _>(
            device,
            config,
            |sample| (sample as f32 / u16::MAX as f32) * 2.0 - 1.0,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::U32 => build_input_stream::<u32, _>(
            device,
            config,
            |sample| (sample as f32 / u32::MAX as f32) * 2.0 - 1.0,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::I24 => build_input_stream::<cpal::I24, _>(
            device,
            config,
            cpal::Sample::to_sample::<f32>,
            deliver,
            err_fn,
        )?,
        cpal::SampleFormat::F64 => {
            build_input_stream::<f64, _>(device, config, |sample| sample as f32, deliver, err_fn)?
        }
        _ => anyhow::bail!("Unsupported input sample format"),
    })
}

/// The recording's WAV file, written on its own thread as audio arrives.
struct WavFile {
    writer: WavWriter<BufWriter<File>>,
    depth: WavDepth,
}

impl WavFile {
    fn create(path: &Path, sample_rate: u32, channels: usize, depth: WavDepth) -> Result<Self> {
        let (bits_per_sample, sample_format) = match depth {
            WavDepth::Int16 => (16, WavSampleFormat::Int),
            WavDepth::Int24 => (24, WavSampleFormat::Int),
            WavDepth::Float32 => (32, WavSampleFormat::Float),
        };
        let spec = WavSpec {
            channels: channels as u16,
            sample_rate,
            bits_per_sample,
            sample_format,
        };
        let writer = WavWriter::create(path, spec)
            .with_context(|| format!("Failed to create '{}'", path.display()))?;
        Ok(Self { writer, depth })
    }

    /// Writes interleaved samples where ±1.0 is full scale. Integer depths
    /// clip beyond it; float keeps whatever the device delivered.
    fn write(&mut self, chunk: &[f32]) -> Result<()> {
        for &sample in chunk {
            match self.depth {
                WavDepth::Int16 => self
                    .writer
                    .write_sample((sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)?,
                WavDepth::Int24 => self
                    .writer
                    .write_sample((sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32)?,
                WavDepth::Float32 => self.writer.write_sample(sample)?,
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        Ok(self.writer.finalize()?)
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    // Weak: if a backend ever keeps the stream (and this callback) alive
    // after the session is dropped, the decoded audio is still freed.
    samples: Weak<Vec<Vec<f32>>>,
    // Gains from each file channel to each output channel.
    mix: Vec<Vec<f32>>,
    control: Arc<PlaybackControl>,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream>
where
    T: cpal::Sample + cpal::SizedSample + cpal::FromSample<f32>,
{
    let channel_count = config.channels as usize;
    Ok(device.build_output_stream(
        config,
        move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
            // Silence once the session is gone, while paused, or at the end.
            let samples = samples.upgrade();
            let playing = samples
                .as_ref()
                .filter(|_| !control.is_paused.load(Ordering::Relaxed));
            let looping = control.looping.load(Ordering::Relaxed);
            let start = control.pointer.load(Ordering::Relaxed);
            let mut frame_index = start;
            let frame_len = playing
                .and_then(|samples| samples.first())
                .map_or(0, Vec::len);

            for frame in output.chunks_mut(channel_count) {
                let sounding = playing.filter(|_| frame_index < frame_len);
                for (channel_index, sample) in frame.iter_mut().enumerate() {
                    let value = match (sounding, mix.get(channel_index)) {
                        (Some(samples), Some(gains)) => gains
                            .iter()
                            .zip(samples.iter())
                            .filter(|(gain, _)| **gain != 0.0)
                            .map(|(gain, channel)| {
                                gain * channel.get(frame_index).copied().unwrap_or(0.0)
                            })
                            .sum(),
                        _ => 0.0,
                    };
                    *sample = T::from_sample(value);
                }

                if sounding.is_some() {
                    frame_index += 1;
                    if frame_index >= frame_len && looping {
                        frame_index = 0;
                    }
                }
            }

            // Unless the UI moved the playhead meanwhile (a seek wins).
            let _ = control.pointer.compare_exchange(
                start,
                frame_index,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        },
        err_fn,
        None,
    )?)
}

fn build_input_stream<T, F>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    convert: F,
    mut deliver: impl FnMut(Vec<f32>) + Send + 'static,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample + Copy,
    F: Fn(T) -> f32 + Copy + Send + 'static,
{
    Ok(device.build_input_stream(
        config,
        move |input: &[T], _: &cpal::InputCallbackInfo| {
            deliver(input.iter().copied().map(convert).collect());
        },
        err_fn,
        None,
    )?)
}

fn recording_output_path(name: &str) -> Result<std::path::PathBuf> {
    let trimmed = name.trim();
    let file_name = if trimmed.is_empty() {
        default_recording_name()
    } else {
        trimmed.to_string()
    };

    let mut path = std::env::current_dir()?.join(file_name);
    path.set_extension("wav");
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, thread::sleep, time::Duration};

    /// Glitches are not kept; the first error that stops the stream is.
    #[test]
    fn fault_keeps_the_first_stopping_error() {
        let fault = StreamFault::default();
        let mut report = fault.reporter();
        report(cpal::ErrorKind::Xrun.into());
        report(cpal::ErrorKind::RealtimeDenied.into());
        assert_eq!(fault.get(), None);
        report(cpal::Error::with_message(
            cpal::ErrorKind::StreamInvalidated,
            "Device sample rate changed",
        ));
        report(cpal::Error::with_message(
            cpal::ErrorKind::DeviceNotAvailable,
            "Device disconnected",
        ));
        let kept = fault.get().unwrap();
        assert!(kept.contains("sample rate changed"), "{kept}");
    }

    /// Two seconds of silence, so the test makes no sound.
    fn silent_preview() -> AudioPreview {
        let sample_rate = 48_000.0;
        let frames = 2 * 48_000;
        AudioPreview {
            name: "silence.wav".into(),
            path: PathBuf::from("silence.wav"),
            format: "WAV".into(),
            duration: 2.0,
            sample_rate,
            channels: 1,
            channel_pans: vec![ChannelPan::Left],
            samples: vec![vec![0.0; frames]],
            waveform: Vec::new(),
            meters: Vec::new(),
        }
    }

    /// One second of a stereo 440 Hz tone at half scale through the WAV
    /// writer, read back by the same decoder the Play screen uses.
    #[test]
    fn writes_each_bit_depth_as_a_wav_that_decodes() {
        for depth in [WavDepth::Int16, WavDepth::Int24, WavDepth::Float32] {
            let path = std::env::temp_dir()
                .join(format!("asak-writer-{}-{depth:?}.wav", std::process::id()));
            let mut writer = WavFile::create(&path, 44_100, 2, depth).unwrap();
            let tone = (0..44_100)
                .flat_map(|i| {
                    let v = (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5;
                    [v, v]
                })
                .collect::<Vec<_>>();
            for chunk in tone.chunks(1024) {
                writer.write(chunk).unwrap();
            }
            writer.finish().unwrap();
            let preview = crate::tui::audio::load_audio_preview(&path).unwrap();
            let _ = std::fs::remove_file(&path);

            assert_eq!(preview.channels, 2, "{depth:?}");
            assert_eq!(preview.sample_rate, 44_100.0);
            assert!(
                (preview.duration - 1.0).abs() < 0.01,
                "{}",
                preview.duration
            );
            let peak = preview.samples[0]
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            assert!((peak - 0.5).abs() < 0.01, "{depth:?} peak {peak}");
        }
    }

    /// Without looping, playback stops at the end and stays there; with it,
    /// it carries on from the top.
    #[test]
    fn stops_at_the_end_unless_looping() {
        let mut preview = silent_preview();
        let frames = 4_800;
        preview.samples = vec![vec![0.0; frames]];
        preview.duration = 0.1;
        let settings = crate::tui::DeviceSettings::new();
        let session = match start_playback(&preview, settings.selected_output_name()) {
            Ok(session) => session,
            Err(err) if std::env::var_os("ASAK_REQUIRE_TEST_AUDIO").is_none() => {
                eprintln!("no output device; skipping: {err}");
                return;
            }
            Err(err) => panic!("failed to open the test output: {err}"),
        };
        let control = session.control.clone();
        let len = session.frame_len;

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while control.pointer.load(Ordering::Relaxed) < len {
            assert!(
                std::time::Instant::now() < deadline,
                "never reached the end"
            );
            sleep(Duration::from_millis(20));
        }
        sleep(Duration::from_millis(200));
        assert_eq!(
            control.pointer.load(Ordering::Relaxed),
            len,
            "ran past the end"
        );

        control.looping.store(true, Ordering::Relaxed);
        control.pointer.store(0, Ordering::Relaxed);
        sleep(Duration::from_millis(500));
        assert!(
            control.pointer.load(Ordering::Relaxed) < len,
            "looping should keep the playhead inside the file"
        );
    }

    /// Dropping a playback session must stop the output stream and free the
    /// decoded audio. Guards against the cpal 0.15 macOS leak, where a stream
    /// kept itself alive through its own disconnect listener.
    #[test]
    fn dropping_playback_stops_audio_and_frees_samples() {
        // Like the app: always ask for the device chosen in Settings by name.
        // (cpal 0.15 only leaked for devices looked up by name, not the default.)
        let settings = crate::tui::DeviceSettings::new();
        let session = match start_playback(&silent_preview(), settings.selected_output_name()) {
            Ok(session) => session,
            Err(err) if std::env::var_os("ASAK_REQUIRE_TEST_AUDIO").is_none() => {
                eprintln!("no output device; skipping: {err}");
                return;
            }
            Err(err) => panic!("failed to open the test output: {err}"),
        };
        let control = session.control.clone();
        let pointer = &control.pointer;
        let samples = Arc::downgrade(&session.samples);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while pointer.load(Ordering::Relaxed) == 0 {
            assert!(std::time::Instant::now() < deadline, "stream never started");
            sleep(Duration::from_millis(20));
        }

        // Keep the data alive on purpose so only the stream state is measured.
        let keep = samples.upgrade();
        drop(session);
        let after_drop = pointer.load(Ordering::Relaxed);
        sleep(Duration::from_millis(300));
        assert_eq!(
            pointer.load(Ordering::Relaxed),
            after_drop,
            "audio callback kept running after the session was dropped"
        );

        drop(keep);
        assert!(samples.upgrade().is_none(), "decoded audio was leaked");
    }
}
