//! Castoff: copies downloaded Apple Podcasts episodes to an external drive. Built on Rune.
//!
//! `cargo run -p castoff` uses the real library and drives; `-- --demo` (or `CASTOFF_DEMO=1`)
//! runs on made-up data, as every headless run does:
//! `target/debug/castoff --snap out/x.png --scene transfer`, `--list-scenes`.

mod demo;
mod icons;
mod keys;
mod logic;
mod menus;
mod state;
mod theme;
mod view;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use std::sync::atomic::AtomicBool;

use castoff_core::{Backend, LiveBackend, Settings, TransferProgress};
use rune::{AppSpec, Waker};

use crate::demo::{DemoBackend, Timing};
use crate::state::{AppView, DebugMessage, Level, Pane, State, ToastAction};
use crate::theme::THEMES;

fn flag(name: &str) -> bool {
    rune::tooling::extra_args().iter().any(|a| a == name)
}

fn env_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
}

fn init() -> State {
    let headless = rune::tooling::headless_run().is_some();
    let backend: Arc<dyn Backend> = if headless {
        Arc::new(DemoBackend::new(Timing::RECORDED))
    } else if flag("--demo") || env_on("CASTOFF_DEMO") {
        Arc::new(DemoBackend::new(Timing::REALISTIC))
    } else {
        Arc::new(LiveBackend::new())
    };
    let mut s = State::new(backend, headless);
    s.paced = headless;
    s.debug_enabled = env_on("DEBUG") || flag("--debug");
    s
}

fn setup(s: &mut State, waker: Waker) {
    s.jobs.set_waker(waker);
}

// ---------------------------------------------------------------------------------------------
// Scenes: each starts from `init` (demo backend, jobs run inline) and builds its state by running
// the app's own logic to completion, so it renders the same on every run.

/// Starts up and applies every answer, as the first frames would.
pub fn settle(s: &mut State) {
    logic::boot(s);
    for _ in 0..16 {
        let msgs = s.jobs.drain();
        if msgs.is_empty() {
            break;
        }
        for m in msgs {
            logic::apply(s, m);
        }
    }
    // Scene snapshots are taken at once; the periodic drive check would change nothing, and the
    // logo's launch would be caught mid-sail.
    s.watch_drives = false;
    s.boat = (state::BoatMove::Rest, 0);
}

fn with_backend(s: &mut State, b: DemoBackend) {
    s.backend = Arc::new(b);
}

fn fixed_log(s: &mut State) {
    // 2026-01-23 09:41:00 UTC onwards, so the log reads the same on every run.
    let base = 1_769_161_260_000i64;
    let lines: &[(&str, Level)] = &[
        (
            "Loaded settings: theme Catppuccin, 1 favourite drive",
            Level::Info,
        ),
        ("Loaded 37 Mac episodes", Level::Info),
        ("Found 3 drives", Level::Info),
        ("Loaded 9 drive episodes", Level::Info),
        ("Drive appeared: SANDISK CLIP (demo-clip)", Level::Info),
        ("Slow scan of /Volumes/SANDISK CLIP (2.4 s)", Level::Warn),
        ("Syncing 3 episode(s) to WALKMAN", Level::Info),
        ("Sync complete: 3 copied, 0 failed", Level::Info),
        (
            "Could not tag \"Insomnia Requests Hour.mp3\": ID3 frame too large",
            Level::Error,
        ),
        ("Drive disappeared: ECHO MINI (demo-echo)", Level::Info),
        ("Copied to clipboard", Level::Info),
    ];
    s.debug_messages = lines
        .iter()
        .enumerate()
        .map(|(i, (m, l))| DebugMessage {
            timestamp: base + i as i64 * 7_300,
            message: m.to_string(),
            level: *l,
        })
        .collect();
}

fn select_some(s: &mut State, pane: Pane, rows: &[usize]) {
    for &i in rows {
        if let Some(e) = s.list_mut(pane).get_mut(i) {
            e.selected = true;
        }
    }
}

fn theme_scene(s: &mut State, name: &str) {
    with_backend(
        s,
        DemoBackend::instant().with_settings(Settings {
            theme: name.into(),
            favorite_drives: vec!["demo-walkman".into()],
        }),
    );
    settle(s);
    s.mac_index = 2;
    select_some(s, Pane::Mac, &[2, 5]);
}

/// A named starting state for headless renders (`--scene`).
type Scene = (&'static str, fn(&mut State));

const SCENES: &[Scene] = &[
    ("default", |s| {
        settle(s);
        s.mac_index = 3;
        select_some(s, Pane::Mac, &[1, 3, 4]);
    }),
    ("drive-focused", |s| {
        settle(s);
        s.focused = Pane::Drive;
        s.drive_index = 2;
        select_some(s, Pane::Drive, &[0, 2, 3]);
        s.mac_index = 4;
    }),
    ("loading", |s| {
        s.booted = true;
        s.watch_drives = false;
        s.loading_mac = true;
        s.loading_drive = true;
        s.scanning = true;
        s.boat = (state::BoatMove::Rest, 0);
    }),
    ("no-drive", |s| {
        let b = DemoBackend::instant();
        for id in ["demo-walkman", "demo-echo", "demo-clip"] {
            b.unplug(id);
        }
        with_backend(s, b);
        settle(s);
        s.mac_index = 1;
    }),
    ("empty-library", |s| {
        settle(s);
        s.mac.clear();
        s.drive_eps.clear();
    }),
    ("error", |s| {
        settle(s);
        s.error =
            "Could not open the Podcasts library: database is locked (MTLibrary.sqlite)".into();
    }),
    ("drive-selector", |s| {
        with_backend(
            s,
            DemoBackend::instant().with_settings(Settings {
                theme: "Catppuccin".into(),
                favorite_drives: vec!["demo-echo".into()],
            }),
        );
        settle(s);
        s.view = AppView::DriveSelection;
        s.drive_menu_index = 1;
    }),
    ("drive-scanning", |s| {
        settle(s);
        s.view = AppView::DriveSelection;
        s.scanning = true;
    }),
    ("no-drive-selected", |s| {
        settle(s);
        s.current_drive = None;
        s.drive_eps.clear();
        for e in s.mac.iter_mut() {
            e.on_drive = false;
        }
    }),
    ("transfer", |s| {
        settle(s);
        select_some(s, Pane::Mac, &[0, 1, 2, 3, 4]);
        s.sync_cancel = Some(Arc::new(AtomicBool::new(false)));
        s.sync_drive = s.current_drive.clone();
        s.progress = TransferProgress {
            current_file: "Ep. 212 — The Radio Telescope in the Desert.mp3".into(),
            files_done: 2,
            total_files: 5,
            bytes_transferred: 131_400_000,
            total_bytes: 318_700_000,
            speed: 41_900_000.0,
        };
    }),
    ("search", |s| {
        settle(s);
        s.search = rune::TextEdit::new("signal");
        s.mac_index = 2;
        select_some(s, Pane::Mac, &[0, 2]);
    }),
    ("hide-synced", |s| {
        settle(s);
        s.hide_synced = true;
        select_some(s, Pane::Mac, &[0, 2]);
    }),
    ("not-enough-space", |s| {
        with_backend(s, DemoBackend::instant());
        settle(s);
        if let Some(d) = s.current_drive.as_mut() {
            d.free_space = Some(80 * 1024 * 1024);
        }
        select_some(s, Pane::Mac, &[0, 2, 5]);
    }),
    ("toast", |s| {
        settle(s);
        s.notify(
            "Copied 3 episodes to WALKMAN",
            Level::Success,
            Some(ToastAction::Eject("demo-walkman".into())),
        );
    }),
    ("quit-confirm", |s| {
        settle(s);
        select_some(s, Pane::Mac, &[0, 1, 2]);
        s.sync_cancel = Some(Arc::new(AtomicBool::new(false)));
        s.sync_drive = s.current_drive.clone();
        s.progress = TransferProgress {
            current_file: "Ep. 212 — The Radio Telescope in the Desert.mp3".into(),
            files_done: 1,
            total_files: 3,
            bytes_transferred: 61_400_000,
            total_bytes: 190_700_000,
            speed: 38_200_000.0,
        };
        s.view = AppView::QuitConfirm;
    }),
    ("library-error", |s| {
        settle(s);
        s.mac.clear();
        for e in s.drive_eps.iter_mut() {
            e.selected = false;
        }
        s.mac_error = Some(
            "Could not read the Podcasts library at ~/Library/Group Containers/243LU875E5.groups.com.apple.podcasts/Documents/MTLibrary.sqlite: unable to open database file. \
             If macOS blocked access, give this app Full Disk Access in System Settings > Privacy & Security."
                .into(),
        );
    }),
    ("deleting", |s| {
        settle(s);
        select_some(s, Pane::Drive, &[1, 4]);
        s.doomed = s.selected(Pane::Drive);
        s.deleting = true;
    }),
    ("narrow", |s| {
        settle(s);
        s.mac_index = 1;
        select_some(s, Pane::Mac, &[1, 4]);
    }),
    ("confirm-delete", |s| {
        settle(s);
        s.focused = Pane::Drive;
        s.drive_index = 1;
        select_some(s, Pane::Drive, &[1, 4]);
        logic::ask_delete(s);
    }),
    ("theme-picker", |s| {
        settle(s);
        s.view = AppView::ThemeSelection;
        s.theme_menu_index = THEMES
            .iter()
            .position(|(n, _)| *n == "Tokyo Night")
            .unwrap_or(0);
        s.theme = "Tokyo Night".into();
        s.reveal_pending = true;
    }),
    ("debug-log", |s| {
        settle(s);
        s.debug_enabled = true;
        s.last_key = Some("F1".into());
        fixed_log(s);
        s.view = AppView::Debug;
        s.debug_menu_index = 8;
    }),
    ("debug-mode", |s| {
        settle(s);
        s.debug_enabled = true;
        s.last_key = Some("Cmd+,".into());
    }),
    ("theme-gruvbox", |s| theme_scene(s, "Gruvbox")),
    ("theme-nord", |s| theme_scene(s, "Nord")),
    ("theme-solarized", |s| theme_scene(s, "Solarized Dark")),
    ("theme-rose-pine", |s| theme_scene(s, "Rosé Pine")),
    ("theme-system", |s| theme_scene(s, "System")),
    ("theme-zenburn", |s| theme_scene(s, "Zenburn")),
    ("theme-latte", |s| theme_scene(s, "Catppuccin Latte")),
    ("theme-solarized-light", |s| {
        theme_scene(s, "Solarized Light")
    }),
];

pub fn spec() -> AppSpec<State> {
    AppSpec {
        scenes: SCENES,
        setup: Some(setup),
        poll: Some(logic::poll),
        on_key: Some(keys::on_key),
        min_size: Some((760.0, 480.0)),
        ..AppSpec::new("Castoff", (1180.0, 760.0), init, view::view)
    }
}

fn main() {
    // Before the window: `castoff --version`, as the release tooling and package tests expect.
    if std::env::args()
        .skip(1)
        .any(|a| a == "--version" || a == "-V")
    {
        println!("castoff v{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let app = rune::App::new(spec()).chrome(rune::Chrome {
        traffic_lights: Some((18.0, 19.0)),
        ..rune::Chrome::DEFAULT
    });
    // The standard Edit menu (its Select All is ⌘A, which reaches the lists) and Window menu.
    menus::install(app.standard_menus().on_quit_request(keys::quit_request)).run();
}
