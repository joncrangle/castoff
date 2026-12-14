//! The keyboard and pointer model. Keys become names ("j", "space", "escape", "pageup", ...)
//! and `act` handles a name for the current view; ⌘ chords go to `command`. Buttons, menu items
//! and rows call the same functions, so every way of doing a thing does the same thing.

use rune::{Key, KeyEvent, Tx};

use crate::logic;
use crate::state::{AppView, Level, Pane, State};
use crate::theme::THEMES;

/// Seconds between two refreshes: refresh is debounced.
const REFRESH_DEBOUNCE: f64 = 1.0;

/// The search field's key.
pub const SEARCH: &str = "search-field";

/// A key event's name and whether Control was held, or None for keys the app ignores.
pub fn key_name(ev: &KeyEvent) -> Option<(String, bool)> {
    let ctrl = ev.mods.ctrl;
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
        Key::Text(t) => {
            let mut chars = t.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            // A Control chord can arrive as its control character (Ctrl+T is U+0014).
            if (c as u32) >= 1 && (c as u32) <= 26 {
                return Some((((b'a' + c as u8 - 1) as char).to_string(), true));
            }
            c.to_lowercase().to_string()
        }
        // Off macOS a Control chord arrives as a command key.
        Key::Command(c) if ctrl => c.to_string(),
        _ => return None,
    };
    Some((name, ctrl))
}

/// The label the debug header shows for the last key ("Ctrl+t", "Cmd+r").
fn key_label(name: &str, ev: &KeyEvent) -> String {
    let mut label = name.to_string();
    if ev.mods.cmd && !ev.mods.ctrl {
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

/// A ⌘ chord's letter, or None when ⌘ isn't held (or Control is: that's a Control chord).
fn command_char(ev: &KeyEvent) -> Option<String> {
    if !ev.mods.cmd || ev.mods.ctrl {
        return None;
    }
    match &ev.key {
        Key::Command(c) => Some(c.to_lowercase().to_string()),
        Key::Text(t) => Some(t.to_lowercase()),
        Key::Backspace | Key::Delete => Some("delete".into()),
        Key::Enter => Some("return".into()),
        Key::Up => Some("up".into()),
        Key::Down => Some("down".into()),
        _ => None,
    }
}

/// `AppSpec::on_key`.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(c) = command_char(ev) {
        s.last_key = Some(format!("Cmd+{c}"));
        return command(s, &c, tx);
    }
    let Some((mut name, mut ctrl)) = key_name(ev) else {
        return false;
    };
    // Ctrl+U and Ctrl+D page.
    if ctrl && name == "u" {
        name = "pageup".into();
        ctrl = false;
    } else if ctrl && name == "d" {
        name = "pagedown".into();
        ctrl = false;
    }
    s.last_key = Some(key_label(&name, ev));
    if ev.mods.shift && s.view == AppView::Normal && matches!(name.as_str(), "up" | "down") {
        extend_selection(s, if name == "up" { -1 } else { 1 });
        reveal(s, tx);
        return true;
    }
    act(s, &name, ctrl, tx);
    true
}

/// A ⌘ chord, from the keyboard or a menu item. Returns whether it meant anything.
pub fn command(s: &mut State, c: &str, tx: &mut Tx) -> bool {
    match c {
        "q" => quit(s, tx),
        "." => logic::cancel_sync(s),
        "," => open_themes(s),
        "l" => open_debug(s),
        _ if s.view != AppView::Normal => return false,
        "a" => select_all(s, s.focused),
        "f" => tx.focus(SEARCH, true),
        "r" => refresh(s, tx),
        "e" => logic::eject(s),
        "d" => open_drives(s),
        "return" => logic::sync_selected(s),
        "delete" => logic::ask_delete(s),
        "up" => move_cursor(s, isize::MIN / 2),
        "down" => move_cursor(s, isize::MAX / 2),
        _ => return false,
    }
    reveal(s, tx);
    true
}

pub fn quit(s: &mut State, tx: &mut Tx) {
    s.quit_requested = true;
    logic::cancel_sync(s);
    tx.quit();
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
        AppView::Confirm => {}
    }
}

/// Handles a key name for the current view.
pub fn act(s: &mut State, key: &str, ctrl: bool, tx: &mut Tx) {
    match s.view {
        AppView::ThemeSelection => theme_selection(s, key),
        AppView::Normal => normal(s, key, ctrl, tx),
        AppView::DriveSelection => drive_selection(s, key, ctrl),
        AppView::Confirm => match key {
            "return" | "y" => logic::delete_selected(s),
            "escape" | "n" => s.view = AppView::Normal,
            _ => {}
        },
        AppView::Debug => debug(s, key, tx),
    }
    reveal(s, tx);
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

/// Shift+↑/↓: moves the cursor and selects every row it passes.
fn extend_selection(s: &mut State, delta: isize) {
    let pane = s.focused;
    let from = s.index(pane);
    let anchor = s.anchor_mut(pane).unwrap_or(from);
    if let Some(e) = s.list_mut(pane).get_mut(from) {
        e.selected = true;
    }
    move_cursor(s, delta);
    *s.anchor_mut(pane) = Some(anchor);
    select_range(s, pane, anchor, s.index(pane));
}

fn refresh(s: &mut State, tx: &mut Tx) {
    let now = tx.clock();
    if now - s.last_refresh >= REFRESH_DEBOUNCE {
        s.last_refresh = now;
        logic::refresh(s);
    }
}

fn normal(s: &mut State, key: &str, ctrl: bool, tx: &mut Tx) {
    if ctrl {
        match key {
            "t" => open_themes(s),
            "c" => quit(s, tx),
            _ => {}
        }
        return;
    }
    let pane = s.focused;
    match key {
        "f1" => open_debug(s),
        "x" if s.debug_enabled => open_debug(s),
        "up" | "k" => move_cursor(s, -1),
        "down" | "j" => move_cursor(s, 1),
        "pageup" => move_cursor(s, -(s.page_rows.max(1) as isize)),
        "pagedown" => move_cursor(s, s.page_rows.max(1) as isize),
        "home" => move_cursor(s, isize::MIN / 2),
        "end" => move_cursor(s, isize::MAX / 2),
        "left" | "h" => s.focused = Pane::Mac,
        "right" | "l" => s.focused = Pane::Drive,
        "tab" => {
            s.focused = if pane == Pane::Mac {
                Pane::Drive
            } else {
                Pane::Mac
            }
        }
        "/" => tx.focus(SEARCH, true),
        "f" => open_drives(s),
        "r" => refresh(s, tx),
        "e" => logic::eject(s),
        "s" => logic::sync_selected(s),
        "return" if pane == Pane::Mac => logic::sync_selected(s),
        "d" | "delete" => logic::ask_delete(s),
        "space" => toggle_selection(s, pane, s.index(pane)),
        "a" => toggle_all(s, pane),
        "escape" => {
            if s.syncing() {
                logic::cancel_sync(s);
            } else if !s.search.text.is_empty() {
                clear_search(s);
            } else {
                clear_selection(s, pane);
            }
        }
        _ => {}
    }
}

pub fn clear_search(s: &mut State) {
    s.search = rune::TextEdit::default();
}

/// Keys typed in the search field that belong to the lists: arrows move the cursor, Escape
/// clears the field (then leaves it), Return and Tab leave it for the list.
pub fn search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Escape => {
            if s.search.text.is_empty() {
                tx.blur();
            } else {
                clear_search(s);
            }
        }
        Key::Up => move_cursor(s, -1),
        Key::Down => move_cursor(s, 1),
        Key::PageUp => move_cursor(s, -(s.page_rows.max(1) as isize)),
        Key::PageDown => move_cursor(s, s.page_rows.max(1) as isize),
        Key::Enter | Key::Tab => tx.blur(),
        _ => return false,
    }
    reveal(s, tx);
    true
}

pub fn open_drives(s: &mut State) {
    if s.view != AppView::Normal || s.syncing() {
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
    s.focused = pane;
    s.set_index(pane, i);
    toggle_selection(s, pane, i);
}

/// A shift-click: selects from the last clicked row to this one.
pub fn shift_click_row(s: &mut State, pane: Pane, i: usize) {
    if s.view != AppView::Normal {
        return;
    }
    s.focused = pane;
    let anchor = s.anchor_mut(pane).unwrap_or(s.index(pane));
    s.set_index(pane, i);
    select_range(s, pane, anchor, i);
}

/// Selects every library episode of `show` on screen.
pub fn select_show(s: &mut State, pane: Pane, show: &str) {
    let visible = s.visible(pane);
    let list = s.list_mut(pane);
    for &i in &visible {
        if list[i].show_name == show {
            list[i].selected = true;
        }
    }
}

fn theme_selection(s: &mut State, key: &str) {
    match key {
        "escape" => {
            s.theme = s.saved_theme.clone();
            s.view = AppView::Normal;
            return;
        }
        "up" | "k" => s.theme_menu_index = s.theme_menu_index.saturating_sub(1),
        "down" | "j" => s.theme_menu_index = (s.theme_menu_index + 1).min(THEMES.len() - 1),
        "home" => s.theme_menu_index = 0,
        "end" => s.theme_menu_index = THEMES.len() - 1,
        "return" | "space" => {
            choose_theme(s, s.theme_menu_index);
            return;
        }
        _ => {}
    }
    s.theme = THEMES[s.theme_menu_index].0.to_string();
}

pub fn choose_theme(s: &mut State, i: usize) {
    let name = THEMES[i].0;
    logic::save_theme(s, name);
    s.view = AppView::Normal;
}

/// The pointer resting on a theme previews it, as the keyboard does.
pub fn preview_theme(s: &mut State, i: usize) {
    if s.view == AppView::ThemeSelection && s.theme_menu_index != i {
        s.theme_menu_index = i;
        s.theme = THEMES[i].0.to_string();
    }
}

pub fn choose_drive(s: &mut State, i: usize) {
    if let Some(drive) = s.drives.get(i).cloned() {
        s.view = AppView::Normal;
        if !s.syncing() {
            logic::select_drive(s, drive);
        }
    }
}

fn drive_selection(s: &mut State, key: &str, ctrl: bool) {
    match key {
        "escape" => s.view = AppView::Normal,
        "up" | "k" => s.drive_menu_index = s.drive_menu_index.saturating_sub(1),
        "down" | "j" => {
            s.drive_menu_index = (s.drive_menu_index + 1).min(s.drives.len().saturating_sub(1))
        }
        "return" | "space" => choose_drive(s, s.drive_menu_index),
        "r" => logic::scan_for_drives(s),
        "f" if ctrl => {
            if let Some(drive) = s.drives.get(s.drive_menu_index) {
                let id = drive.id.clone();
                logic::toggle_favorite(s, &id);
            }
        }
        _ => {}
    }
}

fn debug(s: &mut State, key: &str, tx: &mut Tx) {
    match key {
        "escape" => s.view = AppView::Normal,
        "up" | "k" => s.debug_menu_index = s.debug_menu_index.saturating_sub(1),
        "down" | "j" => {
            s.debug_menu_index =
                (s.debug_menu_index + 1).min(s.debug_messages.len().saturating_sub(1))
        }
        "return" => copy_log_line(s, s.debug_menu_index, tx),
        _ => {}
    }
}

pub fn copy_log_line(s: &mut State, i: usize, tx: &mut Tx) {
    if let Some(m) = s.debug_messages.get(i) {
        tx.copy(m.message.clone());
        s.log("Copied to clipboard", Level::Info);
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
    s.log("Copied the log to the clipboard", Level::Info);
}
