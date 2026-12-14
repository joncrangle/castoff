//! The menu bar. Every item runs the same function as its ⌘ chord, button or row menu. Items are
//! enabled only when they would do something, and View ▸ Hide Synced shows its check: `sync`
//! rebuilds the bar whenever that changes.

use std::cell::RefCell;

use rune::{App, AppHandle, MenuItem, Tx};

use crate::keys;
use crate::logic;
use crate::state::{AppView, Pane, State};

thread_local! {
    /// The running app's handle (none in tests and headless runs) and the item states it shows.
    static BAR: RefCell<(Option<AppHandle<State>>, Vec<bool>)> = const { RefCell::new((None, Vec::new())) };
}

/// A menu item, in `menu` (or the app menu when empty). Its key equivalent reaches the window first (`keys_first`), so ⌘A and ⌘⌫ still
/// edit the search field while it has focus, and dialogs take ⌘⌫ and ⌘↩ themselves.
fn item(
    title: &str,
    menu: &str,
    shortcut: Option<&str>,
    enabled: bool,
    action: fn(&mut State, &mut Tx),
) -> MenuItem<State> {
    let mut item = MenuItem::new(title, action);
    // No menu: the app menu, where Settings-like items go.
    if !menu.is_empty() {
        item = item.menu(menu);
    }
    let mut item = item.id(title).keys_first().enabled(enabled);
    if let Some(sc) = shortcut {
        item = item.key_equivalent(sc.parse().expect("a valid shortcut"));
    }
    item
}

fn chord(s: &mut State, tx: &mut Tx, c: &str) {
    keys::command(s, c, tx);
}

/// What each item's enabled (and checked) state is now, in `items` order.
fn states(s: &State) -> Vec<bool> {
    let normal = s.view == AppView::Normal;
    let new = s.current_drive.is_some()
        && s.visible(Pane::Mac)
            .iter()
            .any(|&i| !s.mac[i].on_drive && !s.mac[i].selected);
    let drive_selected = s.drive_eps.iter().any(|e| e.selected);
    let can_sync = s.can_change_drive() && s.to_copy().next().is_some() && s.shortfall().is_none();
    let favourite = s
        .current_drive
        .as_ref()
        .is_some_and(|d| s.is_favorite(&d.id));
    vec![
        normal,                                                       // Find…
        normal && s.list(s.focused).iter().any(|e| e.selected),       // Deselect All
        normal && new && !s.loading_drive && s.drive_error.is_none(), // Select New Episodes
        normal && can_sync,                                           // Sync Selected
        normal && s.can_change_drive() && drive_selected,             // Delete Selected…
        normal && !s.busy(),                                          // Refresh
        normal && !s.busy(),                                          // Choose Drive…
        normal && s.current_drive.is_some() && !s.busy(),             // Eject
        s.syncing(),                                                  // Cancel Sync
        s.hide_synced || s.mac.iter().any(|e| e.on_drive),            // Hide Synced (enabled)
        s.hide_synced,                                                // Hide Synced (checked)
        matches!(s.view, AppView::Normal | AppView::ThemeSelection),  // Theme…
        matches!(s.view, AppView::Normal | AppView::Debug),           // Activity Log
        normal && s.current_drive.is_some(),                          // Favourite (enabled)
        favourite,                                                    // Favourite (checked)
    ]
}

/// The menu bar's items for state `on` (`states`).
pub fn items(on: &[bool]) -> Vec<MenuItem<State>> {
    let at = |i: usize| on.get(i).copied().unwrap_or(true);
    vec![
        item("Find…", "Episodes", Some("mod+f"), at(0), |s, tx| {
            chord(s, tx, "f")
        }),
        item(
            "Deselect All",
            "Episodes",
            Some("mod+shift+a"),
            at(1),
            |s, tx| chord(s, tx, "shift-a"),
        ),
        item("Select New Episodes", "Episodes", None, at(2), |s, _| {
            keys::select_new(s)
        }),
        MenuItem::separator().menu("Episodes"),
        item(
            "Sync Selected",
            "Episodes",
            Some("mod+enter"),
            at(3),
            |s, tx| chord(s, tx, "return"),
        ),
        item(
            "Delete Selected from Drive…",
            "Episodes",
            Some("mod+backspace"),
            at(4),
            |s, tx| chord(s, tx, "delete"),
        ),
        MenuItem::separator().menu("Episodes"),
        item("Refresh", "Episodes", Some("mod+r"), at(5), |s, tx| {
            chord(s, tx, "r")
        }),
        item("Choose Drive…", "Drive", Some("mod+d"), at(6), |s, tx| {
            chord(s, tx, "d")
        }),
        item("Eject", "Drive", Some("mod+e"), at(7), |s, tx| {
            chord(s, tx, "e")
        }),
        item("Favourite Drive", "Drive", None, at(13), |s, _| {
            if let Some(id) = s.current_drive.as_ref().map(|d| d.id.clone()) {
                logic::toggle_favorite(s, &id);
            }
        })
        .checked(on.get(14).copied().unwrap_or(false)),
        MenuItem::separator().menu("Drive"),
        item("Cancel Sync", "Drive", Some("mod+."), at(8), |s, tx| {
            chord(s, tx, ".")
        }),
        item("Hide Synced Episodes", "View", None, at(9), |s, _| {
            logic::toggle_hide_synced(s)
        })
        .checked(on.get(10).copied().unwrap_or(false)),
        MenuItem::separator().menu("View"),
        item("Theme…", "", Some("mod+,"), at(11), |s, tx| {
            chord(s, tx, ",")
        }),
        item("Activity Log", "View", Some("mod+l"), at(12), |s, tx| {
            chord(s, tx, "l")
        }),
    ]
}

/// Adds the menu bar to `app` and keeps its handle for `sync`.
pub fn install(app: App<State>) -> App<State> {
    let handle = app.handle();
    BAR.with(|b| b.borrow_mut().0 = Some(handle));
    items(&[])
        .into_iter()
        .fold(app, |app, item| app.menu_item(item))
}

/// Brings the menu bar's enabled and checked states up to date (from `logic::poll`).
pub fn sync(s: &State) {
    BAR.with(|b| {
        let mut b = b.borrow_mut();
        let (Some(handle), last) = &mut *b else {
            return;
        };
        let now = states(s);
        if *last != now {
            let _ = handle.set_menu(items(&now));
            *last = now;
        }
    });
}

#[cfg(test)]
pub fn states_for_test(s: &State) -> Vec<bool> {
    states(s)
}
