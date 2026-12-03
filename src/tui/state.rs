use anyhow::Result;
use crossbeam::channel::{unbounded, Receiver, Sender, TryRecvError};
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::widgets::ListState;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crate::tui::{
    audio::{
        input_caps, load_audio_preview, load_browser_entries, start_input_preview, start_playback,
        start_recording_session, ChannelPan, InputPreview, OwnedStream, StreamFault,
    },
    char_to_byte_index, default_recording_cursor, default_recording_name, downmix_interleaved,
    ChannelLevel, DeviceSettings, InputCaps, RecMeter, RecordOptions, WavDepth,
    RECENT_WAVEFORM_VIEW_SECONDS,
};

/// How long the highlight rests on an input before its level is opened, so
/// stepping past a Bluetooth headset's microphone does not switch the
/// headset into call mode.
const PREVIEW_SETTLE: Duration = Duration::from_millis(350);

/// The rows of the record screen, top to bottom; ↑↓ moves between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecField {
    Name,
    Input,
    SampleRate,
    BitDepth,
}

impl RecField {
    const ALL: [Self; 4] = [Self::Name, Self::Input, Self::SampleRate, Self::BitDepth];

    fn step(self, forward: bool) -> Self {
        let index = Self::ALL
            .iter()
            .position(|field| *field == self)
            .unwrap_or(0);
        let next = if forward {
            (index + 1).min(Self::ALL.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        Self::ALL[next]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveTab {
    Play,
    Rec,
    Settings,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationLevel {
    TabSelect,
    TabContent,
}

impl ActiveTab {
    /// Menu order on the home screen.
    pub(crate) const ALL: [Self; 4] = [Self::Play, Self::Rec, Self::Settings, Self::About];

    pub(crate) fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Rec => "record",
            Self::Settings => "settings",
            Self::About => "about",
        }
    }

    /// One-line description shown under the home menu.
    pub(crate) fn tagline(self) -> &'static str {
        match self {
            Self::Play => "browse folders and preview audio files",
            Self::Rec => "record from an input device to a wav file",
            Self::Settings => "choose playback and recording devices",
            Self::About => "version and project info",
        }
    }

    pub(crate) fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub(crate) fn previous(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone)]
pub(crate) enum BrowserEntryKind {
    Parent,
    Directory,
    AudioFile,
}

#[derive(Debug, Clone)]
pub(crate) struct BrowserEntry {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) kind: BrowserEntryKind,
    /// File size in bytes; `None` for folders.
    pub(crate) size: Option<u64>,
    pub(crate) modified: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone)]
pub(crate) struct AudioPreview {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) format: String,
    pub(crate) duration: f32,
    pub(crate) sample_rate: f64,
    pub(crate) channels: usize,
    /// Where each channel goes when mixed down to stereo.
    pub(crate) channel_pans: Vec<ChannelPan>,
    pub(crate) samples: Vec<Vec<f32>>,
    pub(crate) waveform: Vec<f32>,
    /// Whole-file peak per channel, for the meter before playback starts.
    pub(crate) meters: Vec<ChannelLevel>,
}

#[derive(Debug, Clone)]
pub(crate) enum PlayView {
    Browser,
    Preview(AudioPreview),
    PreviewError { path: PathBuf, message: String },
}

/// Which part of the Play browser receives keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayFocus {
    /// The search box at the top: typed characters edit the filter.
    Filter,
    /// The entry list: keys navigate and open entries.
    List,
}

/// Filter state of a folder the browser descended from, restored on the way back up.
#[derive(Debug, Clone)]
pub(crate) struct PlayFilterFrame {
    pub(crate) dir: PathBuf,
    pub(crate) filter: String,
    pub(crate) selected: Option<PathBuf>,
}

/// Shared by the UI and the audio callback.
#[derive(Debug, Default)]
pub(crate) struct PlaybackControl {
    /// The next frame to play; the file's length once playback has ended.
    pub(crate) pointer: AtomicUsize,
    pub(crate) is_paused: AtomicBool,
    /// Start again from the top at the end, instead of stopping.
    pub(crate) looping: AtomicBool,
}

/// Left/right held down: each repeat moves further, like a tape spooling up.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scrub {
    forward: bool,
    last: Instant,
    repeats: u32,
}

/// Seconds moved by the first left/right press, the most per repeat, and
/// the growth per repeat while the key is held.
const SCRUB_FIRST_STEP: f64 = 0.2;
const SCRUB_MAX_STEP: f64 = 1.5;
const SCRUB_GROWTH: f64 = 1.07;
/// A press within this long of the last one in the same direction counts
/// as the key being held (covers the pause before key repeat starts).
const SCRUB_HOLD_GAP: Duration = Duration::from_millis(600);

pub(crate) struct PlaybackSession {
    pub(crate) _stream: OwnedStream,
    pub(crate) control: Arc<PlaybackControl>,
    /// The file's own channels, resampled to the output rate; mixed onto
    /// the device's channels as they play.
    pub(crate) samples: Arc<Vec<Vec<f32>>>,
    pub(crate) frame_len: usize,
    pub(crate) sample_rate: f64,
    /// The output actually opened: the default one when the device chosen
    /// in Settings is missing.
    pub(crate) device_name: String,
    /// Set if the output stopped, such as the device being unplugged.
    pub(crate) fault: StreamFault,
}

pub(crate) enum RecordingMessage {
    Samples(Vec<f32>),
    Stop,
}

pub(crate) struct RecordingSession {
    pub(crate) _stream: OwnedStream,
    pub(crate) rx: Receiver<Vec<f32>>,
    pub(crate) writer_tx: Sender<RecordingMessage>,
    pub(crate) output_path: PathBuf,
    pub(crate) writer_thread: JoinHandle<Result<()>>,
    /// While set, the input callback drops what the microphone delivers.
    pub(crate) is_paused: Arc<AtomicBool>,
    /// Mono frames recorded so far (paused time is not counted).
    pub(crate) recorded_frames: usize,
    pub(crate) sample_rate: f64,
    pub(crate) channels: usize,
    pub(crate) device_name: String,
    pub(crate) recent_samples: Vec<f32>,
    pub(crate) wav_depth: WavDepth,
    /// Per-channel input levels; the waveform above is a mono mix, which
    /// could hide one channel clipping.
    pub(crate) meter: RecMeter,
    /// Set if the input stopped delivering, such as a changed sample rate.
    pub(crate) fault: StreamFault,
}

impl RecordingSession {
    pub(crate) fn is_paused(&self) -> bool {
        self.is_paused.load(Ordering::Relaxed)
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.is_paused.store(paused, Ordering::Relaxed);
    }

    pub(crate) fn recorded_seconds(&self) -> f64 {
        self.recorded_frames as f64 / self.sample_rate.max(1.0)
    }
}

pub(crate) struct PendingRecordingStop {
    pub(crate) rx: Receiver<Result<PathBuf>>,
    /// The take is being deleted rather than saved.
    pub(crate) discard: bool,
    /// Why the take ended on its own, shown once it is saved.
    pub(crate) note: Option<String>,
}

/// The "discard this take?" prompt shown over a recording after Esc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiscardPrompt {
    /// Which choice is highlighted; "keep" is the default, so a stray Enter
    /// never throws a take away.
    pub(crate) discard_selected: bool,
    /// Whether the take was already paused, so going back restores it.
    pub(crate) was_paused: bool,
}

pub(crate) struct App {
    pub(crate) active_tab: ActiveTab,
    pub(crate) navigation_level: NavigationLevel,
    pub(crate) play_dir: PathBuf,
    pub(crate) play_entries: Vec<BrowserEntry>,
    pub(crate) play_list_state: ListState,
    /// Filter typed for the current folder.
    pub(crate) play_filter: String,
    /// Indices into `play_entries` that match `play_filter`.
    pub(crate) play_visible: Vec<usize>,
    pub(crate) play_filter_stack: Vec<PlayFilterFrame>,
    pub(crate) play_focus: PlayFocus,
    /// Rows moved by PageUp/PageDown; updated from the terminal height.
    pub(crate) play_page_size: usize,
    pub(crate) play_view: PlayView,
    pub(crate) playback_session: Option<PlaybackSession>,
    pub(crate) scrub: Option<Scrub>,
    pub(crate) rec_file_name: String,
    pub(crate) rec_cursor_position: usize,
    pub(crate) rec_focus: RecField,
    pub(crate) rec_options: RecordOptions,
    /// What the selected input can record; None without a usable device.
    pub(crate) rec_caps: Option<InputCaps>,
    pub(crate) device_settings: DeviceSettings,
    pub(crate) recording_session: Option<RecordingSession>,
    /// The input being chosen, opened to show its level before a take.
    pub(crate) input_preview: Option<InputPreview>,
    /// The input that could not be opened for its level, and why.
    pub(crate) input_preview_error: Option<(Option<String>, String)>,
    /// The input the preview should switch to, and since when.
    preview_wanted: Option<(Option<String>, Instant)>,
    pub(crate) rec_discard_prompt: Option<DiscardPrompt>,
    pub(crate) pending_recording_stop: Option<PendingRecordingStop>,
    pub(crate) recording_error: Option<String>,
    pub(crate) last_recording_path: Option<PathBuf>,
}

impl App {
    pub(crate) fn new() -> Self {
        let rec_options = RecordOptions::default();
        let rec_file_name = default_recording_name();
        let rec_cursor_position = default_recording_cursor(&rec_file_name);
        let play_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let play_entries = load_browser_entries(&play_dir);

        let mut app = Self {
            active_tab: ActiveTab::Play,
            navigation_level: NavigationLevel::TabSelect,
            play_dir,
            play_entries,
            play_list_state: ListState::default(),
            play_filter: String::new(),
            play_visible: Vec::new(),
            play_filter_stack: Vec::new(),
            play_focus: PlayFocus::Filter,
            play_page_size: 10,
            play_view: PlayView::Browser,
            playback_session: None,
            scrub: None,
            rec_file_name,
            rec_cursor_position,
            rec_focus: RecField::Name,
            rec_options,
            rec_caps: None,
            device_settings: DeviceSettings::new(),
            recording_session: None,
            input_preview: None,
            input_preview_error: None,
            preview_wanted: None,
            rec_discard_prompt: None,
            pending_recording_stop: None,
            recording_error: None,
            last_recording_path: None,
        };
        app.apply_play_filter(None);
        app.refresh_rec_caps();
        app
    }

    pub(crate) fn next_tab(&mut self) {
        self.active_tab = self.active_tab.next();
    }

    pub(crate) fn previous_tab(&mut self) {
        self.active_tab = self.active_tab.previous();
    }

    pub(crate) fn enter_active_tab(&mut self) {
        if self.active_tab == ActiveTab::Rec
            && self.recording_session.is_none()
            && self.rec_file_name.is_empty()
        {
            self.reset_recording_name();
        }
        if self.active_tab == ActiveTab::Rec && self.recording_session.is_none() {
            // The input may have been changed in Settings since.
            self.refresh_rec_caps();
            self.rec_focus = RecField::Name;
        }
        if self.active_tab == ActiveTab::Play && self.is_in_play_browser() {
            self.play_focus = PlayFocus::Filter;
        }
        self.navigation_level = NavigationLevel::TabContent;
    }

    pub(crate) fn handle_play_browser_key(&mut self, key: KeyCode, modifiers: KeyModifiers) {
        match self.play_focus {
            PlayFocus::Filter => match key {
                KeyCode::Down | KeyCode::Enter | KeyCode::Tab => self.focus_play_list(0),
                KeyCode::PageDown => self.focus_play_list(self.play_page_size.saturating_sub(1)),
                KeyCode::Backspace if !self.play_filter.is_empty() => self.pop_play_filter_char(),
                KeyCode::Backspace => self.go_to_parent_directory(),
                KeyCode::Char(ch)
                    if !ch.is_control()
                        && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.push_play_filter_char(ch);
                }
                _ => {}
            },
            PlayFocus::List => match key {
                KeyCode::Up | KeyCode::Char('k') => self.move_play_selection_up(1),
                KeyCode::Down | KeyCode::Char('j') => self.move_play_selection_down(1),
                KeyCode::PageUp => self.move_play_selection_up(self.play_page_size),
                KeyCode::PageDown => self.move_play_selection_down(self.play_page_size),
                KeyCode::Home => self.select_play_index(0),
                KeyCode::End => self.select_play_index(usize::MAX),
                KeyCode::Char('/') | KeyCode::BackTab => self.play_focus = PlayFocus::Filter,
                KeyCode::Enter => self.activate_selected_entry(),
                KeyCode::Backspace => self.go_to_parent_directory(),
                _ => {}
            },
        }
    }

    /// Moves from the search box into the list, `offset` rows below the current selection.
    fn focus_play_list(&mut self, offset: usize) {
        if self.play_visible.is_empty() {
            return;
        }
        self.play_focus = PlayFocus::List;
        let current = self.play_list_state.selected().unwrap_or(0);
        self.select_play_index(current.saturating_add(offset));
    }

    /// Moves the selection up; at the top of the list, focus returns to the search box.
    fn move_play_selection_up(&mut self, rows: usize) {
        match self.play_list_state.selected() {
            Some(0) | None => self.play_focus = PlayFocus::Filter,
            Some(index) => self.select_play_index(index.saturating_sub(rows)),
        }
    }

    fn move_play_selection_down(&mut self, rows: usize) {
        let current = self.play_list_state.selected().unwrap_or(0);
        self.select_play_index(current.saturating_add(rows));
    }

    fn select_play_index(&mut self, index: usize) {
        let selected = match self.play_visible.len() {
            0 => None,
            len => Some(index.min(len - 1)),
        };
        self.play_list_state.select(selected);
        self.keep_play_selection_visible();
    }

    /// Scrolls the list (the `ListState` offset) just enough to show the selection.
    fn keep_play_selection_visible(&mut self) {
        let rows = self.play_page_size.max(1);
        let offset = self.play_list_state.offset();
        let offset = match self.play_list_state.selected() {
            None => 0,
            Some(selected) if selected < offset => selected,
            Some(selected) if selected >= offset + rows => selected + 1 - rows,
            Some(_) => offset,
        };
        *self.play_list_state.offset_mut() = offset;
    }

    pub(crate) fn leave_active_tab(&mut self) {
        if self.active_tab == ActiveTab::Play && self.is_in_play_preview() {
            self.leave_preview();
        }

        if self.active_tab == ActiveTab::Rec && self.recording_session.is_some() {
            self.stop_recording();
        }

        self.navigation_level = NavigationLevel::TabSelect;
    }

    pub(crate) fn is_in_play_browser(&self) -> bool {
        matches!(self.play_view, PlayView::Browser)
    }

    pub(crate) fn is_in_play_preview(&self) -> bool {
        !self.is_in_play_browser()
    }

    pub(crate) fn selected_entry(&self) -> Option<&BrowserEntry> {
        self.play_list_state
            .selected()
            .and_then(|index| self.play_visible.get(index))
            .and_then(|&index| self.play_entries.get(index))
    }

    /// Entries of the current folder that match the filter, in display order.
    pub(crate) fn visible_entries(&self) -> impl Iterator<Item = &BrowserEntry> {
        self.play_visible
            .iter()
            .filter_map(|&index| self.play_entries.get(index))
    }

    /// Recomputes the visible entries and selects `select_path` if it is still
    /// visible, otherwise the first match.
    fn apply_play_filter(&mut self, select_path: Option<&std::path::Path>) {
        let needle = self.play_filter.to_lowercase();
        self.play_visible = self
            .play_entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| needle.is_empty() || entry.name.to_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect();

        let selected = select_path
            .and_then(|path| self.visible_entries().position(|entry| entry.path == path))
            .or_else(|| (!self.play_visible.is_empty()).then_some(0));
        self.play_list_state.select(selected);
        self.keep_play_selection_visible();
    }

    pub(crate) fn push_play_filter_char(&mut self, ch: char) {
        self.play_filter.push(ch);
        self.apply_play_filter(None);
    }

    pub(crate) fn pop_play_filter_char(&mut self) {
        self.play_filter.pop();
        let selected = self.selected_entry().map(|entry| entry.path.clone());
        self.apply_play_filter(selected.as_deref());
    }

    pub(crate) fn clear_play_filter(&mut self) {
        let selected = self.selected_entry().map(|entry| entry.path.clone());
        self.play_filter.clear();
        self.apply_play_filter(selected.as_deref());
    }

    pub(crate) fn activate_selected_entry(&mut self) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };

        match entry.kind {
            BrowserEntryKind::Parent => self.go_to_parent_directory(),
            BrowserEntryKind::Directory => self.enter_child_directory(entry.path),
            BrowserEntryKind::AudioFile => match load_audio_preview(&entry.path) {
                Ok(preview) => self.play_preview(preview),
                Err(err) => {
                    self.stop_playback();
                    self.play_view = PlayView::PreviewError {
                        path: entry.path,
                        message: err.to_string(),
                    };
                }
            },
        }
    }

    /// Opens a file given on the command line: the Play screen starts on it,
    /// and Esc leads to the file list of its folder with the file selected.
    pub(crate) fn open_preview(&mut self, preview: AudioPreview) {
        self.sync_play_browser_to_path(&preview.path);
        self.active_tab = ActiveTab::Play;
        self.navigation_level = NavigationLevel::TabContent;
        self.play_focus = if self.play_visible.is_empty() {
            PlayFocus::Filter
        } else {
            PlayFocus::List
        };
        self.play_preview(preview);
    }

    fn play_preview(&mut self, preview: AudioPreview) {
        self.stop_playback();
        self.play_view = match start_playback(&preview, self.device_settings.selected_output_name())
        {
            Ok(session) => {
                self.playback_session = Some(session);
                PlayView::Preview(preview)
            }
            Err(err) => PlayView::PreviewError {
                path: preview.path,
                message: err.to_string(),
            },
        };
    }

    /// Enters a sub folder with an empty, focused search box, remembering this
    /// folder's filter.
    fn enter_child_directory(&mut self, next_dir: PathBuf) {
        self.play_filter_stack.push(PlayFilterFrame {
            dir: self.play_dir.clone(),
            filter: std::mem::take(&mut self.play_filter),
            selected: Some(next_dir.clone()),
        });
        self.change_directory(next_dir, String::new(), None);
        self.play_focus = PlayFocus::Filter;
    }

    /// Goes up one folder, restoring the filter that folder had when it was left
    /// and putting the cursor back on the folder we came from.
    pub(crate) fn go_to_parent_directory(&mut self) {
        let Some(parent) = self.play_dir.parent().map(|parent| parent.to_path_buf()) else {
            return;
        };
        self.play_focus = PlayFocus::List;

        match self.play_filter_stack.pop() {
            Some(frame) if frame.dir == parent => {
                self.change_directory(parent, frame.filter, frame.selected);
            }
            _ => {
                // Went above where the history starts: nothing to restore.
                self.play_filter_stack.clear();
                let came_from = self.play_dir.clone();
                self.change_directory(parent, String::new(), Some(came_from));
            }
        }
        if self.play_visible.is_empty() {
            self.play_focus = PlayFocus::Filter;
        }
    }

    pub(crate) fn leave_preview(&mut self) {
        self.stop_playback();
        self.play_view = PlayView::Browser;
    }

    fn change_directory(&mut self, next_dir: PathBuf, filter: String, select: Option<PathBuf>) {
        self.stop_playback();
        self.play_dir = next_dir;
        self.play_entries = load_browser_entries(&self.play_dir);
        self.play_view = PlayView::Browser;
        self.play_filter = filter;
        self.apply_play_filter(select.as_deref());
    }

    fn sync_play_browser_to_path(&mut self, path: &std::path::Path) {
        let Some(parent) = path.parent() else {
            return;
        };

        // Jumping to the new recording starts a fresh browsing history.
        self.play_filter_stack.clear();
        self.change_directory(
            parent.to_path_buf(),
            String::new(),
            Some(path.to_path_buf()),
        );
    }

    pub(crate) fn stop_playback(&mut self) {
        self.playback_session = None;
    }

    /// Space: pause or resume; at the end, play again from the top.
    pub(crate) fn toggle_pause(&mut self) {
        if self.is_playback_finished() {
            if let Some(session) = &self.playback_session {
                session.control.pointer.store(0, Ordering::Relaxed);
                session.control.is_paused.store(false, Ordering::Relaxed);
            }
            return;
        }
        if let Some(session) = &self.playback_session {
            let paused = session.control.is_paused.load(Ordering::Relaxed);
            session.control.is_paused.store(!paused, Ordering::Relaxed);
        }
    }

    pub(crate) fn is_playback_paused(&self) -> bool {
        self.playback_session
            .as_ref()
            .map(|session| session.control.is_paused.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// Played to the end with looping off.
    pub(crate) fn is_playback_finished(&self) -> bool {
        self.playback_session.as_ref().is_some_and(|session| {
            session.control.pointer.load(Ordering::Relaxed) >= session.frame_len
        })
    }

    pub(crate) fn is_playback_looping(&self) -> bool {
        self.playback_session
            .as_ref()
            .is_some_and(|session| session.control.looping.load(Ordering::Relaxed))
    }

    pub(crate) fn toggle_loop(&mut self) {
        if let Some(session) = &self.playback_session {
            session.control.looping.fetch_xor(true, Ordering::Relaxed);
        }
    }

    /// Moves the playhead by `seconds`, stopping at either end (wrapping
    /// round instead while looping). Playback carries on from there.
    pub(crate) fn seek_by(&mut self, seconds: f64) {
        let Some(session) = &self.playback_session else {
            return;
        };
        let target = seek_target(
            session.control.pointer.load(Ordering::Relaxed),
            (seconds * session.sample_rate).round() as i64,
            session.frame_len,
            session.control.looping.load(Ordering::Relaxed),
        );
        session.control.pointer.store(target, Ordering::Relaxed);
    }

    /// Left/right: a short step for a tap, growing while the key is held.
    pub(crate) fn scrub(&mut self, forward: bool) {
        let now = Instant::now();
        let repeats = match self.scrub {
            Some(scrub) if scrub.forward == forward && now - scrub.last < SCRUB_HOLD_GAP => {
                scrub.repeats + 1
            }
            _ => 0,
        };
        self.scrub = Some(Scrub {
            forward,
            last: now,
            repeats,
        });
        let step = (SCRUB_FIRST_STEP * SCRUB_GROWTH.powi(repeats as i32)).min(SCRUB_MAX_STEP);
        self.seek_by(if forward { step } else { -step });
    }

    pub(crate) fn playback_snapshot(&self) -> Option<PlaybackSnapshot> {
        self.playback_session
            .as_ref()
            .map(|session| PlaybackSnapshot {
                pointer: session.control.pointer.load(Ordering::Relaxed),
                frame_len: session.frame_len,
                sample_rate: session.sample_rate,
                samples: session.samples.clone(),
            })
    }

    pub(crate) fn poll_recording(&mut self) {
        let Some(session) = &mut self.recording_session else {
            return;
        };
        // An input that stops (unplugged, or its sample rate changed) cannot
        // carry on into the same file: keep what was recorded.
        if let Some(fault) = session.fault.get() {
            self.stop_recording();
            if let Some(pending) = &mut self.pending_recording_stop {
                pending.note = Some(format!("Recording stopped and saved: {fault}"));
            }
            return;
        }

        let chunks = session.rx.try_iter().collect::<Vec<_>>();
        session
            .meter
            .update(chunks.iter().map(Vec::as_slice), std::time::Instant::now());
        for chunk in chunks {
            let mono = downmix_interleaved(&chunk, session.channels);
            if mono.is_empty() {
                continue;
            }

            session.recorded_frames += mono.len();
            session.recent_samples.extend_from_slice(&mono);
        }

        let max_recent_samples =
            (session.sample_rate * RECENT_WAVEFORM_VIEW_SECONDS).max(1.0) as usize;
        if session.recent_samples.len() > max_recent_samples {
            let excess = session.recent_samples.len() - max_recent_samples;
            session.recent_samples.drain(..excess);
        }
    }

    pub(crate) fn poll_recording_stop(&mut self) {
        let Some(pending) = &self.pending_recording_stop else {
            return;
        };

        match pending.rx.try_recv() {
            // A discarded take: stay on the record screen, ready for another.
            Ok(Ok(_)) if pending.discard => {
                self.pending_recording_stop = None;
                self.recording_error = None;
            }
            Ok(Ok(output_path)) => {
                self.recording_error = pending.note.clone();
                self.pending_recording_stop = None;
                self.refresh_rec_caps();
                self.navigation_level = NavigationLevel::TabSelect;
                self.last_recording_path = Some(output_path);
                if let Some(path) = self.last_recording_path.clone() {
                    self.sync_play_browser_to_path(&path);
                }
                self.reset_recording_name();
            }
            Ok(Err(err)) => {
                self.pending_recording_stop = None;
                self.recording_error = Some(err.to_string());
            }
            Err(TryRecvError::Disconnected) => {
                self.pending_recording_stop = None;
                self.recording_error = Some("Writer thread disconnected".to_string());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    pub(crate) fn start_recording(&mut self) {
        if self.recording_session.is_some() || self.pending_recording_stop.is_some() {
            return;
        }

        self.recording_error = None;
        self.last_recording_path = None;
        // The take opens the input itself.
        self.input_preview = None;

        match start_recording_session(
            &self.rec_file_name,
            self.device_settings.selected_input_name(),
            &self.rec_options,
        ) {
            Ok(session) => self.recording_session = Some(session),
            Err(err) => self.recording_error = Some(err.to_string()),
        }
    }

    /// Stops the take and saves it.
    pub(crate) fn stop_recording(&mut self) {
        self.finish_recording(false);
    }

    /// Stops the take and deletes its file.
    pub(crate) fn discard_recording(&mut self) {
        self.finish_recording(true);
    }

    fn finish_recording(&mut self, discard: bool) {
        self.rec_discard_prompt = None;
        if let Some(session) = self.recording_session.take() {
            let RecordingSession {
                _stream,
                writer_tx,
                output_path,
                writer_thread,
                ..
            } = session;

            drop(_stream);
            let _ = writer_tx.send(RecordingMessage::Stop);
            drop(writer_tx);

            let (result_tx, result_rx) = unbounded();
            std::thread::spawn(move || {
                let result = match writer_thread.join() {
                    Ok(Ok(())) if discard => std::fs::remove_file(&output_path)
                        .map(|()| output_path)
                        .map_err(Into::into),
                    Ok(Ok(())) => Ok(output_path),
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(anyhow::anyhow!("Writer thread panicked")),
                };
                let _ = result_tx.send(result);
            });

            self.pending_recording_stop = Some(PendingRecordingStop {
                rx: result_rx,
                discard,
                note: None,
            });
        }
    }

    pub(crate) fn is_recording_paused(&self) -> bool {
        self.recording_session
            .as_ref()
            .is_some_and(RecordingSession::is_paused)
    }

    pub(crate) fn toggle_recording_pause(&mut self) {
        if let Some(session) = &self.recording_session {
            session.set_paused(!session.is_paused());
        }
    }

    /// Esc while recording: pause and ask before throwing the take away.
    pub(crate) fn open_discard_prompt(&mut self) {
        if let Some(session) = &self.recording_session {
            self.rec_discard_prompt = Some(DiscardPrompt {
                discard_selected: false,
                was_paused: session.is_paused(),
            });
            session.set_paused(true);
        }
    }

    /// Back to the take, paused or recording as it was before Esc.
    pub(crate) fn close_discard_prompt(&mut self) {
        if let (Some(prompt), Some(session)) =
            (self.rec_discard_prompt.take(), &self.recording_session)
        {
            session.set_paused(prompt.was_paused);
        }
    }

    /// The input whose level should show now: the selected one, on the
    /// record screen before a take or while its list is open in Settings.
    fn wanted_preview(&self) -> Option<Option<String>> {
        let in_content = self.navigation_level == NavigationLevel::TabContent;
        let on_record_screen = in_content
            && self.active_tab == ActiveTab::Rec
            && self.recording_session.is_none()
            && self.pending_recording_stop.is_none();
        let in_input_list = in_content
            && self.active_tab == ActiveTab::Settings
            && self.device_settings.is_choosing_input();
        (on_record_screen || in_input_list).then(|| {
            self.device_settings
                .selected_input_name()
                .map(str::to_owned)
        })
    }

    /// Opens, swaps or closes the level preview to match what is on screen,
    /// and feeds its meter. An input is opened once the choice has rested
    /// for a moment; one that failed is not retried until another is chosen.
    pub(crate) fn sync_input_preview(&mut self) {
        // A broken preview (its device's rate changed, say) is reopened as
        // it is now, and the record options follow the new format.
        if self
            .input_preview
            .as_ref()
            .is_some_and(|preview| preview.fault.get().is_some())
        {
            self.input_preview = None;
            self.refresh_rec_caps();
        }

        let wanted = self.wanted_preview();
        let current = self
            .input_preview
            .as_ref()
            .map(|preview| &preview.device_name);
        if current == wanted.as_ref() {
            self.preview_wanted = None;
        } else {
            self.input_preview = None;
            let now = Instant::now();
            let since = match &self.preview_wanted {
                Some((pending, since)) if Some(pending) == wanted.as_ref() => *since,
                _ => {
                    self.preview_wanted = wanted.clone().map(|name| (name, now));
                    now
                }
            };
            let settled = now.duration_since(since) >= PREVIEW_SETTLE;
            if let Some(name) = wanted.filter(|_| settled) {
                self.preview_wanted = None;
                let failed_before = self
                    .input_preview_error
                    .as_ref()
                    .is_some_and(|(failed, _)| *failed == name);
                if !failed_before {
                    match start_input_preview(name.as_deref()) {
                        Ok(preview) => {
                            self.input_preview = Some(preview);
                            self.input_preview_error = None;
                        }
                        Err(err) => self.input_preview_error = Some((name, err.to_string())),
                    }
                }
            }
        }
        if let Some(preview) = &mut self.input_preview {
            preview.poll();
        }
    }

    /// Why the selected input shows no level, if it failed to open.
    pub(crate) fn input_preview_failure(&self) -> Option<&str> {
        self.input_preview_error
            .as_ref()
            .filter(|(name, _)| name.as_deref() == self.device_settings.selected_input_name())
            .map(|(_, message)| message.as_str())
    }

    /// The output the file is playing on.
    pub(crate) fn playback_device(&self) -> Option<&str> {
        self.playback_session
            .as_ref()
            .map(|session| session.device_name.as_str())
    }

    /// The playback stream's error, if it stopped.
    pub(crate) fn playback_fault(&self) -> Option<String> {
        self.playback_session
            .as_ref()
            .and_then(|session| session.fault.get())
    }

    /// Reads what the selected input can record and fits the choices to it.
    pub(crate) fn refresh_rec_caps(&mut self) {
        self.rec_caps = input_caps(self.device_settings.selected_input_name()).ok();
        if let Some(caps) = &self.rec_caps {
            self.rec_options.fit(caps);
        }
    }

    /// ←→ on a record option row.
    fn change_rec_option(&mut self, forward: bool) {
        match self.rec_focus {
            RecField::Name => {}
            RecField::Input => {
                if forward {
                    self.device_settings.next_input_device();
                } else {
                    self.device_settings.previous_input_device();
                }
                self.refresh_rec_caps();
            }
            RecField::SampleRate => {
                if let Some(caps) = &self.rec_caps {
                    self.rec_options.cycle_rate(caps, forward);
                }
            }
            RecField::BitDepth => self.rec_options.cycle_depth(forward),
        }
    }

    pub(crate) fn reset_recording_name(&mut self) {
        self.rec_file_name = default_recording_name();
        self.rec_cursor_position = default_recording_cursor(&self.rec_file_name);
    }

    pub(crate) fn rec_name_len(&self) -> usize {
        self.rec_file_name.chars().count()
    }

    pub(crate) fn move_rec_cursor_left(&mut self) {
        self.rec_cursor_position = self.rec_cursor_position.saturating_sub(1);
    }

    pub(crate) fn move_rec_cursor_right(&mut self) {
        self.rec_cursor_position = (self.rec_cursor_position + 1).min(self.rec_name_len());
    }

    pub(crate) fn insert_rec_char(&mut self, ch: char) {
        let byte_index = char_to_byte_index(&self.rec_file_name, self.rec_cursor_position);
        self.rec_file_name.insert(byte_index, ch);
        self.rec_cursor_position += 1;
    }

    pub(crate) fn remove_rec_char_before_cursor(&mut self) {
        if self.rec_cursor_position == 0 {
            return;
        }

        let start = char_to_byte_index(&self.rec_file_name, self.rec_cursor_position - 1);
        let end = char_to_byte_index(&self.rec_file_name, self.rec_cursor_position);
        self.rec_file_name.replace_range(start..end, "");
        self.rec_cursor_position -= 1;
    }

    pub(crate) fn remove_rec_char_at_cursor(&mut self) {
        if self.rec_cursor_position >= self.rec_name_len() {
            return;
        }

        let start = char_to_byte_index(&self.rec_file_name, self.rec_cursor_position);
        let end = char_to_byte_index(&self.rec_file_name, self.rec_cursor_position + 1);
        self.rec_file_name.replace_range(start..end, "");
    }

    pub(crate) fn handle_rec_key(&mut self, key: KeyCode) {
        if let Some(prompt) = &mut self.rec_discard_prompt {
            match key {
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::Char('h')
                | KeyCode::Char('l') => prompt.discard_selected = !prompt.discard_selected,
                KeyCode::Enter if prompt.discard_selected => self.discard_recording(),
                KeyCode::Enter | KeyCode::Esc => self.close_discard_prompt(),
                _ => {}
            }
            return;
        }

        match key {
            KeyCode::Char(' ') if self.recording_session.is_some() => {
                self.toggle_recording_pause();
            }
            KeyCode::Esc if self.recording_session.is_some() => self.open_discard_prompt(),
            KeyCode::Enter if self.recording_session.is_some() => self.stop_recording(),
            KeyCode::Enter => self.start_recording(),
            _ if self.recording_session.is_some() => {}
            // Before a take: ↑↓ picks a row, ←→ moves the cursor in the name
            // or changes the option; typing always edits the name.
            KeyCode::Up | KeyCode::BackTab => self.rec_focus = self.rec_focus.step(false),
            KeyCode::Down | KeyCode::Tab => self.rec_focus = self.rec_focus.step(true),
            KeyCode::Left if self.rec_focus == RecField::Name => self.move_rec_cursor_left(),
            KeyCode::Right if self.rec_focus == RecField::Name => self.move_rec_cursor_right(),
            KeyCode::Left => self.change_rec_option(false),
            KeyCode::Right => self.change_rec_option(true),
            KeyCode::Home
            | KeyCode::End
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Char(_)
                if self.rec_focus != RecField::Name =>
            {
                self.rec_focus = RecField::Name;
                self.handle_rec_key(key);
            }
            KeyCode::Home if self.recording_session.is_none() => self.rec_cursor_position = 0,
            KeyCode::End if self.recording_session.is_none() => {
                self.rec_cursor_position = self.rec_name_len();
            }
            KeyCode::Backspace if self.recording_session.is_none() => {
                self.remove_rec_char_before_cursor();
            }
            KeyCode::Delete if self.recording_session.is_none() => {
                self.remove_rec_char_at_cursor();
            }
            KeyCode::Char(ch) if self.recording_session.is_none() && !ch.is_control() => {
                self.insert_rec_char(ch);
            }
            _ => {}
        }
    }

    pub(crate) fn handle_settings_key(&mut self, key: KeyCode) {
        if self.device_settings.is_selecting_device() {
            match key {
                KeyCode::Up | KeyCode::Char('k') => self.device_settings.select_previous_device(),
                KeyCode::Down | KeyCode::Char('j') => self.device_settings.select_next_device(),
                KeyCode::Enter => self.device_settings.leave_field(),
                KeyCode::Backspace => self.device_settings.leave_field(),
                KeyCode::Char('r') => {
                    // An input that failed may work now.
                    self.input_preview_error = None;
                    self.device_settings.refresh();
                }
                _ => {}
            }
            return;
        }

        match key {
            KeyCode::Up | KeyCode::Char('k') => self.device_settings.focus_previous(),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.device_settings.focus_next(),
            KeyCode::Enter => self.device_settings.enter_field(),
            KeyCode::Char('r') => self.device_settings.refresh(),
            _ => {}
        }
    }
}

/// Where a seek of `delta` frames from `current` lands in a file `len`
/// frames long: held at the ends, or wrapped round while looping. `len`
/// itself means "ended".
fn seek_target(current: usize, delta: i64, len: usize, looping: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as i64;
    let target = current.min(len as usize) as i64 + delta;
    (if looping {
        target.rem_euclid(len)
    } else {
        target.clamp(0, len)
    }) as usize
}

#[derive(Clone)]
pub(crate) struct PlaybackSnapshot {
    pub(crate) pointer: usize,
    pub(crate) frame_len: usize,
    pub(crate) sample_rate: f64,
    pub(crate) samples: Arc<Vec<Vec<f32>>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn press(app: &mut App, key: KeyCode) {
        app.handle_play_browser_key(key, KeyModifiers::NONE);
    }

    fn type_str(app: &mut App, text: &str) {
        for ch in text.chars() {
            press(app, KeyCode::Char(ch));
        }
    }

    fn visible_names(app: &App) -> Vec<String> {
        app.visible_entries()
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn selected_name(app: &App) -> String {
        app.selected_entry().unwrap().name.clone()
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("asak-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn app_in(root: &std::path::Path) -> App {
        let mut app = App::new();
        app.change_directory(root.to_path_buf(), String::new(), None);
        app.active_tab = ActiveTab::Play;
        app.enter_active_tab();
        app
    }

    #[test]
    fn file_from_command_line_opens_in_play_and_esc_lists_its_folder() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let mut app = App::new();
        app.open_preview(load_audio_preview(&assets.join("melody.ogg")).unwrap());

        // Playing, or an error screen without an output device: either way the
        // file is open on the Play screen.
        assert_eq!(app.active_tab, ActiveTab::Play);
        assert_eq!(app.navigation_level, NavigationLevel::TabContent);
        assert!(app.is_in_play_preview());
        assert_eq!(app.play_dir, assets);

        app.leave_preview();
        assert!(app.is_in_play_browser());
        assert_eq!(app.play_focus, PlayFocus::List);
        assert_eq!(selected_name(&app), "melody.ogg");
    }

    #[test]
    fn decodes_a_file_without_an_extension() {
        let root = temp_root("no-extension");
        let path = root.join("melody");
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        std::fs::copy(assets.join("melody.wav"), &path).unwrap();

        let preview = load_audio_preview(&path).unwrap();
        assert_eq!(preview.channels, 2);
        assert!(preview.duration > 0.0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn seeking_stops_at_the_ends_or_wraps_while_looping() {
        assert_eq!(seek_target(100, 50, 1000, false), 150);
        assert_eq!(seek_target(100, -500, 1000, false), 0);
        assert_eq!(seek_target(900, 500, 1000, false), 1000);
        assert_eq!(seek_target(900, 500, 1000, true), 400);
        assert_eq!(seek_target(100, -500, 1000, true), 600);
        // From the end, back a second lands inside the file again.
        assert_eq!(seek_target(1000, -10, 1000, false), 990);
    }

    #[test]
    fn hides_dot_entries() {
        let root = temp_root("hidden");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("takes")).unwrap();
        std::fs::write(root.join("._take.wav"), b"").unwrap();
        std::fs::write(root.join("take.wav"), b"").unwrap();

        let app = app_in(&root);
        assert_eq!(visible_names(&app), ["..", "takes", "take.wav"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keys_type_only_in_search_box_and_filter_is_per_folder() {
        let root = temp_root("filter");
        std::fs::create_dir_all(root.join("meeting")).unwrap();
        std::fs::create_dir_all(root.join("music")).unwrap();
        std::fs::write(root.join("meet-notes.wav"), b"").unwrap();
        std::fs::write(root.join("other.wav"), b"").unwrap();
        std::fs::write(root.join("meeting").join("intro.wav"), b"").unwrap();

        // Entering Play puts the cursor in the search box: "m" filters right away.
        let mut app = app_in(&root);
        assert_eq!(app.play_focus, PlayFocus::Filter);
        type_str(&mut app, "M");
        assert_eq!(visible_names(&app), ["meeting", "music", "meet-notes.wav"]);
        type_str(&mut app, "eet");
        assert_eq!(visible_names(&app), ["meeting", "meet-notes.wav"]);

        // Down moves into the list; there letters navigate instead of typing.
        press(&mut app, KeyCode::Down);
        assert_eq!(app.play_focus, PlayFocus::List);
        assert_eq!(selected_name(&app), "meeting");
        type_str(&mut app, "j");
        assert_eq!(selected_name(&app), "meet-notes.wav");
        type_str(&mut app, "x");
        assert_eq!(app.play_filter, "Meet");
        type_str(&mut app, "k");
        assert_eq!(selected_name(&app), "meeting");

        // Up at the top of the list goes back to the search box.
        press(&mut app, KeyCode::Up);
        assert_eq!(app.play_focus, PlayFocus::Filter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.play_focus, PlayFocus::List);

        // Entering a folder starts unfiltered, with the search box focused.
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.play_dir, root.join("meeting"));
        assert!(app.play_filter.is_empty());
        assert_eq!(app.play_focus, PlayFocus::Filter);
        assert_eq!(visible_names(&app), ["..", "intro.wav"]);

        // Backspace in an empty search box goes up and restores the parent's
        // filter, with the cursor on the folder we came from.
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.play_dir, root);
        assert_eq!(app.play_filter, "Meet");
        assert_eq!(app.play_focus, PlayFocus::List);
        assert_eq!(selected_name(&app), "meeting");

        // "/" returns to the search box, where Backspace edits the filter.
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.play_filter, "Mee");
        assert_eq!(app.play_dir, root);

        app.clear_play_filter();
        assert_eq!(app.play_entries.len(), app.play_visible.len());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn page_keys_move_by_page() {
        let root = temp_root("paging");
        for index in 0..30 {
            std::fs::write(root.join(format!("take-{index:02}.wav")), b"").unwrap();
        }

        let mut app = app_in(&root);
        app.play_page_size = 10;

        // PageDown from the search box lands a page into the list.
        press(&mut app, KeyCode::PageDown);
        assert_eq!(app.play_focus, PlayFocus::List);
        assert_eq!(app.play_list_state.selected(), Some(9));
        press(&mut app, KeyCode::PageDown);
        assert_eq!(app.play_list_state.selected(), Some(19));
        press(&mut app, KeyCode::End);
        assert_eq!(selected_name(&app), "take-29.wav");
        press(&mut app, KeyCode::PageDown);
        assert_eq!(selected_name(&app), "take-29.wav");
        press(&mut app, KeyCode::PageUp);
        assert_eq!(app.play_list_state.selected(), Some(20));
        press(&mut app, KeyCode::Home);
        assert_eq!(app.play_list_state.selected(), Some(0));
        press(&mut app, KeyCode::PageUp);
        assert_eq!(app.play_focus, PlayFocus::Filter);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn down_reaches_the_input_row_and_left_right_switch_device() {
        let mut app = App::new();
        app.device_settings.input_devices = vec!["mic".into(), "interface".into(), "usb".into()];
        app.device_settings.selected_input = 0;
        let name_before = app.rec_file_name.clone();

        app.handle_rec_key(KeyCode::Down);
        assert_eq!(app.rec_focus, RecField::Input);
        app.handle_rec_key(KeyCode::Right);
        assert_eq!(app.device_settings.selected_input_name(), Some("interface"));
        app.handle_rec_key(KeyCode::Left);
        app.handle_rec_key(KeyCode::Left);
        assert_eq!(app.device_settings.selected_input_name(), Some("usb"));
        // Switching the device leaves the file name alone.
        assert_eq!(app.rec_file_name, name_before);

        // Typing goes back to the name.
        app.handle_rec_key(KeyCode::Char('x'));
        assert_eq!(app.rec_focus, RecField::Name);
        assert_ne!(app.rec_file_name, name_before);
    }

    #[test]
    fn left_right_change_rate_and_bit_depth() {
        let mut app = App::new();
        app.rec_caps = Some(InputCaps {
            rates: vec![44_100, 48_000],
            default_rate: 44_100,
            channels: 1,
        });
        app.rec_options = RecordOptions::default();
        app.rec_options.fit(app.rec_caps.as_ref().unwrap());

        app.rec_focus = RecField::SampleRate;
        app.handle_rec_key(KeyCode::Right);
        assert_eq!(app.rec_options.sample_rate, Some(48_000));
        app.handle_rec_key(KeyCode::Down);
        app.handle_rec_key(KeyCode::Right);
        assert_eq!(app.rec_options.wav_depth, WavDepth::Float32);
        // The last row stays put.
        app.handle_rec_key(KeyCode::Down);
        assert_eq!(app.rec_focus, RecField::BitDepth);
    }
}
