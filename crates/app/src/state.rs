//! App state and the background jobs that feed it.

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use castoff_core::{Backend, Drive, Episode, Settings, SyncOutcome, TransferProgress};
use rune::{TextEdit, Waker};

use crate::theme::DEFAULT_THEME;

/// Saves settings in the background. Each save writes the newest settings, one at a time, so two
/// in quick succession can't leave the older ones in the file.
#[derive(Clone, Default)]
pub struct SettingsSaver {
    newest: Arc<Mutex<Settings>>,
    writing: Arc<Mutex<()>>,
}

impl SettingsSaver {
    /// Sets what the next `save` writes.
    pub fn set(&self, settings: Settings) {
        *self.newest.lock().unwrap_or_else(|e| e.into_inner()) = settings;
    }

    pub fn save(&self, backend: &dyn Backend) -> Result<(), String> {
        let _one_at_a_time = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let newest = self
            .newest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        backend.save_settings(&newest)
    }
}

/// What is open over the main window. A sync is not a view: it runs in the action bar while
/// the lists stay usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppView {
    Normal,
    /// The drive menu, under the toolbar's drive button.
    DriveSelection,
    /// The delete confirmation dialog.
    Confirm,
    /// The theme menu, under the toolbar's theme button.
    ThemeSelection,
    /// The activity log dialog.
    Debug,
    /// "Stop syncing and quit?", when quitting during a sync.
    QuitConfirm,
}

/// What the sailboat in the toolbar's logo is doing. Each move plays once; the counter beside it
/// in `State::boat` gives every play its own key, so the same move can play again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoatMove {
    /// At anchor: no move (still snapshots).
    Rest,
    /// Sails into the badge at launch.
    Launch,
    /// Sails off one side and back in from the other: a sync finished, or a drive cast off.
    Voyage,
    /// A little rock, for a click on the logo.
    Wiggle,
}

/// What set the banner's error. A background job's error goes away when the same job next
/// succeeds; one the user caused (a sync or delete) stays until dismissed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFrom {
    Library,
    Drive,
    Scan,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Mac,
    Drive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Something finished as asked (toasts only; logged as info).
    Success,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DebugMessage {
    /// Unix milliseconds.
    pub timestamp: i64,
    pub message: String,
    pub level: Level,
}

/// A short message over the action bar that goes away by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    /// Distinct per toast, so a new one animates in even with the same text.
    pub id: u64,
    pub message: String,
    pub level: Level,
    /// Clock time it goes away; set by the first `poll` after it appears.
    pub until: Option<f64>,
    pub action: Option<ToastAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastAction {
    /// Offered after a sync: eject the drive that was synced to (by id).
    Eject(String),
}

/// What a background job hands back to the UI thread.
#[derive(Debug)]
pub enum Msg {
    Settings(Settings),
    MacLoaded {
        generation: u64,
        /// The library version read just before loading.
        version: Option<u64>,
        result: Result<Vec<Episode>, String>,
    },
    DrivesScanned {
        reason: ScanReason,
        /// `State::scan_epoch` when the scan started: an older one may list a drive that has
        /// been ejected since, and is dropped.
        epoch: u64,
        result: Result<Vec<Drive>, String>,
    },
    DriveLoaded {
        drive_id: String,
        generation: u64,
        result: Result<Vec<Episode>, String>,
    },
    SyncProgress(TransferProgress),
    SyncDone(Result<SyncOutcome, String>),
    Deleted {
        count: usize,
        bytes: u64,
        result: Result<(), String>,
    },
    Ejected {
        drive_id: String,
        name: String,
        result: Result<(), String>,
    },
    /// The library's on-disk version, from the periodic check.
    LibraryVersion(Option<u64>),
    Saved {
        what: &'static str,
        result: Result<(), String>,
    },
}

/// Why drives were scanned, which decides what the answer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanReason {
    /// Startup: replace the list (favourites first) and choose a drive.
    Boot,
    /// The drive menu: replace the list.
    Full,
    /// The periodic check for drives appearing and disappearing.
    Watch,
}

/// Sends messages to the UI thread and wakes it.
#[derive(Clone)]
pub struct Emit {
    tx: Sender<Msg>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl Emit {
    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        let waker = self.waker.lock().ok().and_then(|w| w.clone());
        if let Some(w) = waker {
            w();
        }
    }
}

/// Runs backend calls off the UI thread. `inline` runs them at once on the caller instead,
/// still answering through the channel, so headless runs and most tests stay deterministic:
/// the answer lands in the next `poll`, whatever the machine's speed.
pub struct Jobs {
    inline: bool,
    emit: Emit,
    rx: Receiver<Msg>,
}

impl Jobs {
    pub fn new(inline: bool) -> Self {
        let (tx, rx) = channel();
        Jobs {
            inline,
            emit: Emit {
                tx,
                waker: Arc::new(Mutex::new(None)),
            },
            rx,
        }
    }

    pub fn inline(&self) -> bool {
        self.inline
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut w) = self.emit.waker.lock() {
            *w = Some(waker);
        }
    }

    pub fn spawn(
        &self,
        backend: &Arc<dyn Backend>,
        f: impl FnOnce(&dyn Backend, &Emit) + Send + 'static,
    ) {
        let backend = backend.clone();
        let emit = self.emit.clone();
        if self.inline {
            f(&*backend, &emit);
        } else {
            std::thread::spawn(move || f(&*backend, &emit));
        }
    }

    pub fn drain(&self) -> Vec<Msg> {
        self.rx.try_iter().collect()
    }
}

pub struct State {
    pub backend: Arc<dyn Backend>,
    pub jobs: Jobs,

    pub view: AppView,
    pub focused: Pane,
    pub mac_index: usize,
    pub drive_index: usize,
    pub drive_menu_index: usize,
    pub theme_menu_index: usize,
    pub debug_menu_index: usize,
    pub mac: Vec<Episode>,
    pub drive_eps: Vec<Episode>,
    pub drives: Vec<Drive>,
    pub current_drive: Option<Drive>,
    pub loading_mac: bool,
    pub loading_drive: bool,
    pub scanning: bool,
    pub progress: TransferProgress,
    pub error: String,
    pub error_from: ErrorFrom,
    pub debug_messages: Vec<DebugMessage>,
    pub last_key: Option<String>,
    /// The theme on screen, which the picker previews.
    pub theme: String,
    /// The theme in the settings file; Escape in the picker returns to it.
    pub saved_theme: String,
    /// Favourite drives' names (or ids, from older versions), highest priority first.
    pub favorites: Vec<String>,
    pub saver: SettingsSaver,
    /// `DEBUG=true` or `--debug`: header shows the last key and window size.
    pub debug_enabled: bool,

    /// The toolbar's search field; filters both lists by title and show.
    pub search: TextEdit,
    /// The query the cursors were last fitted to, to notice the search changing.
    pub last_filter: (String, bool),
    /// The cursor row is drawn only after keyboard navigation; a click hides it, as AppKit does.
    pub keyboard_nav: bool,
    /// A delete is running.
    pub deleting: bool,
    /// The episodes the delete dialog asks about, then deletes: fixed when it opens, so a
    /// right-click can name one row and the picks can change while it runs.
    pub doomed: Vec<Episode>,
    /// The drive `doomed` is on, which the dialog names.
    pub doomed_drive: Option<Drive>,
    /// Why the current drive's list couldn't be read (the pane says so in place of the list).
    pub drive_error: Option<String>,
    /// The user chose the current drive themselves: a favourite plugged in later doesn't take
    /// over from it.
    pub drive_picked: bool,
    /// When the delete or quit dialog opened (`Tx::clock`): its confirm chord is ignored for a
    /// moment, so a held or double-tapped ⌘⌫ can't open and answer it at once.
    pub confirm_at: f64,
    /// Drive loads answer with this; an older answer is dropped.
    pub drive_generation: u64,
    /// Eject as soon as the drive load in flight finishes.
    pub eject_pending: bool,
    /// The drive the running sync copies to.
    pub sync_drive: Option<Drive>,
    /// Quit once the cancelled sync has cleaned up.
    pub quit_when_idle: bool,
    /// The last library load failed; the next check retries it.
    pub mac_load_failed: bool,
    /// The library load in flight is a background reload: no spinner.
    pub quiet_reload: bool,
    /// Drive episodes in the pending delete that aren't in the library, so are gone for good.
    pub delete_orphans: usize,
    /// Why the library can't be read (the pane says so in place of the list).
    pub mac_error: Option<String>,
    /// Bumped by an eject: drive scans started before it are out of date.
    pub scan_epoch: u64,
    /// The pointer is over the toast, which holds it up.
    pub toast_hover: bool,
    /// After a sync with failures: the drive, and the ids to deselect once its list shows them
    /// copied.
    pub pending_deselect: Option<(String, Vec<String>)>,
    /// The last sync's drive and how many files it failed to copy, so a drive found unplugged
    /// just after can say that's why.
    pub last_sync_failed: Option<(String, usize)>,
    /// The logo's sailboat: its latest move and how many moves have played. While a sync runs
    /// it bobs along instead.
    pub boat: (BoatMove, u64),
    /// Library list: hide episodes that are already on the drive.
    pub hide_synced: bool,
    /// Where a shift-click range starts, per pane (an index into the full list).
    pub mac_anchor: Option<usize>,
    pub drive_anchor: Option<usize>,
    pub toast: Option<Toast>,
    pub toast_seq: u64,
    /// Ids of the episodes the running sync copies, so only they are deselected when it ends.
    pub syncing_ids: Vec<String>,
    /// An eject is running.
    pub ejecting: bool,
    /// The drive the running eject is for (a toast can eject a drive that isn't current).
    pub eject_name: String,
    /// Drives missing from recent scans, and in how many in a row. A drive is gone only after
    /// `MISSES_TO_GO` misses: a slow card can miss one probe and still be there.
    pub drive_misses: Vec<(String, u32)>,
    /// The library version the list was loaded at; a newer one reloads it.
    pub library_version: Option<u64>,
    pub library_check_in_flight: bool,

    /// Startup work has been started (scenes set this to keep their hand-made state).
    pub booted: bool,
    /// Poll `scan_drives` every couple of seconds for drives appearing and disappearing.
    pub watch_drives: bool,
    pub next_drive_watch: f64,
    pub watch_in_flight: bool,
    pub mac_generation: u64,
    pub sync_cancel: Option<Arc<AtomicBool>>,
    pub last_refresh: f64,
    /// Rows one page of the focused list holds (Page Up / Page Down), from its laid-out height.
    pub page_rows: usize,
    pub window_size: (f32, f32),
    /// Set by ⌘Q (the window also closes); tests read it.
    pub quit_requested: bool,
    /// Scroll the current row of the open list into view on the next poll.
    pub reveal_pending: bool,
    /// Headless recordings: inline jobs answer at once, so hand out one sync progress step a
    /// frame from `backlog`, and the transfer plays out on the virtual clock as it would live.
    pub paced: bool,
    pub backlog: VecDeque<Msg>,
}

impl State {
    pub fn new(backend: Arc<dyn Backend>, inline: bool) -> Self {
        State {
            backend,
            jobs: Jobs::new(inline),
            view: AppView::Normal,
            focused: Pane::Mac,
            mac_index: 0,
            drive_index: 0,
            drive_menu_index: 0,
            theme_menu_index: 0,
            debug_menu_index: 0,
            mac: Vec::new(),
            drive_eps: Vec::new(),
            drives: Vec::new(),
            current_drive: None,
            loading_mac: true,
            loading_drive: true,
            scanning: false,
            progress: TransferProgress::default(),
            error: String::new(),
            error_from: ErrorFrom::User,
            debug_messages: Vec::new(),
            last_key: None,
            theme: DEFAULT_THEME.into(),
            saved_theme: DEFAULT_THEME.into(),
            favorites: Vec::new(),
            saver: SettingsSaver::default(),
            debug_enabled: false,
            search: TextEdit::default(),
            last_filter: (String::new(), false),
            keyboard_nav: false,
            deleting: false,
            doomed: Vec::new(),
            doomed_drive: None,
            drive_error: None,
            drive_picked: false,
            confirm_at: f64::NEG_INFINITY,
            drive_generation: 0,
            eject_pending: false,
            sync_drive: None,
            quit_when_idle: false,
            mac_load_failed: false,
            quiet_reload: false,
            delete_orphans: 0,
            mac_error: None,
            scan_epoch: 0,
            toast_hover: false,
            pending_deselect: None,
            last_sync_failed: None,
            boat: (BoatMove::Launch, 0),
            hide_synced: false,
            mac_anchor: None,
            drive_anchor: None,
            toast: None,
            toast_seq: 0,
            syncing_ids: Vec::new(),
            ejecting: false,
            eject_name: String::new(),
            drive_misses: Vec::new(),
            library_version: None,
            library_check_in_flight: false,
            booted: false,
            watch_drives: true,
            next_drive_watch: 0.0,
            watch_in_flight: false,
            paced: false,
            backlog: VecDeque::new(),
            mac_generation: 0,
            sync_cancel: None,
            last_refresh: f64::NEG_INFINITY,
            page_rows: 8,
            window_size: (0.0, 0.0),
            quit_requested: false,
            reveal_pending: false,
        }
    }

    pub fn log(&mut self, message: impl Into<String>, level: Level) {
        let timestamp = chrono::Utc::now().timestamp_millis();
        self.debug_messages.push(DebugMessage {
            timestamp,
            message: message.into(),
            level,
        });
        if self.debug_messages.len() > 500 {
            let extra = self.debug_messages.len() - 500;
            self.debug_messages.drain(..extra);
        }
    }

    pub fn notify(
        &mut self,
        message: impl Into<String>,
        level: Level,
        action: Option<ToastAction>,
    ) {
        self.toast_seq += 1;
        self.toast = Some(Toast {
            id: self.toast_seq,
            message: message.into(),
            level,
            until: None,
            action,
        });
    }

    /// Plays a sailboat move in the logo.
    pub fn sail(&mut self, m: BoatMove) {
        self.boat = (m, self.boat.1 + 1);
    }

    pub fn syncing(&self) -> bool {
        self.sync_cancel.is_some()
    }

    /// The sync was cancelled and is cleaning up.
    pub fn stopping(&self) -> bool {
        self.sync_cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Anything that changes the drive is running: a sync, a delete or an eject (or one waiting
    /// for the drive's list).
    pub fn busy(&self) -> bool {
        self.syncing() || self.ejecting || self.eject_pending || self.deleting
    }

    /// Shows `e` in the banner. A background job's error doesn't cover one from something the
    /// user did (it's in the log either way).
    pub fn fail(&mut self, from: ErrorFrom, e: impl Into<String>) {
        if from != ErrorFrom::User && self.error_from == ErrorFrom::User && !self.error.is_empty() {
            return;
        }
        self.error = e.into();
        self.error_from = from;
    }

    /// `from` worked this time: its error, if the banner shows one, no longer holds.
    pub fn recovered(&mut self, from: ErrorFrom) {
        if self.error_from == from {
            self.error.clear();
        }
    }

    /// Sync and delete need the drive's list to be current (it decides what's "on drive").
    pub fn can_change_drive(&self) -> bool {
        self.why_not_now().is_none()
    }

    /// Why a sync or delete can't start now, as the user should hear it (`None`: it can).
    pub fn why_not_now(&self) -> Option<String> {
        let name = |d: &Drive| d.name.clone();
        let drive = self.current_drive.as_ref();
        Some(match drive {
            None => "Choose a drive to sync to first".to_string(),
            Some(_) if self.syncing() => "Wait for the sync to finish".to_string(),
            Some(_) if self.deleting => "Wait for the delete to finish".to_string(),
            Some(_) if self.ejecting || self.eject_pending => {
                "The drive is being ejected".to_string()
            }
            Some(d) if self.loading_drive => format!("Still reading {}…", name(d)),
            Some(d) if self.drive_error.is_some() => format!("Can’t read {}", name(d)),
            Some(_) => return None,
        })
    }

    /// The library is loading because the user asked (shown as a spinner).
    pub fn refreshing(&self) -> bool {
        (self.loading_mac && !self.quiet_reload) || self.loading_drive || self.scanning
    }

    pub fn query(&self) -> String {
        self.search.text.trim().to_lowercase()
    }

    /// Whether `ep` passes the search and the pane's filter.
    pub fn shows(&self, pane: Pane, ep: &Episode, query: &str) -> bool {
        if pane == Pane::Mac && self.hide_synced && ep.on_drive {
            return false;
        }
        query.is_empty() || {
            let hay = format!("{} {}", ep.title, ep.show_name).to_lowercase();
            query.split_whitespace().all(|w| hay.contains(w))
        }
    }

    /// Indices into `list(pane)` of the rows on screen, in order.
    pub fn visible(&self, pane: Pane) -> Vec<usize> {
        let query = self.query();
        self.list(pane)
            .iter()
            .enumerate()
            .filter(|(_, e)| self.shows(pane, e, &query))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn anchor_mut(&mut self, pane: Pane) -> &mut Option<usize> {
        match pane {
            Pane::Mac => &mut self.mac_anchor,
            Pane::Drive => &mut self.drive_anchor,
        }
    }

    /// Selected library episodes that are not on the drive yet: what a sync would copy.
    pub fn to_copy(&self) -> impl Iterator<Item = &Episode> {
        self.mac.iter().filter(|e| e.selected && !e.on_drive)
    }

    pub fn bytes_to_copy(&self) -> u64 {
        self.to_copy().map(|e| e.file_size).sum()
    }

    /// The selection needs more room than the drive has (`None` when it fits or is unknown).
    pub fn shortfall(&self) -> Option<u64> {
        let free = self.current_drive.as_ref()?.free_space?;
        let need = self.bytes_to_copy();
        (need > free).then(|| need - free)
    }

    /// Where `drive` comes among the favourites, 0 first; `None` when it isn't one.
    pub fn favorite_rank(&self, drive: &Drive) -> Option<usize> {
        self.favorites
            .iter()
            .position(|f| *f == drive.name || *f == drive.id)
    }

    pub fn is_favorite(&self, drive: &Drive) -> bool {
        self.favorite_rank(drive).is_some()
    }

    pub fn list(&self, pane: Pane) -> &[Episode] {
        match pane {
            Pane::Mac => &self.mac,
            Pane::Drive => &self.drive_eps,
        }
    }

    pub fn list_mut(&mut self, pane: Pane) -> &mut Vec<Episode> {
        match pane {
            Pane::Mac => &mut self.mac,
            Pane::Drive => &mut self.drive_eps,
        }
    }

    pub fn index(&self, pane: Pane) -> usize {
        match pane {
            Pane::Mac => self.mac_index,
            Pane::Drive => self.drive_index,
        }
    }

    pub fn set_index(&mut self, pane: Pane, i: usize) {
        match pane {
            Pane::Mac => self.mac_index = i,
            Pane::Drive => self.drive_index = i,
        }
    }

    pub fn selected(&self, pane: Pane) -> Vec<Episode> {
        self.list(pane)
            .iter()
            .filter(|e| e.selected)
            .cloned()
            .collect()
    }

    pub fn settings(&self) -> Settings {
        Settings {
            theme: self.saved_theme.clone(),
            favorite_drives: self.favorites.clone(),
        }
    }
}
