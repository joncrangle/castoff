//! The app driven as a person would, through `rune::Runtime`: keys, clicks and frames, against
//! the demo backend. Most tests run jobs inline (deterministic); the sync tests run them on
//! threads, as the window does, and wait on the real clock for the answers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use castoff_core::{Backend, Settings};
use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, Runtime, TextEdit};

use crate::demo::{DemoBackend, Timing};
use crate::keys;
use crate::logic;
use crate::state::{AppView, Level, Pane, State, ToastAction};
use crate::view::view;

const DT: f64 = 1.0 / 60.0;

fn runtime(backend: Arc<DemoBackend>, inline: bool) -> Runtime<State> {
    let s = State::new(backend as Arc<dyn Backend>, inline);
    let mut rt = Runtime::new(s, view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.poll = Some(logic::poll);
    rt.on_key = Some(keys::on_key);
    rt.frame(0.0);
    for _ in 0..3 {
        rt.frame(DT);
    }
    rt
}

fn demo() -> Arc<DemoBackend> {
    Arc::new(DemoBackend::instant())
}

fn started() -> (Runtime<State>, Arc<DemoBackend>) {
    let b = demo();
    (runtime(b.clone(), true), b)
}

fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(DT);
    rt.frame(DT);
}

fn ch(rt: &mut Runtime<State>, c: &str) {
    press(rt, Key::Text(c.into()), Mods::default());
}

fn ctrl(rt: &mut Runtime<State>, c: &str) {
    press(
        rt,
        Key::Text(c.into()),
        Mods {
            ctrl: true,
            ..Mods::default()
        },
    );
}

fn cmd(rt: &mut Runtime<State>, c: char) {
    press(rt, Key::Command(c), Mods::CMD);
}

fn key(rt: &mut Runtime<State>, k: Key) {
    press(rt, k, Mods::default());
}

fn click(rt: &mut Runtime<State>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no element keyed {k}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(DT);
    rt.frame(DT);
}

/// Frames until `done`, on the real clock (threaded jobs answer in their own time).
fn until(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        rt.frame(DT);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn startup_loads_the_library_finds_drives_and_picks_the_favourite() {
    let b = Arc::new(DemoBackend::instant().with_settings(Settings {
        theme: "Nord".into(),
        favorite_drives: vec!["demo-echo".into()],
    }));
    let rt = runtime(b, true);
    let s = &rt.state;
    assert!(!s.loading_mac && !s.loading_drive && !s.scanning);
    assert_eq!(s.mac.len(), 37);
    assert_eq!(s.theme, "Nord");
    assert_eq!(s.drives[0].id, "demo-echo", "favourites sort first");
    assert_eq!(s.current_drive.as_ref().unwrap().id, "demo-echo");
    assert_eq!(s.drive_eps.len(), 3);
    assert!(rt.find("mac-row-0").is_some() && rt.find("drive-row-2").is_some());
}

#[test]
fn without_a_favourite_the_first_drive_is_chosen() {
    let (rt, _) = started();
    assert_eq!(rt.state.current_drive.as_ref().unwrap().name, "WALKMAN");
    assert_eq!(rt.state.drive_eps.len(), 9);
}

#[test]
fn keys_move_the_cursor_and_switch_panes() {
    let (mut rt, _) = started();
    ch(&mut rt, "j");
    ch(&mut rt, "j");
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.mac_index, 3);
    ch(&mut rt, "k");
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.mac_index, 1);
    for _ in 0..5 {
        ch(&mut rt, "k");
    }
    assert_eq!(rt.state.mac_index, 0, "stops at the top");

    ch(&mut rt, "l");
    assert_eq!(rt.state.focused, Pane::Drive);
    ch(&mut rt, "j");
    assert_eq!(
        (rt.state.drive_index, rt.state.mac_index),
        (1, 0),
        "moves the focused pane only"
    );
    ch(&mut rt, "h");
    assert_eq!(rt.state.focused, Pane::Mac);
    key(&mut rt, Key::Right);
    assert_eq!(rt.state.focused, Pane::Drive);
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.focused, Pane::Mac);
    key(&mut rt, Key::Tab);
    assert_eq!(rt.state.focused, Pane::Drive);
    key(&mut rt, Key::Tab);
    assert_eq!(rt.state.focused, Pane::Mac);
}

#[test]
fn ctrl_d_and_ctrl_u_page_and_the_cursor_stays_in_view() {
    let (mut rt, _) = started();
    let page = rt.state.page_rows;
    assert!(page >= 3, "page from the list's height, got {page}");
    ctrl(&mut rt, "d");
    assert_eq!(rt.state.mac_index, page);
    ctrl(&mut rt, "d");
    ctrl(&mut rt, "d");
    ctrl(&mut rt, "d");
    ctrl(&mut rt, "d");
    ctrl(&mut rt, "d");
    assert_eq!(rt.state.mac_index, 36, "stops at the end");
    for _ in 0..60 {
        rt.frame(DT);
    }
    let row = rt.presented("mac-row-36").unwrap().0;
    let list = rt.presented("mac-scroll").unwrap().0;
    assert!(
        row[1] >= list[1] - 0.5 && row[1] + row[3] <= list[1] + list[3] + 0.5,
        "row {row:?} inside {list:?}"
    );
    ctrl(&mut rt, "u");
    assert_eq!(rt.state.mac_index, 36 - page);
    // The page keys do too.
    key(&mut rt, Key::PageUp);
    assert_eq!(rt.state.mac_index, 36 - 2 * page);
}

#[test]
fn space_a_and_escape_select() {
    let (mut rt, _) = started();
    ch(&mut rt, " ");
    assert!(rt.state.mac[0].selected);
    ch(&mut rt, " ");
    assert!(!rt.state.mac[0].selected);
    ch(&mut rt, "a");
    assert!(rt.state.mac.iter().all(|e| e.selected));
    ch(&mut rt, "a");
    assert!(
        rt.state.mac.iter().all(|e| !e.selected),
        "a toggles all off when all are on"
    );
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    assert_eq!(rt.state.selected(Pane::Mac).len(), 2);
    key(&mut rt, Key::Escape);
    assert!(rt.state.selected(Pane::Mac).is_empty());
    // On the drive side the same keys select drive files.
    key(&mut rt, Key::Tab);
    ch(&mut rt, "a");
    assert!(rt.state.drive_eps.iter().all(|e| e.selected));
    assert!(rt.state.mac.iter().all(|e| !e.selected));
}

#[test]
fn a_click_selects_a_row_and_focuses_its_pane() {
    let (mut rt, _) = started();
    click(&mut rt, "mac-row-2");
    assert_eq!(rt.state.mac_index, 2);
    assert!(rt.state.mac[2].selected, "one click selects");
    click(&mut rt, "mac-row-2");
    assert!(!rt.state.mac[2].selected, "a second click deselects");
    click(&mut rt, "drive-row-1");
    assert_eq!((rt.state.focused, rt.state.drive_index), (Pane::Drive, 1));
    assert!(rt.state.drive_eps[1].selected);
    // The pane itself, away from rows, focuses.
    click(&mut rt, "pane-mac/head");
    assert_eq!(rt.state.focused, Pane::Mac);
    // So does the checkbox, which selects like the row.
    click(&mut rt, "drive-row-4/check");
    assert_eq!(rt.state.focused, Pane::Drive);
    assert!(rt.state.drive_eps[4].selected);
}

#[test]
fn shift_click_and_shift_arrows_select_a_range() {
    let (mut rt, _) = started();
    click(&mut rt, "mac-row-1");
    let (x, y) = rt.find("mac-row-4").unwrap();
    rt.physical_input(PhysicalInput::Modifiers(Mods::SHIFT));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
    rt.frame(DT);
    let picked: Vec<usize> = (0..6).filter(|&i| rt.state.mac[i].selected).collect();
    assert_eq!(picked, [1, 2, 3, 4]);
    assert_eq!(rt.state.mac_index, 4);

    keys_shift(&mut rt, Key::Down);
    keys_shift(&mut rt, Key::Down);
    assert!(rt.state.mac[5].selected && rt.state.mac[6].selected);
    assert_eq!(rt.state.mac_index, 6);
}

fn keys_shift(rt: &mut Runtime<State>, k: Key) {
    press(rt, k, Mods::SHIFT);
}

#[test]
fn the_select_all_checkbox_toggles_what_is_shown() {
    let (mut rt, _) = started();
    click(&mut rt, "pane-mac/head/select-all");
    assert!(rt.state.mac.iter().all(|e| e.selected));
    click(&mut rt, "pane-mac/head/select-all");
    assert!(rt.state.mac.iter().all(|e| !e.selected));
}

#[test]
fn search_filters_both_lists_and_escape_clears_it() {
    let (mut rt, _) = started();
    rt.state.search = TextEdit::new("signal");
    rt.frame(DT);
    rt.frame(DT);
    let shown = rt.state.visible(Pane::Mac);
    assert_eq!(shown.len(), 6, "The Long Signal's six episodes");
    assert!(
        shown
            .iter()
            .all(|&i| rt.state.mac[i].show_name == "The Long Signal")
    );
    assert_eq!(rt.state.visible(Pane::Drive).len(), 2);
    assert!(rt.find("mac-row-1").is_none(), "other rows are hidden");
    assert_eq!(
        rt.state.mac_index, shown[0],
        "the cursor moves onto a shown row"
    );

    // Select all takes only what is shown; the cursor walks only shown rows.
    ch(&mut rt, "a");
    assert_eq!(rt.state.selected(Pane::Mac).len(), 6);
    ch(&mut rt, "j");
    assert_eq!(rt.state.mac_index, shown[1]);

    // Words match anywhere in the title or show, in any order.
    rt.state.search = TextEdit::new("wow signal");
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(rt.state.visible(Pane::Mac).len(), 1);

    key(&mut rt, Key::Escape);
    assert!(
        rt.state.search.text.is_empty(),
        "escape clears the search first"
    );
    assert_eq!(rt.state.visible(Pane::Mac).len(), 37);
    assert_eq!(
        rt.state.selected(Pane::Mac).len(),
        6,
        "and keeps the selection"
    );
    key(&mut rt, Key::Escape);
    assert!(
        rt.state.selected(Pane::Mac).is_empty(),
        "then clears the selection"
    );
}

#[test]
fn hide_synced_and_select_new_work_from_what_is_on_the_drive() {
    let (mut rt, _) = started();
    let on_drive = rt.state.mac.iter().filter(|e| e.on_drive).count();
    assert_eq!(on_drive, 9);
    click(&mut rt, "select-new");
    assert!(rt.state.mac.iter().all(|e| e.selected != e.on_drive));
    key(&mut rt, Key::Escape);
    click(&mut rt, "hide-synced");
    assert!(rt.state.hide_synced);
    assert_eq!(rt.state.visible(Pane::Mac).len(), 37 - on_drive);
    click(&mut rt, "hide-synced");
    assert_eq!(rt.state.visible(Pane::Mac).len(), 37);
}

#[test]
fn toolbar_buttons_open_their_menus() {
    let (mut rt, _) = started();
    click(&mut rt, "drive-button");
    assert_eq!(rt.state.view, AppView::DriveSelection);
    key(&mut rt, Key::Escape);
    click(&mut rt, "theme-button");
    assert_eq!(rt.state.view, AppView::ThemeSelection);
    key(&mut rt, Key::Escape);
    click(&mut rt, "log-button");
    assert_eq!(rt.state.view, AppView::Debug);
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.view, AppView::Normal);
}

#[test]
fn the_row_menu_selects_a_whole_show() {
    let (mut rt, _) = started();
    let (x, y) = rt.find("mac-row-0").unwrap();
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(DT);
    assert!(
        rt.popup_menu().is_some(),
        "a right-click opens the row menu"
    );
    rt.resolve_popup(Some("show")).unwrap();
    rt.frame(DT);
    let show = rt.state.mac[0].show_name.clone();
    assert!(
        rt.state
            .mac
            .iter()
            .all(|e| e.selected == (e.show_name == show))
    );
}

#[test]
fn the_drive_menu_scans_favourites_and_switches_drives() {
    let (mut rt, b) = started();
    ch(&mut rt, "f");
    assert_eq!(rt.state.view, AppView::DriveSelection);
    assert!(!rt.state.scanning, "the scan answered");
    assert!(rt.find("drive-item-2").is_some());
    assert_eq!(rt.state.drive_menu_index, 0, "starts on the current drive");
    ch(&mut rt, "j");
    assert_eq!(rt.state.drive_menu_index, 1);
    ctrl(&mut rt, "f");
    assert!(rt.state.is_favorite("demo-echo"));
    assert_eq!(
        b.saved_settings().favorite_drives,
        vec!["demo-echo".to_string()],
        "saved through the backend"
    );
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-echo");
    assert_eq!(rt.state.drive_eps.len(), 3);

    // Reopened, favourites sort first; the star toggles; a click chooses.
    ch(&mut rt, "f");
    assert_eq!(rt.state.drives[0].id, "demo-echo");
    click(&mut rt, "drive-item-0/fav");
    assert!(!rt.state.is_favorite("demo-echo"), "the star unfavourites");
    assert_eq!(
        rt.state.view,
        AppView::DriveSelection,
        "and leaves the menu open"
    );
    click(&mut rt, "drive-item-2");
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-clip");
    assert!(rt.state.drive_eps.is_empty());

    ch(&mut rt, "f");
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.view, AppView::Normal);
}

#[test]
fn the_theme_menu_previews_reverts_and_saves() {
    let (mut rt, b) = started();
    ctrl(&mut rt, "t");
    assert_eq!(rt.state.view, AppView::ThemeSelection);
    assert_eq!(rt.state.theme_menu_index, 1, "starts on the saved theme");
    ch(&mut rt, "j");
    assert_eq!(rt.state.theme, "Cyberdream", "previews live");
    key(&mut rt, Key::Escape);
    assert_eq!(
        (rt.state.view, rt.state.theme.as_str()),
        (AppView::Normal, "Catppuccin"),
        "escape reverts"
    );

    cmd(&mut rt, ',');
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Enter);
    assert_eq!(
        (rt.state.theme.as_str(), rt.state.saved_theme.as_str()),
        ("Dracula", "Dracula")
    );
    assert_eq!(b.saved_settings().theme, "Dracula");

    // A click chooses; a click outside closes like escape.
    click(&mut rt, "theme-button");
    click(&mut rt, "theme-item-8");
    assert_eq!(
        (rt.state.view, rt.state.saved_theme.as_str()),
        (AppView::Normal, "Nord")
    );
    click(&mut rt, "theme-button");
    ch(&mut rt, "j");
    rt.pointer_move(10.0, 700.0);
    rt.pointer_down(10.0, 700.0);
    rt.pointer_up(10.0, 700.0);
    rt.frame(DT);
    rt.frame(DT);
    assert_eq!(
        (rt.state.view, rt.state.theme.as_str()),
        (AppView::Normal, "Nord")
    );
}

#[test]
fn the_debug_log_opens_copies_and_closes() {
    let (mut rt, _) = started();
    let n = rt.state.debug_messages.len();
    assert!(n > 0, "startup logs");
    key(&mut rt, Key::Function(1));
    assert_eq!(rt.state.view, AppView::Debug);
    assert_eq!(rt.state.debug_menu_index, n - 1, "opens on the newest line");
    ch(&mut rt, "k");
    key(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.debug_messages.last().unwrap().message,
        "Copied to clipboard"
    );
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.view, AppView::Normal);
    // `x` opens it only in debug mode.
    ch(&mut rt, "x");
    assert_eq!(rt.state.view, AppView::Normal);
    rt.state.debug_enabled = true;
    ch(&mut rt, "x");
    assert_eq!(rt.state.view, AppView::Debug);
}

#[test]
fn delete_asks_first_then_removes_files_and_rescans() {
    let (mut rt, b) = started();
    key(&mut rt, Key::Tab);
    ch(&mut rt, "d");
    assert_eq!(
        rt.state.view,
        AppView::Normal,
        "nothing selected, nothing to confirm"
    );
    ch(&mut rt, " ");
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    ch(&mut rt, "d");
    assert_eq!(rt.state.view, AppView::Confirm);
    ch(&mut rt, "n");
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(b.files_on("demo-walkman").len(), 9);
    ch(&mut rt, "d");
    ch(&mut rt, "y");
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(b.files_on("demo-walkman").len(), 7);
    assert_eq!(rt.state.drive_eps.len(), 7, "rescanned");
    assert!(rt.state.drive_eps.iter().all(|e| !e.selected));
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .message
            .starts_with("Deleted 2 episodes"),
        "a toast says what went"
    );
    // The action bar's button asks too; Enter confirms, and the dialog's buttons work.
    ch(&mut rt, " ");
    click(&mut rt, "delete-button");
    assert_eq!(rt.state.view, AppView::Confirm);
    click(&mut rt, "no");
    assert_eq!(rt.state.view, AppView::Normal);
    key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm, "backspace asks too");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.drive_eps.len(), 6);
}

#[test]
fn sync_needs_a_library_selection_and_room_for_it() {
    let (mut rt, _) = started();
    ch(&mut rt, "s");
    assert!(!rt.state.syncing());
    key(&mut rt, Key::Tab);
    ch(&mut rt, "a");
    ch(&mut rt, "s");
    assert!(
        !rt.state.syncing(),
        "a drive selection is not something to sync"
    );

    key(&mut rt, Key::Tab);
    ch(&mut rt, " ");
    rt.state.current_drive.as_mut().unwrap().free_space = Some(1_000);
    rt.frame(DT);
    assert!(rt.state.shortfall().is_some());
    ch(&mut rt, "s");
    assert!(!rt.state.syncing(), "not enough space");
    let t = rt.state.toast.clone().unwrap();
    assert_eq!(t.level, Level::Error);
    assert!(
        t.message.starts_with("Not enough space on WALKMAN"),
        "{}",
        t.message
    );
}

fn threaded(step_ms: u64) -> (Runtime<State>, Arc<DemoBackend>) {
    let b = Arc::new(DemoBackend::new(Timing {
        latency: Duration::ZERO,
        sync_step: Duration::from_millis(step_ms),
        sync_steps: 40,
    }));
    let mut rt = runtime(b.clone(), false);
    until(&mut rt, "startup", |s| {
        !s.loading_mac && !s.loading_drive && !s.drive_eps.is_empty()
    });
    (rt, b)
}

#[test]
fn sync_shows_progress_then_copies_and_rescans() {
    let (mut rt, b) = threaded(15);
    // Rows 0 and 2 are not on WALKMAN.
    ch(&mut rt, " ");
    ch(&mut rt, "j");
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    ch(&mut rt, "s");
    assert!(rt.state.syncing());
    assert!(
        rt.find("transfer").is_some(),
        "progress shows in the action bar"
    );
    until(&mut rt, "progress", |s| {
        s.progress.total_files == 2 && s.progress.bytes_transferred > 0
    });
    assert!(rt.state.progress.total_bytes > 0 && rt.state.progress.speed > 0.0);
    // The list stays usable: picking another episode while it runs.
    ch(&mut rt, "j");
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    assert!(rt.state.mac[4].selected);
    until(&mut rt, "the sync to finish", |s| !s.syncing());
    until(&mut rt, "the rescan", |s| s.drive_eps.len() == 11);
    assert_eq!(b.files_on("demo-walkman").len(), 11);
    assert!(
        !rt.state.mac[0].selected && !rt.state.mac[2].selected,
        "what was synced is deselected"
    );
    assert!(
        rt.state.mac[4].selected,
        "what was picked during the sync stays"
    );
    assert!(rt.state.error.is_empty());
    let t = rt.state.toast.clone().unwrap();
    assert_eq!(t.message, "Copied 2 episodes to WALKMAN");
    assert_eq!(t.action, Some(ToastAction::Eject));
}

#[test]
fn escape_cancels_a_sync() {
    let (mut rt, b) = threaded(40);
    ch(&mut rt, "a");
    ch(&mut rt, "s");
    assert!(rt.state.syncing());
    until(&mut rt, "progress", |s| s.progress.bytes_transferred > 0);
    // Nothing that changes the drive while it runs.
    ch(&mut rt, "f");
    assert_eq!(rt.state.view, AppView::Normal, "no switching drives");
    ch(&mut rt, "e");
    assert!(!rt.state.ejecting, "no ejecting");
    key(&mut rt, Key::Escape);
    until(&mut rt, "the cancel", |s| !s.syncing());
    assert_eq!(b.files_on("demo-walkman").len(), 9, "nothing copied");
    assert!(
        rt.state
            .debug_messages
            .iter()
            .any(|m| m.message == "Sync cancelled by user")
    );
    assert!(rt.state.error.is_empty());
    assert!(
        rt.state.mac.iter().all(|e| e.selected),
        "a cancelled sync keeps the selection"
    );
}

#[test]
fn drives_appearing_and_disappearing_are_noticed() {
    let (mut rt, b) = started();
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-walkman");
    b.unplug("demo-walkman");
    for _ in 0..150 {
        rt.frame(DT);
    }
    assert!(
        rt.state.current_drive.is_none(),
        "the current drive went away"
    );
    assert!(rt.state.drive_eps.is_empty());
    assert_eq!(rt.state.drives.len(), 2);
    assert!(rt.state.mac.iter().all(|e| !e.on_drive));
    b.plug("demo-walkman");
    for _ in 0..150 {
        rt.frame(DT);
    }
    assert_eq!(rt.state.drives.len(), 3);
    assert_eq!(
        rt.state.current_drive.as_ref().unwrap().id,
        "demo-walkman",
        "a drive appearing is selected when none is"
    );
    assert_eq!(rt.state.drive_eps.len(), 9);
}

#[test]
fn refresh_reloads_and_is_debounced() {
    let (mut rt, _) = started();
    rt.state.mac.clear();
    rt.state.error = "old".into();
    ch(&mut rt, "r");
    assert_eq!(rt.state.mac.len(), 37);
    assert!(rt.state.error.is_empty());
    rt.state.mac.clear();
    ch(&mut rt, "r");
    assert!(
        rt.state.mac.is_empty(),
        "a second r within a second is ignored"
    );
    for _ in 0..70 {
        rt.frame(DT);
    }
    ch(&mut rt, "r");
    assert_eq!(rt.state.mac.len(), 37);
}

#[test]
fn command_q_quits_and_a_plain_q_does_not() {
    let (mut rt, _) = started();
    ch(&mut rt, "q");
    assert!(!rt.state.quit_requested, "a stray q is not a quit");
    ch(&mut rt, "f");
    cmd(&mut rt, 'q');
    assert!(rt.state.quit_requested, "from any view");
    let (mut rt, _) = started();
    ctrl(&mut rt, "c");
    assert!(rt.state.quit_requested);
}

#[test]
fn command_keys_do_what_the_menus_say() {
    let (mut rt, _) = started();
    cmd(&mut rt, 'a');
    assert!(rt.state.mac.iter().all(|e| e.selected));
    key(&mut rt, Key::Escape);
    cmd(&mut rt, 'l');
    assert_eq!(rt.state.view, AppView::Debug);
    key(&mut rt, Key::Escape);
    cmd(&mut rt, 'd');
    assert_eq!(rt.state.view, AppView::DriveSelection);
    key(&mut rt, Key::Escape);
    ch(&mut rt, " ");
    ch(&mut rt, "j");
    press(&mut rt, Key::Enter, Mods::CMD);
    assert!(rt.state.syncing() || rt.state.toast.is_some(), "⌘↩ syncs");
}

#[test]
fn eject_unmounts_the_drive_and_says_so() {
    let (mut rt, b) = started();
    click(&mut rt, "eject-button");
    assert!(rt.state.current_drive.is_none());
    assert_eq!(rt.state.drives.len(), 2);
    assert!(rt.state.mac.iter().all(|e| !e.on_drive));
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("WALKMAN was ejected")
    );
    assert!(b.files_on("demo-walkman").len() == 9, "files untouched");
    // Nothing chooses another drive behind the user's back.
    for _ in 0..150 {
        rt.frame(DT);
    }
    assert!(rt.state.current_drive.is_none());
    assert!(
        rt.find("choose-drive").is_some(),
        "the empty drive list offers a choice"
    );
}

#[test]
fn toasts_go_away_by_themselves_and_errors_can_be_dismissed() {
    let (mut rt, _) = started();
    rt.state.notify("Hello", Level::Info, None);
    rt.frame(DT);
    assert!(rt.find("toast-1").is_some());
    for _ in 0..((logic::TOAST_SECS / DT) as usize + 30) {
        rt.frame(DT);
    }
    assert!(rt.state.toast.is_none());

    rt.state.error = "Something broke".into();
    key(&mut rt, Key::Home); // any handled key rebuilds the view
    for _ in 0..30 {
        rt.frame(DT); // the banner fades in
    }
    click(&mut rt, "error-close");
    assert!(rt.state.error.is_empty());
}

#[test]
fn a_new_download_reloads_the_library_and_keeps_the_selection() {
    let (mut rt, b) = started();
    ch(&mut rt, "j");
    ch(&mut rt, " ");
    let picked = rt.state.mac[1].id.clone();
    b.download("A Brand New Episode");
    for _ in 0..150 {
        rt.frame(DT);
    }
    assert_eq!(rt.state.mac.len(), 38, "picked up without a refresh");
    assert_eq!(rt.state.mac[0].title, "A Brand New Episode");
    let still: Vec<&str> = rt
        .state
        .mac
        .iter()
        .filter(|e| e.selected)
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(still, [picked.as_str()], "the same episode stays selected");
    assert_eq!(
        rt.state.mac[rt.state.mac_index].id, picked,
        "the cursor follows it"
    );
}

#[test]
fn keys_map_to_action_names() {
    let ev = |key, mods| KeyEvent { key, mods };
    let c = Mods {
        ctrl: true,
        ..Mods::default()
    };
    assert_eq!(
        keys::key_name(&ev(Key::Text(" ".into()), Mods::default())),
        Some(("space".into(), false))
    );
    assert_eq!(
        keys::key_name(&ev(Key::Text("\u{14}".into()), c)),
        Some(("t".into(), true))
    );
    assert_eq!(
        keys::key_name(&ev(Key::Command('t'), c)),
        Some(("t".into(), true))
    );
    assert_eq!(
        keys::key_name(&ev(Key::Function(1), Mods::default())),
        Some(("f1".into(), false))
    );
    assert_eq!(
        keys::key_name(&ev(Key::Backspace, Mods::default())),
        Some(("delete".into(), false))
    );
    assert_eq!(
        keys::key_name(&ev(Key::Command('q'), Mods::CMD)),
        None,
        "⌘ chords go to `command`"
    );
}

#[test]
fn every_menu_item_builds_with_its_shortcut() {
    // `menu` panics on a shortcut that doesn't parse.
    let _ = crate::menus(rune::App::new(crate::spec()));
}

#[test]
fn every_scene_builds_and_renders_its_view() {
    for (name, scene) in crate::spec().scenes {
        let mut s = State::new(Arc::new(DemoBackend::instant()), true);
        scene(&mut s);
        let mut rt = Runtime::new(s, view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.poll = Some(logic::poll);
        rt.frame(0.0);
        rt.frame(DT);
        assert!(rt.find("header").is_some(), "{name}");
    }
}
