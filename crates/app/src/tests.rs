//! The app driven as a person would, through `rune::Runtime`: keys, clicks and frames, against
//! the demo backend. Most tests run jobs inline (deterministic); the sync tests run them on
//! threads, as the window does, and wait on the real clock for the answers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use castoff_core::{Backend, Settings};
use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, PhysicalKeyCode, Runtime, TextEdit};

use crate::demo::{DemoBackend, Timing};
use crate::keys;
use crate::logic;
use crate::state::{AppView, ErrorFrom, Level, Msg, Pane, ScanReason, State, ToastAction};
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

fn space(rt: &mut Runtime<State>) {
    press(rt, Key::Text(" ".into()), Mods::default());
}

fn typed(rt: &mut Runtime<State>, c: &str) {
    press(rt, Key::Text(c.into()), Mods::default());
}

fn cmd(rt: &mut Runtime<State>, c: char) {
    press(rt, Key::Command(c), Mods::CMD);
}

fn key(rt: &mut Runtime<State>, k: Key) {
    press(rt, k, Mods::default());
}

fn cmd_key(rt: &mut Runtime<State>, k: Key) {
    press(rt, k, Mods::CMD);
}

/// The key of the element with keyboard focus, or "" when nothing has it.
fn focus(rt: &mut Runtime<State>) -> String {
    let mut at = String::new();
    rt.update(|_, tx| at = tx.focused().unwrap_or_default().to_string());
    at
}

/// ⌘⇧A: Deselect All.
fn deselect_all(rt: &mut Runtime<State>) {
    press(
        rt,
        Key::Command('a'),
        Mods {
            shift: true,
            ..Mods::CMD
        },
    );
}

/// Lets `secs` pass on the window's clock.
fn wait(rt: &mut Runtime<State>, secs: f64) {
    for _ in 0..(secs / DT).ceil() as usize {
        rt.frame(DT);
    }
}

fn keys_shift(rt: &mut Runtime<State>, k: Key) {
    press(rt, k, Mods::SHIFT);
}

fn right_click(rt: &mut Runtime<State>, k: &str) {
    let (x, y) = rt.find(k).unwrap_or_else(|| panic!("no element keyed {k}"));
    rt.pointer_move(x, y);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(DT);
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
fn favourites_go_by_name_in_the_order_given() {
    let b = Arc::new(DemoBackend::instant().with_settings(Settings {
        favorite_drives: vec!["SANDISK CLIP".into(), "demo-echo".into()],
        ..Settings::default()
    }));
    let mut rt = runtime(b.clone(), true);
    let order: Vec<&str> = rt.state.drives.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(order, ["SANDISK CLIP", "ECHO MINI", "WALKMAN"]);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-clip");
    // One saved by id, as older versions did, can be taken off again.
    logic::toggle_favorite(&mut rt.state, "demo-echo");
    assert_eq!(b.saved_settings().favorite_drives, ["SANDISK CLIP"]);
}

#[test]
fn the_newest_settings_win_whichever_save_runs_last() {
    let b = demo();
    let saver = crate::state::SettingsSaver::default();
    let theme = |t: &str| Settings {
        theme: t.into(),
        ..Settings::default()
    };
    // Two saves asked for before either has run.
    saver.set(theme("Nord"));
    saver.set(theme("Dracula"));
    saver.save(&*b).unwrap();
    saver.save(&*b).unwrap();
    assert_eq!(b.saved_settings().theme, "Dracula");
}

#[test]
fn without_a_favourite_the_first_drive_is_chosen() {
    let (rt, _) = started();
    assert_eq!(rt.state.current_drive.as_ref().unwrap().name, "WALKMAN");
    assert_eq!(rt.state.drive_eps.len(), 9);
}

#[test]
fn arrows_move_the_cursor_and_switch_panes() {
    let (mut rt, _) = started();
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.mac_index, 3);
    key(&mut rt, Key::Up);
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.mac_index, 1);
    for _ in 0..5 {
        key(&mut rt, Key::Up);
    }
    assert_eq!(rt.state.mac_index, 0, "stops at the top");

    key(&mut rt, Key::Right);
    assert_eq!(rt.state.focused, Pane::Drive);
    key(&mut rt, Key::Down);
    assert_eq!(
        (rt.state.drive_index, rt.state.mac_index),
        (1, 0),
        "moves the focused pane only"
    );
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.focused, Pane::Mac);
    // The arrows hand keyboard focus to the list, which names its cursor row.
    assert!(rt.find("mac-rows").is_some());
    cmd_key(&mut rt, Key::Down);
    assert_eq!(rt.state.mac_index, 36, "⌘↓ goes to the end");
    cmd_key(&mut rt, Key::Up);
    assert_eq!(rt.state.mac_index, 0);
}

#[test]
fn page_keys_page_and_the_cursor_stays_in_view() {
    let (mut rt, _) = started();
    let page = rt.state.page_rows;
    assert!(page >= 3, "page from the list's height, got {page}");
    key(&mut rt, Key::PageDown);
    assert_eq!(rt.state.mac_index, page);
    for _ in 0..6 {
        key(&mut rt, Key::PageDown);
    }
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
    key(&mut rt, Key::PageUp);
    assert_eq!(rt.state.mac_index, 36 - page);
    key(&mut rt, Key::Home);
    assert_eq!(rt.state.mac_index, 0);
}

#[test]
fn letters_start_a_search_instead_of_acting() {
    let (mut rt, b) = started();
    for c in ["s", "d", "e", "q"] {
        typed(&mut rt, c);
    }
    assert_eq!(
        rt.state.search.text, "sdeq",
        "typing goes to the search field"
    );
    assert!(!rt.state.syncing() && !rt.state.quit_requested);
    assert_eq!(rt.state.view, AppView::Normal);
    assert!(rt.state.current_drive.is_some(), "e did not eject");
    assert_eq!(b.files_on("demo-walkman").len(), 9);
    // Escape in the field clears it, then leaves it.
    key(&mut rt, Key::Escape);
    assert!(rt.state.search.text.is_empty());
    key(&mut rt, Key::Escape);
    typed(&mut rt, "w");
    typed(&mut rt, "o");
    typed(&mut rt, "w");
    assert_eq!(rt.state.search.text, "wow");
    assert_eq!(rt.state.visible(Pane::Mac).len(), 1);
}

#[test]
fn space_command_a_and_deselect_all_select() {
    let (mut rt, _) = started();
    space(&mut rt);
    assert!(rt.state.mac[0].selected);
    space(&mut rt);
    assert!(!rt.state.mac[0].selected);
    cmd(&mut rt, 'a');
    assert!(rt.state.mac.iter().all(|e| e.selected));
    key(&mut rt, Key::Escape);
    assert!(
        rt.state.mac.iter().all(|e| e.selected),
        "Escape leaves the picks alone"
    );
    deselect_all(&mut rt);
    assert!(rt.state.mac.iter().all(|e| !e.selected));
    key(&mut rt, Key::Down);
    space(&mut rt);
    key(&mut rt, Key::Down);
    space(&mut rt);
    assert_eq!(rt.state.selected(Pane::Mac).len(), 2);
    deselect_all(&mut rt);
    assert!(rt.state.selected(Pane::Mac).is_empty());
    // On the drive side the same keys select drive files.
    key(&mut rt, Key::Right);
    cmd(&mut rt, 'a');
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
    assert!(
        rt.state.mac[2].selected,
        "a double-click doesn't undo itself"
    );
    wait(&mut rt, 1.0);
    click(&mut rt, "mac-row-2");
    assert!(!rt.state.mac[2].selected, "a later click deselects");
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
fn the_cursor_ring_shows_for_the_keyboard_only() {
    let (mut rt, _) = started();
    assert!(!rt.state.keyboard_nav, "no ring at launch");
    key(&mut rt, Key::Down);
    assert!(rt.state.keyboard_nav);
    click(&mut rt, "mac-row-3");
    assert!(!rt.state.keyboard_nav, "a click hides it");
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

#[test]
fn shift_click_with_the_anchor_filtered_away_starts_from_the_top() {
    let (mut rt, _) = started();
    rt.state.mac_anchor = None;
    rt.state.search = TextEdit::new("signal");
    rt.state.mac_index = 0;
    rt.frame(DT);
    rt.frame(DT);
    let shown = rt.state.visible(Pane::Mac);
    keys::shift_click_row(&mut rt.state, Pane::Mac, shown[2]);
    let picked: Vec<usize> = shown
        .iter()
        .copied()
        .filter(|&i| rt.state.mac[i].selected)
        .collect();
    assert_eq!(picked, shown[..3].to_vec());
    assert_eq!(rt.state.selected(Pane::Mac).len(), 3, "nothing hidden");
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
    cmd(&mut rt, 'a');
    assert_eq!(rt.state.selected(Pane::Mac).len(), 6);
    key(&mut rt, Key::Down);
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
    assert_eq!(
        rt.state.selected(Pane::Mac).len(),
        6,
        "a second Escape doesn't throw the picks away"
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
    // An episode on the drive that's selected drops out of the selection when hidden.
    let synced = rt.state.mac.iter().position(|e| e.on_drive).unwrap();
    rt.state.mac[synced].selected = true;
    click(&mut rt, "hide-synced");
    assert!(rt.state.hide_synced);
    assert!(!rt.state.mac[synced].selected, "no hidden selection");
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
fn the_row_menu_keeps_the_picks_and_selects_a_show() {
    let (mut rt, _) = started();
    click(&mut rt, "mac-row-3");
    right_click(&mut rt, "mac-row-0");
    assert!(
        rt.popup_menu().is_some(),
        "a right-click opens the row menu"
    );
    let picked: Vec<usize> = (0..37).filter(|&i| rt.state.mac[i].selected).collect();
    assert_eq!(picked, [3], "a right-click leaves the checked rows alone");
    assert_eq!(rt.state.mac_index, 0, "and moves the cursor");
    rt.resolve_popup(None).unwrap();
    click(&mut rt, "mac-row-3");
    right_click(&mut rt, "mac-row-0");
    rt.resolve_popup(Some("show")).unwrap();
    rt.frame(DT);
    let show = rt.state.mac[0].show_name.clone();
    assert!(
        rt.state
            .mac
            .iter()
            .all(|e| e.selected == (e.show_name == show))
    );
    // On a selected row it keeps the selection.
    let before = rt.state.selected(Pane::Mac).len();
    right_click(&mut rt, "mac-row-0");
    rt.resolve_popup(None).unwrap();
    assert_eq!(rt.state.selected(Pane::Mac).len(), before);
}

#[test]
fn the_drive_menu_scans_favourites_and_switches_drives() {
    let (mut rt, b) = started();
    cmd(&mut rt, 'd');
    assert_eq!(rt.state.view, AppView::DriveSelection);
    assert!(!rt.state.scanning, "the scan answered");
    assert!(rt.find("drive-item-2").is_some());
    assert_eq!(rt.state.drive_menu_index, 0, "starts on the current drive");
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.drive_menu_index, 1);
    click(&mut rt, "drive-item-1/fav");
    assert!(rt.state.is_favorite(&rt.state.drives[1]));
    assert_eq!(
        b.saved_settings().favorite_drives,
        vec!["ECHO MINI".to_string()],
        "saved through the backend"
    );
    assert_eq!(
        rt.state.view,
        AppView::DriveSelection,
        "the star leaves the menu open"
    );
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-echo");
    assert_eq!(rt.state.drive_eps.len(), 3);

    // Reopened, favourites sort first; a click chooses.
    cmd(&mut rt, 'd');
    assert_eq!(rt.state.drives[0].id, "demo-echo");
    cmd(&mut rt, 'r');
    assert!(!rt.state.scanning, "⌘R looks again");
    click(&mut rt, "drive-item-2");
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-clip");
    assert!(rt.state.drive_eps.is_empty());

    cmd(&mut rt, 'd');
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.view, AppView::Normal);
}

#[test]
fn a_rescan_drops_a_drive_that_went_away_and_picks_none_in_its_place() {
    let (mut rt, b) = started();
    b.unplug("demo-walkman");
    cmd(&mut rt, 'd');
    assert!(
        rt.state.current_drive.is_some(),
        "one miss may be a slow drive"
    );
    key(&mut rt, Key::Escape);
    wait(&mut rt, 5.0);
    assert!(
        rt.state.current_drive.is_none(),
        "two watch misses confirm it"
    );
    assert!(rt.state.mac.iter().all(|e| !e.on_drive));
    assert_eq!(rt.state.drives.len(), 2);
}

#[test]
fn the_theme_menu_previews_reverts_and_saves() {
    let (mut rt, b) = started();
    cmd(&mut rt, ',');
    assert_eq!(rt.state.view, AppView::ThemeSelection);
    assert_eq!(rt.state.theme_menu_index, 3, "starts on the saved theme");
    key(&mut rt, Key::Down);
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
    click(&mut rt, "theme-item-10");
    assert_eq!(
        (rt.state.view, rt.state.saved_theme.as_str()),
        (AppView::Normal, "Nord")
    );
    click(&mut rt, "theme-button");
    key(&mut rt, Key::Down);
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
    key(&mut rt, Key::Up);
    key(&mut rt, Key::Enter);
    let t = rt.state.toast.clone().expect("a toast says it copied");
    assert_eq!(t.message, "Copied the line to the clipboard");
    assert_eq!(t.level, Level::Success);
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.view, AppView::Normal);
    cmd(&mut rt, 'l');
    assert_eq!(rt.state.view, AppView::Debug);
    cmd(&mut rt, 'l');
    assert_eq!(rt.state.view, AppView::Normal, "⌘L toggles it");
}

#[test]
fn delete_asks_first_and_return_is_the_safe_answer() {
    let (mut rt, b) = started();
    key(&mut rt, Key::Right);
    key(&mut rt, Key::Backspace);
    assert_eq!(
        rt.state.view,
        AppView::Normal,
        "nothing selected, nothing to confirm"
    );
    space(&mut rt);
    key(&mut rt, Key::Down);
    space(&mut rt);
    key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    assert_eq!(rt.state.delete_orphans, 0, "both are in the library");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal, "Return cancels");
    assert_eq!(b.files_on("demo-walkman").len(), 9);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm, "⌘⌫ asks too");
    wait(&mut rt, 0.6);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(b.files_on("demo-walkman").len(), 7);
    assert_eq!(rt.state.drive_eps.len(), 7, "rescanned");
    assert!(rt.state.drive_eps.iter().all(|e| !e.selected));
    assert!(!rt.state.deleting);
    let t = rt.state.toast.clone().unwrap();
    assert!(t.message.starts_with("Deleted 2 episodes"), "{}", t.message);
    // The action bar's button asks; the dialog's buttons answer.
    space(&mut rt);
    click(&mut rt, "delete-button");
    assert_eq!(rt.state.view, AppView::Confirm);
    click(&mut rt, "no");
    assert_eq!(rt.state.view, AppView::Normal);
    click(&mut rt, "delete-button");
    click(&mut rt, "yes");
    assert_eq!(rt.state.drive_eps.len(), 6);
}

#[test]
fn delete_warns_about_episodes_only_on_the_drive() {
    let (mut rt, _) = started();
    rt.state.mac.retain(|e| !e.on_drive);
    click(&mut rt, "drive-row-0");
    click(&mut rt, "drive-row-1");
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    assert_eq!(rt.state.delete_orphans, 2);
    assert!(rt.find("orphans").is_some(), "the dialog says so");
}

#[test]
fn sync_needs_a_library_selection_and_room_for_it() {
    let (mut rt, _) = started();
    cmd_key(&mut rt, Key::Enter);
    assert!(!rt.state.syncing());
    key(&mut rt, Key::Right);
    cmd(&mut rt, 'a');
    cmd_key(&mut rt, Key::Enter);
    assert!(
        !rt.state.syncing(),
        "a drive selection is not something to sync"
    );

    key(&mut rt, Key::Left);
    space(&mut rt);
    rt.state.current_drive.as_mut().unwrap().free_space = Some(1_000);
    rt.frame(DT);
    assert!(rt.state.shortfall().is_some());
    cmd_key(&mut rt, Key::Enter);
    assert!(!rt.state.syncing(), "not enough space");
    let t = rt.state.toast.clone().unwrap();
    assert_eq!(t.level, Level::Error);
    assert!(
        t.message.starts_with("Not enough space on WALKMAN"),
        "{}",
        t.message
    );
}

#[test]
fn sync_waits_for_the_drive_list() {
    let (mut rt, _) = started();
    space(&mut rt);
    rt.state.loading_drive = true;
    logic::sync_selected(&mut rt.state);
    assert!(!rt.state.syncing(), "what's on the drive isn't known yet");
    rt.state.loading_drive = false;
    rt.state.current_drive = None;
    logic::sync_selected(&mut rt.state);
    assert!(!rt.state.syncing());
    assert!(
        rt.state.error.is_empty(),
        "no drive is a toast, not an error"
    );
    assert!(
        rt.state
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("Choose a drive")
    );
}

/// With a sync of 40 steps. One a test acts during needs long steps: on a busy machine a short
/// sync is over before the test gets to it.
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
    space(&mut rt);
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    space(&mut rt);
    key(&mut rt, Key::Enter);
    assert!(rt.state.syncing(), "Return in the library syncs");
    assert!(
        rt.find("transfer").is_some(),
        "progress shows in the action bar"
    );
    until(&mut rt, "progress", |s| {
        s.progress.total_files == 2 && s.progress.bytes_transferred > 0
    });
    assert!(rt.state.progress.total_bytes > 0 && rt.state.progress.speed > 0.0);
    // The list stays usable: picking another episode while it runs.
    key(&mut rt, Key::Down);
    key(&mut rt, Key::Down);
    space(&mut rt);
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
    assert_eq!(t.level, Level::Success);
    assert_eq!(t.action, Some(ToastAction::Eject("demo-walkman".into())));
}

#[test]
fn escape_does_not_cancel_a_sync_but_command_period_does() {
    let (mut rt, b) = threaded(200);
    cmd(&mut rt, 'a');
    cmd_key(&mut rt, Key::Enter);
    assert!(rt.state.syncing());
    until(&mut rt, "progress", |s| s.progress.bytes_transferred > 0);
    // Nothing that changes the drive while it runs.
    cmd(&mut rt, 'd');
    assert_eq!(rt.state.view, AppView::Normal, "no switching drives");
    cmd(&mut rt, 'e');
    assert!(!rt.state.ejecting, "no ejecting");
    cmd(&mut rt, 'r');
    assert!(!rt.state.loading_mac, "no refreshing");
    key(&mut rt, Key::Escape);
    key(&mut rt, Key::Escape);
    assert!(rt.state.syncing(), "escape only clears the selection");
    cmd(&mut rt, '.');
    until(&mut rt, "the cancel", |s| !s.syncing());
    assert_eq!(b.files_on("demo-walkman").len(), 9, "nothing copied");
    assert!(
        rt.state
            .debug_messages
            .iter()
            .any(|m| m.message == "Sync cancelled by user")
    );
    assert!(rt.state.error.is_empty());
}

#[test]
fn quitting_mid_sync_asks_first() {
    let (mut rt, b) = threaded(200);
    cmd(&mut rt, 'a');
    cmd_key(&mut rt, Key::Enter);
    until(&mut rt, "progress", |s| s.progress.bytes_transferred > 0);
    cmd(&mut rt, 'q');
    assert_eq!(rt.state.view, AppView::QuitConfirm);
    assert!(!rt.state.quit_requested);
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal, "Return keeps syncing");
    assert!(rt.state.syncing());
    cmd(&mut rt, 'q');
    click(&mut rt, "stop-and-quit");
    until(&mut rt, "the quit", |s| s.quit_requested);
    assert!(!rt.state.syncing());
    assert_eq!(b.files_on("demo-walkman").len(), 9, "the cancel cleaned up");
}

#[test]
fn drives_appearing_and_disappearing_are_noticed() {
    let (mut rt, b) = started();
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, "demo-walkman");
    b.unplug("demo-walkman");
    wait(&mut rt, 1.0);
    assert!(
        rt.state.current_drive.is_some(),
        "one missed scan may just be a slow drive"
    );
    wait(&mut rt, 4.0);
    assert!(
        rt.state.current_drive.is_none(),
        "the current drive went away"
    );
    assert!(
        rt.state
            .toast
            .as_ref()
            .is_some_and(|t| t.message == "WALKMAN was disconnected"),
        "and says so"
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
    cmd(&mut rt, 'r');
    assert_eq!(rt.state.mac.len(), 37);
    assert!(rt.state.error.is_empty());
    rt.state.mac.clear();
    cmd(&mut rt, 'r');
    assert!(
        rt.state.mac.is_empty(),
        "a second ⌘R within a second is ignored"
    );
    for _ in 0..70 {
        rt.frame(DT);
    }
    cmd(&mut rt, 'r');
    assert_eq!(rt.state.mac.len(), 37);
}

#[test]
fn command_q_quits_from_any_view() {
    let (mut rt, _) = started();
    cmd(&mut rt, 'd');
    cmd(&mut rt, 'q');
    assert!(rt.state.quit_requested);
}

#[test]
fn eject_unmounts_the_drive_and_says_so() {
    let (mut rt, b) = started();
    click(&mut rt, "eject-button");
    assert!(rt.state.current_drive.is_none());
    assert_eq!(rt.state.drives.len(), 2);
    assert!(rt.state.mac.iter().all(|e| !e.on_drive));
    let t = rt.state.toast.clone().unwrap();
    assert!(t.message.contains("WALKMAN was ejected"));
    assert_eq!(t.level, Level::Success);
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
fn eject_while_the_drive_is_loading_waits_for_it() {
    let (mut rt, _) = started();
    rt.state.loading_drive = true;
    click(&mut rt, "eject-button");
    assert!(rt.state.eject_pending && !rt.state.ejecting);
    assert!(
        rt.find("working").is_some(),
        "the action bar says it's ejecting"
    );
    assert!(rt.state.busy(), "and nothing else starts meanwhile");
    let drive = rt.state.current_drive.clone().unwrap();
    logic::load_drive(&mut rt.state, drive);
    rt.frame(DT);
    rt.frame(DT);
    assert!(rt.state.current_drive.is_none(), "ejected once loaded");
    assert!(!rt.state.eject_pending);
}

#[test]
fn a_stale_drive_load_is_dropped() {
    let (mut rt, _) = started();
    let drive = rt.state.current_drive.clone().unwrap();
    logic::load_drive(&mut rt.state, drive.clone());
    logic::load_drive(&mut rt.state, drive);
    // Both answers are queued; only the newer one counts, and the list is right either way.
    rt.frame(DT);
    rt.frame(DT);
    assert!(!rt.state.loading_drive);
    assert_eq!(rt.state.drive_eps.len(), 9);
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
fn a_new_download_reloads_the_library_quietly_and_keeps_the_selection() {
    let (mut rt, b) = started();
    key(&mut rt, Key::Down);
    space(&mut rt);
    let picked = rt.state.mac[1].id.clone();
    let logged = rt.state.debug_messages.len();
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
    assert!(!rt.state.quiet_reload);
    assert!(
        rt.state.debug_messages.len() <= logged + 1,
        "one line in the log, at most"
    );
}

#[test]
fn keys_map_to_names() {
    let ev = |key, mods| KeyEvent { key, mods };
    assert_eq!(
        keys::key_name(&ev(Key::Text(" ".into()), Mods::default())),
        Some("space".into())
    );
    assert_eq!(
        keys::key_name(&ev(Key::Text("j".into()), Mods::default())),
        None,
        "letters are text for the search"
    );
    assert_eq!(
        keys::key_name(&ev(Key::Function(1), Mods::default())),
        Some("f1".into())
    );
    assert_eq!(
        keys::key_name(&ev(Key::Backspace, Mods::default())),
        Some("delete".into())
    );
}

#[test]
fn every_menu_item_builds_and_tracks_what_it_can_do() {
    // `item` panics on a shortcut that doesn't parse.
    let _ = crate::menus::install(rune::App::new(crate::spec()));
    let (mut rt, _) = started();
    let sync = 3;
    let delete = 4;
    let cancel = 8;
    let hide_checked = 10;
    let on = crate::menus::states_for_test(&rt.state);
    assert_eq!(crate::menus::items(&on).len(), 17, "14 items, 3 separators");
    assert!(!on[sync] && !on[delete] && !on[cancel] && !on[hide_checked]);
    space(&mut rt);
    click(&mut rt, "hide-synced");
    let on = crate::menus::states_for_test(&rt.state);
    assert!(on[sync], "something to sync");
    assert!(on[hide_checked]);
}

#[test]
fn a_scan_started_before_an_eject_does_not_bring_the_drive_back() {
    let (mut rt, _) = started();
    let drives = rt.state.drives.clone();
    let epoch = rt.state.scan_epoch;
    click(&mut rt, "eject-button");
    assert!(rt.state.current_drive.is_none());
    // A watch scan from before the eject answers late, still listing WALKMAN.
    logic::apply(
        &mut rt.state,
        Msg::DrivesScanned {
            reason: ScanReason::Watch,
            epoch,
            result: Ok(drives),
        },
    );
    assert!(rt.state.current_drive.is_none(), "not selected again");
    assert_eq!(rt.state.drives.len(), 2);
}

#[test]
fn an_unreadable_library_says_why_in_place_of_the_list() {
    let (mut rt, _) = started();
    rt.state.mac.clear();
    let err = "Could not read the Podcasts library at /x: unable to open database file. \
               If macOS blocked access, give this app Full Disk Access in System Settings > \
               Privacy & Security."
        .to_string();
    let generation = rt.state.mac_generation;
    logic::apply(
        &mut rt.state,
        Msg::MacLoaded {
            generation,
            version: Some(1),
            result: Err(err.clone()),
        },
    );
    assert!(rt.state.error.is_empty(), "the pane explains, not a banner");
    key(&mut rt, Key::Home);
    assert!(rt.find("open-privacy").is_some());
    assert!(
        rt.find("mac-empty").is_none(),
        "no claim that nothing is downloaded"
    );
    // The retry answers the same: nothing new in the log, no banner.
    let logged = rt.state.debug_messages.len();
    logic::apply(
        &mut rt.state,
        Msg::MacLoaded {
            generation,
            version: Some(1),
            result: Err(err),
        },
    );
    assert_eq!(rt.state.debug_messages.len(), logged);
    assert!(rt.state.error.is_empty());
}

#[test]
fn shift_arrows_shrink_the_range_too() {
    let (mut rt, _) = started();
    click(&mut rt, "mac-row-2");
    keys_shift(&mut rt, Key::Down);
    keys_shift(&mut rt, Key::Down);
    let picked = |rt: &Runtime<State>| -> Vec<usize> {
        (0..8).filter(|&i| rt.state.mac[i].selected).collect()
    };
    assert_eq!(picked(&rt), [2, 3, 4]);
    keys_shift(&mut rt, Key::Up);
    assert_eq!(picked(&rt), [2, 3], "going back lets rows go");
    keys_shift(&mut rt, Key::Up);
    keys_shift(&mut rt, Key::Up);
    assert_eq!(
        picked(&rt),
        [1, 2],
        "and past the anchor grows the other way"
    );
}

#[test]
fn error_toasts_stay_until_dismissed() {
    let (mut rt, _) = started();
    rt.state
        .notify("Could not eject WALKMAN: busy", Level::Error, None);
    for _ in 0..((logic::TOAST_SECS / DT) as usize + 60) {
        rt.frame(DT);
    }
    assert!(rt.state.toast.is_some());
    click(&mut rt, "toast-close");
    assert!(rt.state.toast.is_none());
}

#[test]
fn a_sync_that_ends_under_the_quit_question_quits_as_asked() {
    let (mut rt, _) = threaded(60);
    space(&mut rt);
    cmd_key(&mut rt, Key::Enter);
    assert!(rt.state.syncing());
    cmd(&mut rt, 'q');
    assert_eq!(rt.state.view, AppView::QuitConfirm);
    until(&mut rt, "the quit", |s| s.quit_requested);
    assert_eq!(rt.state.view, AppView::Normal);
    assert!(!rt.state.syncing());
}

#[test]
fn quitting_during_a_delete_waits_for_it_and_a_second_quit_forces_it() {
    let (mut rt, _) = started();
    rt.state.deleting = true;
    cmd(&mut rt, 'q');
    assert!(!rt.state.quit_requested, "the delete finishes first");
    assert!(rt.state.quit_when_idle);
    assert!(
        rt.state
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("when the delete finishes"))
    );
    cmd(&mut rt, 'q');
    assert!(rt.state.quit_requested, "asked twice, it quits now");
}

#[test]
fn command_period_closes_a_dialog_and_the_drive_menu_keeps_its_highlight() {
    let (mut rt, _) = started();
    click(&mut rt, "drive-row-0");
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    cmd(&mut rt, '.');
    assert_eq!(rt.state.view, AppView::Normal, "⌘. is Escape here");
    cmd(&mut rt, 'd');
    assert_eq!(rt.state.view, AppView::DriveSelection);
    key(&mut rt, Key::Down);
    let highlighted = rt.state.drives[rt.state.drive_menu_index].id.clone();
    // A scan answers while the menu is open.
    let drives = rt.state.drives.clone();
    let epoch = rt.state.scan_epoch;
    logic::apply(
        &mut rt.state,
        Msg::DrivesScanned {
            reason: ScanReason::Full,
            epoch,
            result: Ok(drives.into_iter().rev().collect()),
        },
    );
    assert_eq!(
        rt.state.drives[rt.state.drive_menu_index].id, highlighted,
        "the highlight stays on the drive it was on"
    );
}

#[test]
fn the_toast_ejects_the_drive_it_names() {
    let (mut rt, _) = started();
    rt.state.notify(
        "Copied 1 episode to ECHO MINI",
        Level::Success,
        Some(ToastAction::Eject("demo-echo".into())),
    );
    key(&mut rt, Key::Home);
    click(&mut rt, "toast-eject");
    assert_eq!(
        rt.state.current_drive.as_ref().unwrap().id,
        "demo-walkman",
        "the current drive stays"
    );
    assert!(!rt.state.drives.iter().any(|d| d.id == "demo-echo"));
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

#[test]
fn a_held_or_doubled_delete_chord_does_not_confirm() {
    let (mut rt, b) = started();
    click(&mut rt, "drive-row-0");
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(
        rt.state.view,
        AppView::Confirm,
        "a quick second press is ignored"
    );
    wait(&mut rt, 0.6);
    rt.physical_input(PhysicalInput::Key {
        key: PhysicalKeyCode::Backspace,
        mods: Mods::CMD,
        pressed: true,
        repeat: true,
        text: None,
        consumed_mods: Mods::NONE,
    });
    rt.frame(DT);
    assert_eq!(rt.state.view, AppView::Confirm, "so is an auto-repeat");
    assert_eq!(b.files_on("demo-walkman").len(), 9);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(
        b.files_on("demo-walkman").len(),
        8,
        "a fresh press confirms"
    );
}

#[test]
fn a_banner_from_a_background_reload_goes_when_it_works_again() {
    let (mut rt, _) = started();
    let mac = rt.state.mac.clone();
    let generation = rt.state.mac_generation;
    logic::apply(
        &mut rt.state,
        Msg::MacLoaded {
            generation,
            version: None,
            result: Err("database is locked".into()),
        },
    );
    assert_eq!(rt.state.error, "database is locked");
    assert_eq!(rt.state.error_from, ErrorFrom::Library);
    logic::apply(
        &mut rt.state,
        Msg::MacLoaded {
            generation,
            version: None,
            result: Ok(mac.clone()),
        },
    );
    assert!(rt.state.error.is_empty(), "the retry worked, so it's gone");
    // A failed sync's message isn't the library's to clear.
    rt.state.fail(ErrorFrom::User, "2 files failed to copy");
    logic::apply(
        &mut rt.state,
        Msg::MacLoaded {
            generation,
            version: None,
            result: Ok(mac),
        },
    );
    assert_eq!(rt.state.error, "2 files failed to copy");
}

#[test]
fn a_right_click_on_an_unchecked_row_acts_on_that_row_alone() {
    let (mut rt, b) = started();
    click(&mut rt, "drive-row-0");
    click(&mut rt, "drive-row-1");
    let target = rt.state.drive_eps[2].id.clone();
    right_click(&mut rt, "drive-row-2");
    rt.resolve_popup(Some("delete-one")).unwrap();
    rt.frame(DT);
    assert_eq!(rt.state.view, AppView::Confirm);
    assert_eq!(rt.state.doomed.len(), 1);
    assert_eq!(
        rt.state.doomed[0].id, target,
        "the row clicked, not the picks"
    );
    wait(&mut rt, 0.6);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(b.files_on("demo-walkman").len(), 8);
    assert!(rt.state.drive_eps.iter().all(|e| e.id != target));
    assert_eq!(
        rt.state.selected(Pane::Drive).len(),
        2,
        "the picks are still picked"
    );
    // On the library side, the menu's count matches the Sync button's.
    click(&mut rt, "mac-row-0");
    click(&mut rt, "mac-row-1");
    right_click(&mut rt, "mac-row-0");
    let menu = rt.popup_menu().unwrap();
    let n = rt.state.to_copy().count();
    assert!(
        format!("{menu:?}").contains(&format!("Sync {n} Episode")),
        "{menu:?}"
    );
    rt.resolve_popup(None).unwrap();
}

#[test]
fn space_in_the_delete_dialog_cancels_and_command_return_does_nothing() {
    let (mut rt, b) = started();
    key(&mut rt, Key::Right);
    space(&mut rt);
    key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    wait(&mut rt, 0.6);
    cmd_key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Confirm, "⌘↩ is Sync, not yes");
    space(&mut rt);
    assert_eq!(
        rt.state.view,
        AppView::Normal,
        "Space presses Cancel, the focused default"
    );
    assert_eq!(b.files_on("demo-walkman").len(), 9, "nothing deleted");
}

#[test]
fn shift_clicking_a_checkbox_selects_the_range() {
    let (mut rt, _) = started();
    click(&mut rt, "mac-row-1/check");
    let (x, y) = rt.find("mac-row-4/check").unwrap();
    rt.physical_input(PhysicalInput::Modifiers(Mods::SHIFT));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
    rt.frame(DT);
    let picked: Vec<usize> = (0..37).filter(|&i| rt.state.mac[i].selected).collect();
    assert_eq!(picked, [1, 2, 3, 4]);
}

#[test]
fn a_favourite_plugged_in_takes_over_from_another_drive() {
    let (mut rt, b) = started();
    let other = rt
        .state
        .drives
        .iter()
        .find(|d| d.id != "demo-walkman")
        .cloned()
        .unwrap();
    logic::toggle_favorite(&mut rt.state, "demo-walkman");
    logic::select_drive(&mut rt.state, other.clone());
    b.unplug("demo-walkman");
    wait(&mut rt, 5.0);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, other.id);
    b.plug("demo-walkman");
    wait(&mut rt, 2.5);
    assert_eq!(
        rt.state.current_drive.as_ref().unwrap().id,
        "demo-walkman",
        "the favourite is chosen when it's connected"
    );
}

#[test]
fn a_background_error_does_not_cover_the_users() {
    let (mut rt, _) = started();
    rt.state.fail(ErrorFrom::User, "3 files failed to copy");
    let generation = rt.state.drive_generation;
    let id = rt.state.current_drive.as_ref().unwrap().id.clone();
    logic::apply(
        &mut rt.state,
        Msg::DriveLoaded {
            drive_id: id,
            generation,
            result: Err("Could not read WALKMAN".into()),
        },
    );
    assert_eq!(rt.state.error, "3 files failed to copy");
}

#[test]
fn a_favourite_does_not_take_over_a_drive_the_user_chose_or_an_open_dialog() {
    let (mut rt, b) = started();
    logic::toggle_favorite(&mut rt.state, "demo-walkman");
    let other = rt
        .state
        .drives
        .iter()
        .position(|d| d.id != "demo-walkman")
        .unwrap();
    let other_id = rt.state.drives[other].id.clone();
    // Chosen from the drive menu: it stays.
    keys::choose_drive(&mut rt.state, other);
    b.unplug("demo-walkman");
    wait(&mut rt, 5.0);
    b.plug("demo-walkman");
    wait(&mut rt, 2.5);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, other_id);
    // Picked automatically, but with the delete dialog open: it stays too.
    rt.state.drive_picked = false;
    b.unplug("demo-walkman");
    wait(&mut rt, 5.0);
    assert!(
        !rt.state.drive_eps.is_empty(),
        "the other drive has episodes"
    );
    click(&mut rt, "drive-row-0");
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::Confirm);
    b.plug("demo-walkman");
    wait(&mut rt, 2.5);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, other_id);
    assert_eq!(rt.state.view, AppView::Confirm);
}

#[test]
fn an_unreadable_drive_says_so_and_sync_says_why_it_waits() {
    let (mut rt, _) = started();
    let generation = rt.state.drive_generation;
    let id = rt.state.current_drive.as_ref().unwrap().id.clone();
    logic::apply(
        &mut rt.state,
        Msg::DriveLoaded {
            drive_id: id,
            generation,
            result: Err("Input/output error".into()),
        },
    );
    space(&mut rt);
    assert!(
        rt.find("drive-error").is_some(),
        "the pane says it can't read it"
    );
    assert!(rt.find("retry-drive").is_some());
    cmd_key(&mut rt, Key::Enter);
    assert!(!rt.state.syncing());
    assert_eq!(
        rt.state.toast.as_ref().map(|t| t.message.as_str()),
        Some("Can’t read WALKMAN")
    );
    click(&mut rt, "retry-drive");
    assert!(rt.state.drive_error.is_none(), "reading it again worked");
    assert!(rt.find("drive-error").is_none());
}

#[test]
fn command_q_again_answers_stop_and_quit() {
    let (mut rt, _) = threaded(200);
    cmd(&mut rt, 'a');
    cmd_key(&mut rt, Key::Enter);
    until(&mut rt, "progress", |s| s.progress.bytes_transferred > 0);
    cmd(&mut rt, 'q');
    assert_eq!(rt.state.view, AppView::QuitConfirm);
    cmd_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.view, AppView::QuitConfirm, "⌘⌫ isn't quit");
    wait(&mut rt, 0.6);
    cmd(&mut rt, 'q');
    until(&mut rt, "the quit", |s| s.quit_requested);
}

/// Tabs until `target` has the focus.
fn tab_to(rt: &mut Runtime<State>, target: &str) {
    for _ in 0..20 {
        if focus(rt) == target {
            return;
        }
        key(rt, Key::Tab);
    }
    panic!("Tab never reached {target}");
}

#[test]
fn return_and_space_press_the_focused_button_in_the_delete_dialog() {
    for press_it in [|rt: &mut Runtime<State>| key(rt, Key::Enter), space] {
        let (mut rt, b) = started();
        key(&mut rt, Key::Right);
        space(&mut rt);
        key(&mut rt, Key::Backspace);
        assert_eq!(focus(&mut rt), "no", "Cancel is the default");
        press_it(&mut rt);
        assert_eq!(rt.state.view, AppView::Normal);
        assert_eq!(
            b.files_on("demo-walkman").len(),
            9,
            "Cancel deletes nothing"
        );
        assert_eq!(focus(&mut rt), "drive-rows", "the list has the focus back");

        key(&mut rt, Key::Backspace);
        key(&mut rt, Key::Tab);
        assert_eq!(focus(&mut rt), "yes");
        press_it(&mut rt);
        assert_eq!(rt.state.view, AppView::Normal);
        assert_eq!(b.files_on("demo-walkman").len(), 8, "Delete deletes");
    }
}

#[test]
fn return_presses_the_focused_button_in_the_quit_dialog() {
    let (mut rt, _) = threaded(200);
    cmd(&mut rt, 'a');
    cmd_key(&mut rt, Key::Enter);
    until(&mut rt, "progress", |s| s.progress.bytes_transferred > 0);
    cmd(&mut rt, 'q');
    assert_eq!(focus(&mut rt), "keep-syncing");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal);
    assert!(rt.state.syncing() && !rt.state.quit_when_idle);
    cmd(&mut rt, 'q');
    tab_to(&mut rt, "stop-and-quit");
    key(&mut rt, Key::Enter);
    until(&mut rt, "the quit", |s| s.quit_requested);
}

#[test]
fn return_presses_a_toolbar_button_and_arrows_go_back_to_the_list() {
    let (mut rt, _) = started();
    tab_to(&mut rt, "theme-button");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::ThemeSelection);
    assert_eq!(focus(&mut rt), keys::THEME_ITEMS);
    key(&mut rt, Key::Escape);
    assert_eq!(
        focus(&mut rt),
        "theme-button",
        "focus returns to the button"
    );
    key(&mut rt, Key::Down);
    assert_eq!(focus(&mut rt), "mac-rows");
    space(&mut rt);
    assert_eq!(rt.state.view, AppView::Normal, "Space is the row's now");
    assert!(rt.state.mac[1].selected);
}

#[test]
fn menus_open_on_their_list_and_tab_reaches_their_buttons() {
    let (mut rt, _) = started();
    cmd(&mut rt, 'd');
    assert_eq!(focus(&mut rt), keys::DRIVE_ITEMS);
    key(&mut rt, Key::Tab);
    assert_eq!(focus(&mut rt), "fav");
    let first = rt.state.drives[0].clone();
    let was = rt.state.is_favorite(&first);
    key(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.is_favorite(&first),
        !was,
        "Return presses the star"
    );
    assert_eq!(rt.state.view, AppView::DriveSelection, "and picks no drive");
    key(&mut rt, Key::Down);
    assert_eq!(focus(&mut rt), keys::DRIVE_ITEMS);
    let picked = rt.state.drives[rt.state.drive_menu_index].id.clone();
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal);
    assert_eq!(rt.state.current_drive.as_ref().unwrap().id, picked);

    cmd(&mut rt, 'l');
    assert_eq!(focus(&mut rt), keys::DEBUG_ITEMS);
    tab_to(&mut rt, "close-log");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.view, AppView::Normal);
}
