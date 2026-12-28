//! The keyboard and pointer model, as a Mac list app has it: arrows, Space, Tab, Escape and
//! Return navigate; actions take ⌘ chords (`command`), which the menu bar shows; typing a
//! letter starts a search. Buttons, menu items and rows call the same functions, so every way of
//! doing a thing does the same thing.

use rune::{Key, KeyEvent, QuitResponse, Tx};

use crate::logic;
use crate::state::{AppView, Level, Pane, State};
use crate::theme::THEMES;

/// Seconds between two refreshes: refresh is debounced.
const REFRESH_DEBOUNCE: f64 = 1.0;

/// Seconds after the delete or quit dialog opens before its confirm chord counts, so the ⌘⌫
/// that opened it can't also answer it (held down, or pressed twice by accident).
const CONFIRM_GRACE: f64 = 0.5;

/// The search field's key.
pub const SEARCH: &str = "search-field";

/// The lists in the drive menu, the theme menu and the activity log.
pub const DRIVE_ITEMS: &str = "drive-items";
pub const THEME_ITEMS: &str = "theme-items";
pub const DEBUG_ITEMS: &str = "debug-items";

/// A key event's name ("up", "space", "escape", "pageup", ...), or None for keys the app
/// ignores. Text keys are not named: they start a search.
pub fn key_name(ev: &KeyEvent) -> Option<String> {
    let name = match &ev.key {
        Key::Up => "up".into(),
        Key::Down => "down".into(),
        Key::Left => "left".into(),
        Key::Right => "right".into(),
        Key::Tab => "tab".into(),
        Key::Escape => "escape".into(),
        Key::Enter => "return".into(),
        Key::PageUp => "pageup".into(),
        Key::PageDown => "pagedown".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::Backspace | Key::Delete => "delete".into(),
        Key::Function(n) => format!("f{n}"),
        Key::Text(t) if t == " " => "space".into(),
        _ => return None,
    };
    Some(name)
}

/// The label the debug header shows for the last key ("Cmd+r", "Shift+down").
fn key_label(name: &str, ev: &KeyEvent) -> String {
    let mut label = name.to_string();
    if ev.mods.cmd {
        label = format!("Cmd+{label}");
    }
    if ev.mods.ctrl {
        label = format!("Ctrl+{label}");
    }
    if ev.mods.shift {
        label = format!("Shift+{label}");
    }
    label
}

/// A ⌘ chord's key, or None when ⌘ isn't held.
fn command_char(ev: &KeyEvent) -> Option<String> {
    if !ev.mods.cmd || ev.mods.ctrl {
        return None;
    }
    match &ev.key {
        Key::Command(c) if ev.mods.shift && c.eq_ignore_ascii_case(&'a') => Some("shift-a".into()),
        Key::Command(c) => Some(c.to_lowercase().to_string()),
        Key::Text(t) => Some(t.to_lowercase()),
        Key::Backspace | Key::Delete => Some("delete".into()),
        Key::Enter => Some("return".into()),
        Key::Up => Some("up".into()),
        Key::Down => Some("down".into()),
        _ => None,
    }
}

/// Printable text typed with no modifier but Shift: it goes to the search field.
fn typed_text(ev: &KeyEvent) -> Option<&str> {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return None;
    }
    match &ev.key {
        Key::Text(t) if t != " " && t.chars().all(|c| !c.is_control()) => Some(t),
        _ => None,
    }
}

/// `AppSpec::on_key`.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(c) = command_char(ev) {
        s.last_key = Some(format!("Cmd+{c}"));
        return command(s, &c, tx);
    }
    if let Some(text) = typed_text(ev) {
        s.last_key = Some(text.to_string());
        if s.view != AppView::Normal {
            return false;
        }
        type_to_search(s, text, tx);
        return true;
    }
    let Some(name) = key_name(ev) else {
        return false;
    };
    s.last_key = Some(key_label(&name, ev));
    if ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    if ev.mods.shift && s.view == AppView::Normal && matches!(name.as_str(), "up" | "down") {
        s.keyboard_nav = true;
        extend_selection(s, if name == "up" { -1 } else { 1 });
        focus_list(s, tx);
        reveal(s, tx);
        return true;
    }
    act(s, &name, tx)
}

/// A letter typed over the lists starts a search with it, as Finder's type-select and the
/// Music app's search do.
fn type_to_search(s: &mut State, text: &str, tx: &mut Tx) {
    let end = s.search.text.len();
    s.search.set_caret(end);
    s.search.insert(text);
    tx.focus(SEARCH, true);
}

/// A ⌘ chord, from the keyboard or a menu item. Returns whether it meant anything.
pub fn command(s: &mut State, c: &str, tx: &mut Tx) -> bool {
    let before = s.view;
    let fresh = !tx.key_repeat() && tx.clock() - s.confirm_at >= CONFIRM_GRACE;
    match (s.view, c) {
        (AppView::QuitConfirm, "q") if !fresh => {}
        // ⌘Q again answers "Stop and Quit".
        (AppView::QuitConfirm, "q") => stop_and_quit(s),
        (_, "q") => quit(s, tx),
        (AppView::Normal, ".") => logic::cancel_sync(s),
        // ⌘. is Escape over a menu or dialog, as in any Mac app.
        (_, ".") => {
            act(s, "escape", tx);
        }
        (AppView::Normal | AppView::ThemeSelection, ",") => open_themes(s),
        (AppView::Normal | AppView::Debug, "l") => toggle_debug(s),
        // Too soon after the dialog opened: swallowed, so it stays open.
        // Only ⌘⌫ answers yes: ⌘↩ is Sync everywhere else, too easy to press here by habit.
        (AppView::Confirm, "delete") if !fresh => {}
        (AppView::Confirm, "delete") => logic::delete_selected(s),
        (AppView::DriveSelection, "r") => logic::scan_for_drives(s),
        (AppView::Normal, "a") => select_all(s, s.focused),
        (AppView::Normal, "shift-a") => clear_selection(s, s.focused),
        (AppView::Normal, "f") => tx.focus(SEARCH, true),
        (AppView::Normal, "r") => refresh(s, tx),
        (AppView::Normal, "e") => logic::eject(s),
        (AppView::Normal, "d") => open_drives(s),
        (AppView::Normal, "return") => logic::sync_selected(s),
        (AppView::Normal, "delete") => logic::ask_delete(s),
        (AppView::Normal, "up") => nav(s, isize::MIN / 2),
        (AppView::Normal, "down") => nav(s, isize::MAX / 2),
        _ => return false,
    }
    note_dialog(s, before, tx);
    // Only a cursor move scrolls; a command leaves the list where the user scrolled it.
    if matches!(c, "up" | "down") || s.view != AppView::Normal {
        reveal(s, tx);
    }
    true
}

/// Notes when a confirm dialog has just opened (see `CONFIRM_GRACE`).
pub fn note_dialog(s: &mut State, before: AppView, tx: &Tx) {
    if s.view != before && matches!(s.view, AppView::Confirm | AppView::QuitConfirm) {
        s.confirm_at = tx.clock();
    }
}

/// The list element of `pane`, which takes keyboard focus (Tab) and names its cursor row to
/// VoiceOver.
pub fn list_key(pane: Pane) -> &'static str {
    match pane {
        Pane::Mac => "mac-rows",
        Pane::Drive => "drive-rows",
    }
}

/// ⌘Q. Quitting mid-sync asks first: a half-copied episode is cleaned up only by a cancel.
pub fn quit(s: &mut State, tx: &mut Tx) {
    if quit_request(s, tx) == QuitResponse::Quit {
        tx.quit();
    }
}

/// `App::on_quit_request`: the Dock's Quit, the app menu's, or closing the window.
pub fn quit_request(s: &mut State, tx: &mut Tx) -> QuitResponse {
    if s.quit_when_idle {
        // Asked again while waiting to quit (a stuck copy, a slow delete): quit now.
        s.quit_requested = true;
        QuitResponse::Quit
    } else if s.syncing() {
        ask_quit(s, tx);
        QuitResponse::Defer
    } else if s.busy() {
        // A delete or eject is short and can't be stopped partway: quit once it's done.
        s.quit_when_idle = true;
        let what = if s.deleting { "delete" } else { "eject" };
        s.notify(
            format!("Castoff will quit when the {what} finishes"),
            Level::Info,
            None,
        );
        QuitResponse::Defer
    } else {
        s.quit_requested = true;
        QuitResponse::Quit
    }
}

fn ask_quit(s: &mut State, tx: &Tx) {
    if s.quit_when_idle {
        return;
    }
    if s.view == AppView::ThemeSelection {
        s.theme = s.saved_theme.clone();
    }
    let before = s.view;
    s.view = AppView::QuitConfirm;
    note_dialog(s, before, tx);
}

/// "Stop and Quit": cancels the sync, then quits once it has cleaned up (`logic::poll`).
pub fn stop_and_quit(s: &mut State) {
    s.view = AppView::Normal;
    logic::cancel_sync(s);
    s.quit_when_idle = true;
}

pub fn row_key(pane: Pane, i: usize) -> String {
    match pane {
        Pane::Mac => format!("mac-row-{i}"),
        Pane::Drive => format!("drive-row-{i}"),
    }
}

pub fn reveal(s: &State, tx: &mut Tx) {
    match s.view {
        AppView::Normal => tx.scroll_into_view(row_key(s.focused, s.index(s.focused))),
        AppView::DriveSelection => {
            tx.scroll_into_view(format!("drive-item-{}", s.drive_menu_index))
        }
        AppView::ThemeSelection => {
            tx.scroll_into_view(format!("theme-item-{}", s.theme_menu_index))
        }
        AppView::Debug => tx.scroll_into_view(format!("debug-item-{}", s.debug_menu_index)),
        AppView::Confirm | AppView::QuitConfirm => {}
    }
}

/// Handles a named key for the current view; returns whether it meant anything.
pub fn act(s: &mut State, key: &str, tx: &mut Tx) -> bool {
    let before = s.view;
    let handled = match s.view {
        AppView::Normal => normal(s, key, tx),
        AppView::ThemeSelection => theme_selection(s, key),
        AppView::DriveSelection => drive_selection(s, key),
        AppView::Debug => debug(s, key, tx),
        // Return presses the focused button before it gets here, and the safe answer opens with
        // the focus. With neither button focused, Return takes the safe answer too.
        AppView::Confirm | AppView::QuitConfirm => match key {
            "return" | "escape" => {
                close_overlay(s);
                true
            }
            _ => false,
        },
    };
    if handled {
        if s.view == before && matches!(key, "up" | "down" | "pageup" | "pagedown" | "home" | "end")
        {
            focus_list(s, tx);
        }
        note_dialog(s, before, tx);
        reveal(s, tx);
    }
    handled
}

/// Moving a list's cursor takes the focus off a button (reached with Tab) to that list, so
/// Space and Return then act on the row and not the button.
fn focus_list(s: &State, tx: &mut Tx) {
    let list = match s.view {
        AppView::Normal => list_key(s.focused),
        AppView::DriveSelection => DRIVE_ITEMS,
        AppView::ThemeSelection => THEME_ITEMS,
        AppView::Debug => DEBUG_ITEMS,
        AppView::Confirm | AppView::QuitConfirm => return,
    };
    if tx.focused().is_some_and(|at| at != list) {
        tx.focus(list, true);
    }
}

/// Closes whatever is open over the window, as Escape does.
pub fn close_overlay(s: &mut State) {
    if s.view == AppView::ThemeSelection {
        s.theme = s.saved_theme.clone();
    }
    s.view = AppView::Normal;
}

/// Moves the focused pane's cursor `delta` rows through the rows on screen.
pub fn move_cursor(s: &mut State, delta: isize) {
    let pane = s.focused;
    let visible = s.visible(pane);
    if visible.is_empty() {
        return;
    }
    let at = visible.iter().position(|&i| i == s.index(pane));
    let next = match at {
        Some(p) => (p as isize)
            .saturating_add(delta)
            .clamp(0, visible.len() as isize - 1) as usize,
        None => 0,
    };
    s.set_index(pane, visible[next]);
    *s.anchor_mut(pane) = Some(visible[next]);
}

/// A keyboard move: it also shows the cursor ring.
fn nav(s: &mut State, delta: isize) {
    s.keyboard_nav = true;
    move_cursor(s, delta);
}

/// Shift+↑/↓: grows or shrinks the range from the anchor to the cursor, as AppKit lists do.
fn extend_selection(s: &mut State, delta: isize) {
    let pane = s.focused;
    let from = s.index(pane);
    let anchor = s.anchor_mut(pane).unwrap_or(from);
    move_cursor(s, delta);
    let to = s.index(pane);
    *s.anchor_mut(pane) = Some(anchor);
    let visible = s.visible(pane);
    let at = |i: usize| visible.iter().position(|&v| v == i);
    if let (Some(a), Some(f), Some(t)) = (at(anchor), at(from), at(to)) {
        // Rows the range covered before and doesn't now are let go.
        let (old_lo, old_hi) = (a.min(f), a.max(f));
        let (new_lo, new_hi) = (a.min(t), a.max(t));
        let list = s.list_mut(pane);
        for p in old_lo..=old_hi {
            if p < new_lo || p > new_hi {
                list[visible[p]].selected = false;
            }
        }
    }
    select_range(s, pane, anchor, to);
}

pub fn refresh(s: &mut State, tx: &mut Tx) {
    let now = tx.clock();
    if now - s.last_refresh >= REFRESH_DEBOUNCE {
        s.last_refresh = now;
        logic::refresh(s);
    }
}

fn normal(s: &mut State, key: &str, tx: &mut Tx) -> bool {
    let pane = s.focused;
    let page = s.page_rows.max(1) as isize;
    match key {
        "f1" => open_debug(s),
        "up" => nav(s, -1),
        "down" => nav(s, 1),
        "pageup" => nav(s, -page),
        "pagedown" => nav(s, page),
        "home" => nav(s, isize::MIN / 2),
        "end" => nav(s, isize::MAX / 2),
        "left" => focus_pane(s, Pane::Mac, tx),
        "right" => focus_pane(s, Pane::Drive, tx),
        "space" => {
            s.keyboard_nav = true;
            toggle_selection(s, pane, s.index(pane));
        }
        "return" if pane == Pane::Mac => logic::sync_selected(s),
        "delete" if pane == Pane::Drive => logic::ask_delete(s),
        // Clears the search; the picks stay (Deselect All, ⌘⇧A, lets them go).
        "escape" if !s.search.text.is_empty() => clear_search(s),
        "escape" if s.toast.is_some() => s.toast = None,
        _ => return false,
    }
    true
}

fn focus_pane(s: &mut State, pane: Pane, tx: &mut Tx) {
    s.focused = pane;
    s.keyboard_nav = true;
    tx.focus(list_key(pane), true);
}

pub fn clear_search(s: &mut State) {
    s.search = rune::TextEdit::default();
}

/// Keys typed in the search field that belong to the lists: arrows move the cursor, Escape
/// clears the field (then leaves it), Return leaves it for the list; Tab moves on as usual.
pub fn search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let page = s.page_rows.max(1) as isize;
    match &ev.key {
        Key::Escape => {
            if s.search.text.is_empty() {
                tx.blur();
            } else {
                clear_search(s);
            }
        }
        Key::Up => nav(s, -1),
        Key::Down => nav(s, 1),
        Key::PageUp => nav(s, -page),
        Key::PageDown => nav(s, page),
        Key::Enter => {
            s.keyboard_nav = true;
            tx.focus(list_key(s.focused), true);
        }
        _ => return false,
    }
    reveal(s, tx);
    true
}

pub fn open_drives(s: &mut State) {
    if s.view != AppView::Normal || s.busy() {
        return;
    }
    s.drive_menu_index = s
        .current_drive
        .as_ref()
        .and_then(|c| s.drives.iter().position(|d| d.id == c.id))
        .unwrap_or(0);
    s.view = AppView::DriveSelection;
    logic::scan_for_drives(s);
}

pub fn open_themes(s: &mut State) {
    if !matches!(s.view, AppView::Normal | AppView::ThemeSelection) {
        return;
    }
    s.theme_menu_index = THEMES
        .iter()
        .position(|(n, _)| *n == s.saved_theme)
        .unwrap_or(0);
    s.view = AppView::ThemeSelection;
    s.reveal_pending = true;
}

pub fn open_debug(s: &mut State) {
    if s.view != AppView::Normal {
        return;
    }
    s.debug_menu_index = s.debug_messages.len().saturating_sub(1);
    s.view = AppView::Debug;
    s.reveal_pending = true;
}

fn toggle_debug(s: &mut State) {
    if s.view == AppView::Debug {
        s.view = AppView::Normal;
    } else {
        open_debug(s);
    }
}

pub fn toggle_selection(s: &mut State, pane: Pane, i: usize) {
    if let Some(e) = s.list_mut(pane).get_mut(i) {
        e.selected = !e.selected;
    }
    *s.anchor_mut(pane) = Some(i);
}

/// Selects every row on screen, or clears them when they all are.
pub fn toggle_all(s: &mut State, pane: Pane) {
    let visible = s.visible(pane);
    let list = s.list_mut(pane);
    let all = visible.iter().all(|&i| list[i].selected);
    for &i in &visible {
        list[i].selected = !all;
    }
}

pub fn select_all(s: &mut State, pane: Pane) {
    let visible = s.visible(pane);
    let list = s.list_mut(pane);
    for &i in &visible {
        list[i].selected = true;
    }
}

/// Selects every library episode on screen that isn't on the drive yet.
pub fn select_new(s: &mut State) {
    if s.current_drive.is_none() {
        return;
    }
    let visible = s.visible(Pane::Mac);
    for &i in &visible {
        if !s.mac[i].on_drive {
            s.mac[i].selected = true;
        }
    }
    s.focused = Pane::Mac;
}

pub fn clear_selection(s: &mut State, pane: Pane) {
    for e in s.list_mut(pane).iter_mut() {
        e.selected = false;
    }
    *s.anchor_mut(pane) = None;
}

/// Selects the rows on screen between full-list indices `a` and `b`, inclusive.
fn select_range(s: &mut State, pane: Pane, a: usize, b: usize) {
    let visible = s.visible(pane);
    let (Some(pa), Some(pb)) = (
        visible.iter().position(|&i| i == a),
        visible.iter().position(|&i| i == b),
    ) else {
        return;
    };
    let list = s.list_mut(pane);
    for &i in &visible[pa.min(pb)..=pa.max(pb)] {
        list[i].selected = true;
    }
}

/// A click on an episode row: it takes the cursor and toggles its selection.
pub fn click_row(s: &mut State, pane: Pane, i: usize) {
    if s.view != AppView::Normal {
        return;
    }
    s.keyboard_nav = false;
    s.focused = pane;
    s.set_index(pane, i);
    toggle_selection(s, pane, i);
}

/// A shift-click: selects from the last clicked row to this one (or from the cursor, or the
/// top, when that row is filtered away).
pub fn shift_click_row(s: &mut State, pane: Pane, i: usize) {
    if s.view != AppView::Normal {
        return;
    }
    s.keyboard_nav = false;
    s.focused = pane;
    let visible = s.visible(pane);
    let anchor = [*s.anchor_mut(pane), Some(s.index(pane))]
        .into_iter()
        .flatten()
        .find(|a| visible.contains(a))
        .or(visible.first().copied())
        .unwrap_or(i);
    s.set_index(pane, i);
    select_range(s, pane, anchor, i);
    *s.anchor_mut(pane) = Some(anchor);
}

/// A right-click moves the cursor to the row; the checked rows stay as they are (in a checklist
/// they are the user's work, and the menu names which it acts on).
pub fn context_row(s: &mut State, pane: Pane, i: usize) {
    s.keyboard_nav = false;
    s.focused = pane;
    s.set_index(pane, i);
}

/// Selects every episode of `show` on screen.
pub fn select_show(s: &mut State, pane: Pane, show: &str) {
    let visible = s.visible(pane);
    let list = s.list_mut(pane);
    for &i in &visible {
        if list[i].show_name == show {
            list[i].selected = true;
        }
    }
}

fn theme_selection(s: &mut State, key: &str) -> bool {
    match key {
        "escape" => {
            close_overlay(s);
            return true;
        }
        "up" => s.theme_menu_index = s.theme_menu_index.saturating_sub(1),
        "down" => s.theme_menu_index = (s.theme_menu_index + 1).min(THEMES.len() - 1),
        "home" => s.theme_menu_index = 0,
        "end" => s.theme_menu_index = THEMES.len() - 1,
        "return" | "space" => {
            choose_theme(s, s.theme_menu_index);
            return true;
        }
        _ => return false,
    }
    s.theme = THEMES[s.theme_menu_index].0.to_string();
    true
}

pub fn choose_theme(s: &mut State, i: usize) {
    let name = THEMES[i].0;
    logic::save_theme(s, name);
    s.view = AppView::Normal;
}

pub fn choose_drive(s: &mut State, i: usize) {
    if let Some(drive) = s.drives.get(i).cloned() {
        s.view = AppView::Normal;
        logic::select_drive(s, drive);
        s.drive_picked = true;
    }
}

fn drive_selection(s: &mut State, key: &str) -> bool {
    match key {
        "escape" => s.view = AppView::Normal,
        "up" => s.drive_menu_index = s.drive_menu_index.saturating_sub(1),
        "down" => {
            s.drive_menu_index = (s.drive_menu_index + 1).min(s.drives.len().saturating_sub(1))
        }
        "return" | "space" => choose_drive(s, s.drive_menu_index),
        _ => return false,
    }
    true
}

fn debug(s: &mut State, key: &str, tx: &mut Tx) -> bool {
    match key {
        "escape" => s.view = AppView::Normal,
        "up" => s.debug_menu_index = s.debug_menu_index.saturating_sub(1),
        "down" => {
            s.debug_menu_index =
                (s.debug_menu_index + 1).min(s.debug_messages.len().saturating_sub(1))
        }
        "home" => s.debug_menu_index = 0,
        "end" => s.debug_menu_index = s.debug_messages.len().saturating_sub(1),
        "return" => copy_log_line(s, s.debug_menu_index, tx),
        _ => return false,
    }
    true
}

pub fn copy_log_line(s: &mut State, i: usize, tx: &mut Tx) {
    if let Some(m) = s.debug_messages.get(i) {
        tx.copy(m.message.clone());
        s.notify("Copied the line to the clipboard", Level::Success, None);
    }
}

pub fn copy_log(s: &mut State, tx: &mut Tx) {
    let text = s
        .debug_messages
        .iter()
        .map(|m| {
            format!(
                "[{}] {:?}: {}",
                crate::view::format_timestamp(m.timestamp),
                m.level,
                m.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    tx.copy(text);
    s.notify("Copied the log to the clipboard", Level::Success, None);
}
