use anyhow::Result;
use crossterm::{
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::prelude::{CrosstermBackend, Terminal};
use std::{io::stdout, path::PathBuf};

mod audio;
mod constants;
mod level_meter;
mod record_options;
mod render;
mod runtime;
mod settings;
mod state;
mod theme;
mod util;
mod waveform;

pub(crate) use constants::*;
pub(crate) use level_meter::*;
pub(crate) use record_options::*;
pub(crate) use settings::*;
pub(crate) use state::*;
pub(crate) use util::*;
pub(crate) use waveform::*;

/// Runs the app. With a file, it is decoded first, so a missing or
/// unreadable file is reported in the shell instead of inside the app.
pub fn run(file: Option<PathBuf>) -> Result<()> {
    let preview = file
        .map(|path| {
            let path = std::path::absolute(&path)?;
            anyhow::ensure!(path.exists(), "'{}' does not exist", path.display());
            anyhow::ensure!(path.is_file(), "'{}' is not a file", path.display());
            audio::load_audio_preview(&path)
        })
        .transpose()?;

    enable_raw_mode()?;
    let mut terminal_stdout = stdout();
    execute!(terminal_stdout, EnterAlternateScreen)?;

    let result = runtime::run_app(
        &mut Terminal::new(CrosstermBackend::new(terminal_stdout))?,
        preview,
    );

    disable_raw_mode()?;
    execute!(stdout(), LeaveAlternateScreen)?;

    result
}
