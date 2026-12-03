use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    prelude::{CrosstermBackend, Terminal},
};
use std::{io::Stdout, time::Duration};

use crate::tui::{render, ActiveTab, App, AudioPreview, NavigationLevel, PlayFocus};

pub(crate) fn run_app(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    preview: Option<AudioPreview>,
) -> Result<()> {
    let mut app = App::new();
    if let Some(preview) = preview {
        app.open_preview(preview);
    }

    loop {
        app.poll_recording_stop();

        if app.active_tab == ActiveTab::Rec && app.navigation_level == NavigationLevel::TabContent {
            app.poll_recording();
        }
        app.sync_input_preview();

        terminal.draw(|frame| render::render(frame.area(), frame, &app))?;

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }

        let Event::Key(key) = event::read()? else {
            continue;
        };
        // Repeats (only reported by some terminals) count as presses, so a
        // held arrow keeps scrubbing.
        if key.kind == KeyEventKind::Release {
            continue;
        }

        let size = terminal.size()?;
        app.play_page_size = render::play_list_rows(Rect::new(0, 0, size.width, size.height));

        if handle_key(&mut app, key.code, key.modifiers) == Flow::Quit {
            break;
        }
    }

    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Continue,
    Quit,
}

/// Applies one key press. Esc always goes back exactly one level:
/// playback → file list → home → quit (and clears a search or closes a
/// device list first, since those are levels too). While recording, Esc
/// pauses and asks before discarding the take.
pub(crate) fn handle_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Flow {
    let in_content = app.navigation_level == NavigationLevel::TabContent;
    let tab = app.active_tab;
    let in_play_browser = in_content && tab == ActiveTab::Play && app.is_in_play_browser();
    let in_play_preview = in_content && tab == ActiveTab::Play && app.is_in_play_preview();
    let typing_play_filter = in_play_browser && app.play_focus == PlayFocus::Filter;
    let typing_rec_name = in_content && tab == ActiveTab::Rec && app.recording_session.is_none();
    let recording = in_content && tab == ActiveTab::Rec && app.recording_session.is_some();

    match code {
        // q quits, except where it is a letter being typed.
        // Never while recording: quitting would leave a half-written file.
        KeyCode::Char('q') if !typing_rec_name && !typing_play_filter && !recording => {
            return Flow::Quit;
        }

        // Esc: one level back.
        KeyCode::Esc if !in_content => return Flow::Quit,
        KeyCode::Esc if in_play_preview => app.leave_preview(),
        // Recording: Esc asks whether to discard the take (or closes that prompt).
        KeyCode::Esc if recording => app.handle_rec_key(code),
        KeyCode::Esc if typing_play_filter && !app.play_filter.is_empty() => {
            app.clear_play_filter();
        }
        KeyCode::Esc if tab == ActiveTab::Settings && app.device_settings.is_selecting_device() => {
            app.device_settings.leave_field();
        }
        KeyCode::Esc => app.leave_active_tab(),

        // Home menu.
        KeyCode::Up | KeyCode::Char('k') if !in_content => app.previous_tab(),
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab if !in_content => app.next_tab(),
        KeyCode::Enter if !in_content => app.enter_active_tab(),

        // Play.
        key if in_play_browser => app.handle_play_browser_key(key, modifiers),
        KeyCode::Char(' ') if in_play_preview => app.toggle_pause(),
        KeyCode::Backspace if in_play_preview => app.leave_preview(),
        KeyCode::Char('l') if in_play_preview => app.toggle_loop(),
        KeyCode::Left if in_play_preview => app.scrub(false),
        KeyCode::Right if in_play_preview => app.scrub(true),
        KeyCode::Up | KeyCode::Down if in_play_preview => {
            let seconds = jump_seconds(modifiers);
            // Like a list: up is back towards the start, down is onwards.
            app.seek_by(if code == KeyCode::Down {
                seconds
            } else {
                -seconds
            });
        }
        KeyCode::Enter if in_play_preview => app.activate_selected_entry(),

        // Other screens.
        key if tab == ActiveTab::Settings => app.handle_settings_key(key),
        key if tab == ActiveTab::Rec => app.handle_rec_key(key),
        KeyCode::Backspace | KeyCode::Enter if tab == ActiveTab::About => app.leave_active_tab(),
        _ => {}
    }
    Flow::Continue
}

/// ↑↓ jump 1 s, with Shift 3 s, with Option (Alt) 10 s.
fn jump_seconds(modifiers: KeyModifiers) -> f64 {
    if modifiers.contains(KeyModifiers::ALT) {
        10.0
    } else if modifiers.contains(KeyModifiers::SHIFT) {
        3.0
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::{audio::load_audio_preview, PlayView};

    fn press(app: &mut App, code: KeyCode) -> Flow {
        handle_key(app, code, KeyModifiers::NONE)
    }

    /// Starts a real recording into a temp file. None without an input device.
    fn start_test_recording(tag: &str) -> Option<(App, std::path::PathBuf)> {
        let mut app = App::new();
        app.active_tab = ActiveTab::Rec;
        app.navigation_level = NavigationLevel::TabContent;
        let path = std::env::temp_dir().join(format!("asak-test-{tag}-{}", std::process::id()));
        app.rec_file_name = path.display().to_string();
        press(&mut app, KeyCode::Enter);
        if app.recording_session.is_none() {
            assert!(
                std::env::var_os("ASAK_REQUIRE_TEST_AUDIO").is_none(),
                "failed to open the test input: {:?}",
                app.recording_error
            );
            eprintln!("no input device; skipping");
            return None;
        }
        Some((app, path.with_extension("wav")))
    }

    fn wait_for_stop(app: &mut App) {
        for _ in 0..200 {
            app.poll_recording_stop();
            if app.pending_recording_stop.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("recording never finished");
    }

    fn recorded_frames(app: &mut App) -> usize {
        app.poll_recording();
        app.recording_session.as_ref().unwrap().recorded_frames
    }

    fn wait_for_frames_after(app: &mut App, previous: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while recorded_frames(app) <= previous {
            assert!(std::time::Instant::now() < deadline, "no new input frames");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn space_pauses_and_resumes_recording_and_enter_saves() {
        let Some((mut app, path)) = start_test_recording("pause") else {
            return;
        };
        wait_for_frames_after(&mut app, 0);

        press(&mut app, KeyCode::Char(' '));
        assert!(app.is_recording_paused());
        // Let anything captured before the pause arrive, then nothing more may.
        std::thread::sleep(Duration::from_millis(100));
        let paused_at = recorded_frames(&mut app);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            recorded_frames(&mut app),
            paused_at,
            "recorded while paused"
        );

        press(&mut app, KeyCode::Char(' '));
        assert!(!app.is_recording_paused());
        wait_for_frames_after(&mut app, paused_at);

        // q must not quit (and lose the file) while recording.
        assert_eq!(press(&mut app, KeyCode::Char('q')), Flow::Continue);
        assert!(app.recording_session.is_some());

        press(&mut app, KeyCode::Enter);
        assert!(app.recording_session.is_none());
        wait_for_stop(&mut app);
        assert!(path.exists(), "the take was not saved");
        assert_eq!(app.last_recording_path.as_deref(), Some(path.as_path()));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn esc_while_recording_asks_before_discarding() {
        let Some((mut app, path)) = start_test_recording("discard") else {
            return;
        };

        // Esc pauses and asks; Esc again goes back to recording.
        assert_eq!(press(&mut app, KeyCode::Esc), Flow::Continue);
        assert!(app.rec_discard_prompt.is_some());
        assert!(app.is_recording_paused());
        press(&mut app, KeyCode::Esc);
        assert!(app.rec_discard_prompt.is_none());
        assert!(!app.is_recording_paused());
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);

        // Enter on the default choice keeps the take as well.
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Enter);
        assert!(app.rec_discard_prompt.is_none());
        assert!(app.recording_session.is_some());
        assert!(!app.is_recording_paused());

        // A take paused by hand is still paused after going back.
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Esc);
        assert!(app.is_recording_paused());

        // Choosing discard deletes the file and stays on the record screen.
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        assert!(app.recording_session.is_none());
        assert!(app.rec_discard_prompt.is_none());
        wait_for_stop(&mut app);
        assert!(!path.exists(), "the discarded take is still on disk");
        assert_eq!(app.active_tab, ActiveTab::Rec);
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);
        assert!(app.last_recording_path.is_none());
        assert!(app.recording_error.is_none());
    }

    #[test]
    fn esc_goes_back_one_level_at_a_time() {
        let mut app = App::new();
        assert_eq!(press(&mut app, KeyCode::Enter), Flow::Continue);
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);
        assert_eq!(app.active_tab, ActiveTab::Play);

        // Pretend a track is open (no audio device needed for the view itself).
        let melody = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/melody.wav");
        app.play_focus = PlayFocus::List;
        app.play_view = PlayView::Preview(load_audio_preview(&melody).unwrap());

        // Playback → file list, still inside Play.
        assert_eq!(press(&mut app, KeyCode::Esc), Flow::Continue);
        assert!(app.is_in_play_browser());
        assert!(app.playback_session.is_none());
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);
        assert_eq!(app.play_focus, PlayFocus::List);

        // File list → home.
        assert_eq!(press(&mut app, KeyCode::Esc), Flow::Continue);
        assert_eq!(app.navigation_level, NavigationLevel::TabSelect);

        // Home → quit.
        assert_eq!(press(&mut app, KeyCode::Esc), Flow::Quit);
    }

    #[test]
    fn esc_closes_inner_levels_first() {
        let mut app = App::new();
        press(&mut app, KeyCode::Enter);

        // A search is cleared before leaving the folder view.
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(press(&mut app, KeyCode::Esc), Flow::Continue);
        assert!(app.play_filter.is_empty());
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);

        // An open device list closes before leaving Settings.
        press(&mut app, KeyCode::Esc);
        app.active_tab = ActiveTab::Settings;
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert!(app.device_settings.is_selecting_device());
        press(&mut app, KeyCode::Esc);
        assert!(!app.device_settings.is_selecting_device());
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.navigation_level, NavigationLevel::TabSelect);
    }

    #[test]
    fn q_is_typed_in_text_inputs_and_quits_elsewhere() {
        let mut app = App::new();
        press(&mut app, KeyCode::Enter);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Flow::Continue);
        assert_eq!(app.play_filter, "q");
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Down);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Flow::Quit);
    }
}
