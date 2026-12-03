/// Files the browser lists. M4A covers AAC and ALAC; raw ADTS `.aac` is left
/// out because symphonia 0.5 cannot probe it.
pub(crate) const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "ogg", "flac", "m4a", "aiff", "aif", "aifc", "caf",
];
pub(crate) const WAVEFORM_CACHE_BUCKETS: usize = 2048;
pub(crate) const BRAILLE_PIXELS_PER_CELL_X: usize = 2;
pub(crate) const BRAILLE_PIXELS_PER_CELL_Y: usize = 4;
pub(crate) const WAVEFORM_BAR_WIDTH_DOTS: usize = 1;
pub(crate) const WAVEFORM_BAR_GAP_DOTS: usize = 0;
pub(crate) const RECENT_WAVEFORM_VIEW_SECONDS: f64 = 5.0;
pub(crate) const METER_WINDOW_MS: usize = 90;
