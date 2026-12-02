use chrono::{DateTime, Datelike, Local};
use std::{path::Path, time::SystemTime};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) fn default_recording_name() -> String {
    Local::now().format("%Y-%m-%d_%H-%M-%S.wav").to_string()
}

pub(crate) fn default_recording_cursor(name: &str) -> usize {
    name.strip_suffix(".wav")
        .map(|stem| stem.chars().count())
        .unwrap_or_else(|| name.chars().count())
}

pub(crate) fn char_to_byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte_index, _)| byte_index)
        .unwrap_or(text.len())
}

pub(crate) fn format_duration(seconds: f32) -> String {
    let total_seconds = seconds.max(0.0).round() as u64;
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    format!("{minutes:02}:{seconds:02}")
}

pub(crate) fn format_sample_rate(sample_rate: f64) -> String {
    format!("{:.1} kHz", sample_rate / 1000.0)
}

/// Terminal display width of `text` (CJK characters count as two columns).
pub(crate) fn text_width(text: &str) -> usize {
    text.width()
}

/// Cuts `text` to at most `max` columns, ending with "…" when shortened.
pub(crate) fn truncate_end(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }

    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let ch_width = ch.width().unwrap_or(0);
        if width + ch_width > max - 1 {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push('…');
    out
}

/// Cuts `text` to at most `max` columns, starting with "…" when shortened, so
/// the end of a path stays visible.
pub(crate) fn truncate_start(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }

    let mut kept = Vec::new();
    let mut width = 0;
    for ch in text.chars().rev() {
        let ch_width = ch.width().unwrap_or(0);
        if width + ch_width > max - 1 {
            break;
        }
        kept.push(ch);
        width += ch_width;
    }
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

/// Shows a directory with the home folder abbreviated to `~`.
pub(crate) fn display_dir(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    path.display().to_string()
}

pub(crate) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// `ls`-style 12-column timestamp: "Nov 03 14:22" this year, "Nov 03  2025" before.
pub(crate) fn format_modified(time: SystemTime) -> String {
    let time: DateTime<Local> = time.into();
    if time.year() == Local::now().year() {
        time.format("%b %d %H:%M").to_string()
    } else {
        time.format("%b %d  %Y").to_string()
    }
}

pub(crate) fn format_channels(channels: usize) -> String {
    match channels {
        1 => "mono".to_string(),
        2 => "stereo".to_string(),
        n => format!("{n} ch"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_display_width() {
        assert_eq!(truncate_end("meeting-notes.wav", 8), "meeting…");
        assert_eq!(truncate_end("short", 8), "short");
        assert_eq!(truncate_end("录音文件名称.wav", 7), "录音文…");
        assert_eq!(truncate_start("/a/b/c/Music", 7), "…/Music");
        assert_eq!(text_width("录音"), 4);
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2_200_000), "2.1 MB");
        assert_eq!(format_size(150 * 1024 * 1024), "150 MB");
    }
}
