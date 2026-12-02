use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    prelude::{CrosstermBackend, Terminal},
};
use std::{io::Stdout, time::Duration};

use crate::tui::{render, ActiveTab, App, NavigationLevel, PlayFocus};

pub(crate) fn run_app(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    let mut app = App::new();

    loop {
        app.poll_recording_stop();

        if app.active_tab == ActiveTab::Rec && app.navigation_level == NavigationLevel::TabContent {
            app.poll_recording();
        }

        terminal.draw(|frame| render::render(frame.area(), frame, &app))?;

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }

        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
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
/// device list first, since those are levels too).
pub(crate) fn handle_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Flow {
    let in_content = app.navigation_level == NavigationLevel::TabContent;
    let tab = app.active_tab;
    let in_play_browser = in_content && tab == ActiveTab::Play && app.is_in_play_browser();
    let in_play_preview = in_content && tab == ActiveTab::Play && app.is_in_play_preview();
    let typing_play_filter = in_play_browser && app.play_focus == PlayFocus::Filter;
    let typing_rec_name = in_content && tab == ActiveTab::Rec && app.recording_session.is_none();

    match code {
        // q quits, except where it is a letter being typed.
        KeyCode::Char('q') if !typing_rec_name && !typing_play_filter => return Flow::Quit,

        // Esc: one level back.
        KeyCode::Esc if !in_content => return Flow::Quit,
        KeyCode::Esc if in_play_preview => app.leave_preview(),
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
        KeyCode::Enter if in_play_preview => app.activate_selected_entry(),

        // Other screens.
        key if tab == ActiveTab::Settings => app.handle_settings_key(key),
        key if tab == ActiveTab::Rec => app.handle_rec_key(key),
        KeyCode::Backspace | KeyCode::Enter if tab == ActiveTab::About => app.leave_active_tab(),
        _ => {}
    }
    Flow::Continue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::{audio::load_audio_preview, PlayView};

    fn press(app: &mut App, code: KeyCode) -> Flow {
        handle_key(app, code, KeyModifiers::NONE)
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
