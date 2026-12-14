//! The app's logic: startup, refresh, drive scanning and watching, sync, delete and eject. Every
//! backend call runs through `Jobs`, never on the UI thread; answers come back as `Msg`s that
//! `poll` applies.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use castoff_core::format::format_bytes;
use castoff_core::{Drive, Episode, SyncOutcome, TransferProgress, mark_on_drive};
use rune::Tx;

use crate::state::{
    AppView, BoatMove, ErrorFrom, Level, Msg, Pane, ScanReason, State, ToastAction,
};
use crate::theme::is_theme;

/// How often the drive list (and the library's version) is re-read.
pub const DRIVE_WATCH_SECS: f64 = 2.0;

/// Scans in a row a drive must be missing from before it counts as unplugged: a slow card or
/// player can miss one probe and still be there.
const MISSES_TO_GO: u32 = 2;
/// How long a toast stays up.
pub const TOAST_SECS: f64 = 5.0;

pub fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// Startup: settings, then the Mac library, then drives (auto-selecting one and scanning it).
pub fn boot(s: &mut State) {
    if s.booted {
        return;
    }
    s.booted = true;
    s.loading_mac = true;
    s.loading_drive = true;
    s.scanning = true;
    s.mac_generation += 1;
    let generation = s.mac_generation;
    let epoch = s.scan_epoch;
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::Settings(b.load_settings()));
        let version = b.library_version();
        emit.send(Msg::MacLoaded {
            generation,
            version,
            result: b.load_mac_episodes(),
        });
        emit.send(Msg::DrivesScanned {
            reason: ScanReason::Boot,
            epoch,
            result: b.scan_drives(),
        });
    });
}

/// The drive menu's scan.
pub fn scan_for_drives(s: &mut State) {
    s.scanning = true;
    let epoch = s.scan_epoch;
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::DrivesScanned {
            reason: ScanReason::Full,
            epoch,
            result: b.scan_drives(),
        });
    });
}

pub fn load_drive(s: &mut State, drive: Drive) {
    s.loading_drive = true;
    s.drive_generation += 1;
    let generation = s.drive_generation;
    s.jobs.spawn(&s.backend, move |b, emit| {
        let result = b.scan_drive(&drive);
        emit.send(Msg::DriveLoaded {
            drive_id: drive.id.clone(),
            generation,
            result,
        });
    });
}

pub fn select_drive(s: &mut State, drive: Drive) {
    if s.busy() {
        return;
    }
    let changed = s.current_drive.as_ref().is_none_or(|d| d.id != drive.id);
    s.current_drive = Some(drive.clone());
    if changed {
        s.drive_eps.clear();
        s.drive_index = 0;
        s.drive_anchor = None;
        s.pending_deselect = None;
        s.drive_error = None;
        s.recovered(ErrorFrom::Drive);
        // A delete asked about the old drive's files.
        if s.view == AppView::Confirm {
            s.view = AppView::Normal;
        }
        unmark(&mut s.mac);
    }
    load_drive(s, drive);
}

/// Reloads the library, keeping the list on screen and its selection. A `quiet` reload (the
/// library changed on disk) shows no spinner and logs only what changed.
fn load_library(s: &mut State, quiet: bool) {
    s.loading_mac = true;
    s.quiet_reload = quiet;
    s.mac_generation += 1;
    let generation = s.mac_generation;
    s.jobs.spawn(&s.backend, move |b, emit| {
        let version = b.library_version();
        emit.send(Msg::MacLoaded {
            generation,
            version,
            result: b.load_mac_episodes(),
        });
    });
}

pub fn refresh(s: &mut State) {
    if s.busy() {
        return;
    }
    s.error.clear();
    // A failure that's still there shows again.
    s.mac_error = None;
    load_library(s, false);
    match s.current_drive.clone() {
        Some(drive) => load_drive(s, drive),
        None => s.loading_drive = false,
    }
    // Pick up drives plugged in since, and current free space, without waiting.
    s.next_drive_watch = 0.0;
}

pub fn start_sync(s: &mut State, episodes: Vec<Episode>) {
    if episodes.is_empty() {
        return;
    }
    if let Some(why) = s.why_not_now() {
        s.notify(why, Level::Info, None);
        return;
    }
    let Some(drive) = s.current_drive.clone() else {
        return;
    };
    // What this sync adds (episodes already there are skipped), against the room left.
    let need: u64 = episodes
        .iter()
        .filter(|e| !e.on_drive)
        .map(|e| e.file_size)
        .sum();
    if let Some(short) = drive.free_space.filter(|&f| need > f).map(|f| need - f) {
        s.notify(
            format!(
                "Not enough space on {}: {} more needed",
                drive.name,
                format_bytes(short)
            ),
            Level::Error,
            None,
        );
        return;
    }
    s.error.clear();
    s.progress = TransferProgress {
        current_file: "Preparing…".into(),
        ..Default::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    s.sync_cancel = Some(cancel.clone());
    s.sync_drive = Some(drive.clone());
    s.syncing_ids = episodes.iter().map(|e| e.id.clone()).collect();
    s.log(
        format!(
            "Syncing {} to {}",
            plural(episodes.len(), "episode"),
            drive.name
        ),
        Level::Info,
    );
    s.jobs.spawn(&s.backend, move |b, emit| {
        let mut progress = |p: TransferProgress| emit.send(Msg::SyncProgress(p));
        let result = b.sync(&episodes, &drive, &cancel, &mut progress);
        emit.send(Msg::SyncDone(result));
    });
}

pub fn sync_selected(s: &mut State) {
    let selected = s.selected(Pane::Mac);
    start_sync(s, selected);
}

pub fn cancel_sync(s: &mut State) {
    if let Some(cancel) = &s.sync_cancel
        && !cancel.swap(true, Ordering::SeqCst)
    {
        s.log("Cancelling sync…", Level::Info);
    }
}

/// Opens the delete confirmation when there is something to delete.
pub fn ask_delete(s: &mut State) {
    let doomed = s.selected(Pane::Drive);
    ask_delete_these(s, doomed);
}

/// Opens the delete confirmation for `doomed` (the picks, or the one row a right-click named).
pub fn ask_delete_these(s: &mut State, doomed: Vec<Episode>) {
    if doomed.is_empty() {
        return;
    }
    if let Some(why) = s.why_not_now() {
        s.notify(why, Level::Info, None);
        return;
    }
    // Which have no copy in the library, so are gone for good: a drive episode has one exactly
    // when marking the library against it alone flags something.
    let mut mac = s.mac.clone();
    s.delete_orphans = doomed
        .iter()
        .filter(|d| {
            unmark(&mut mac);
            mark_on_drive(&mut mac, std::slice::from_ref(d));
            !mac.iter().any(|e| e.on_drive)
        })
        .count();
    s.doomed = doomed;
    s.doomed_drive = s.current_drive.clone();
    s.view = AppView::Confirm;
}

/// The confirmation's Delete: deletes what it asked about.
pub fn delete_selected(s: &mut State) {
    s.view = AppView::Normal;
    let selected = s.doomed.clone();
    if selected.is_empty() {
        return;
    }
    // The dialog closes when the drive changes; this is the backstop.
    let id = |d: &Option<Drive>| d.as_ref().map(|d| d.id.clone());
    let why = s.why_not_now().or_else(|| {
        (id(&s.doomed_drive) != id(&s.current_drive))
            .then(|| "The drive changed, so nothing was deleted".to_string())
    });
    if let Some(why) = why {
        s.notify(why, Level::Info, None);
        return;
    }
    s.deleting = true;
    let count = selected.len();
    let bytes = selected.iter().map(|e| e.file_size).sum();
    s.log(
        format!("Deleting {} from drive", plural(count, "file")),
        Level::Info,
    );
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::Deleted {
            count,
            bytes,
            result: b.delete_from_drive(&selected),
        });
    });
}

/// Ejects the current drive; while its list is loading, as soon as it has.
pub fn eject(s: &mut State) {
    let Some(drive) = s.current_drive.clone() else {
        return;
    };
    if s.busy() {
        return;
    }
    if s.loading_drive {
        // Shown as "Ejecting…"; `DriveLoaded` starts it.
        s.eject_pending = true;
        return;
    }
    start_eject(s, drive);
}

/// Stops waiting to eject (the drive's list never finished loading).
pub fn cancel_eject(s: &mut State) {
    s.eject_pending = false;
}

/// Ejects the drive with id `drive_id` (the one a toast names), current or not.
pub fn eject_by_id(s: &mut State, drive_id: &str) {
    if s.current_drive.as_ref().is_some_and(|d| d.id == drive_id) {
        eject(s);
    } else if let Some(drive) = s.drives.iter().find(|d| d.id == drive_id).cloned()
        && !s.busy()
    {
        start_eject(s, drive);
    }
}

fn start_eject(s: &mut State, drive: Drive) {
    s.ejecting = true;
    s.eject_name = drive.name.clone();
    s.log(format!("Ejecting {}", drive.name), Level::Info);
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::Ejected {
            drive_id: drive.id.clone(),
            name: drive.name.clone(),
            result: b.eject_drive(&drive),
        });
    });
}

fn save(s: &mut State, what: &'static str) {
    let settings = s.settings();
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::Saved {
            what,
            result: b.save_settings(&settings),
        });
    });
}

pub fn save_theme(s: &mut State, name: &str) {
    s.theme = name.into();
    s.saved_theme = name.into();
    save(s, "theme");
}

pub fn toggle_favorite(s: &mut State, drive_id: &str) {
    if let Some(i) = s.favorites.iter().position(|f| f == drive_id) {
        s.favorites.remove(i);
    } else {
        s.favorites.push(drive_id.to_string());
    }
    save(s, "favorites");
}

/// Hiding synced episodes also drops them from the selection: a sync would skip them anyway,
/// and a selection no one can see is a trap.
pub fn toggle_hide_synced(s: &mut State) {
    s.hide_synced = !s.hide_synced;
    deselect_hidden(s);
}

fn deselect_hidden(s: &mut State) {
    if s.hide_synced {
        for e in s.mac.iter_mut().filter(|e| e.on_drive) {
            e.selected = false;
        }
    }
}

fn unmark(mac: &mut [Episode]) {
    for e in mac.iter_mut() {
        e.on_drive = false;
    }
}

fn remark(s: &mut State) {
    unmark(&mut s.mac);
    if s.current_drive.is_some() {
        mark_on_drive(&mut s.mac, &s.drive_eps);
        deselect_hidden(s);
    }
}

/// Favourites first, otherwise in scan order (a stable sort).
fn sort_favorites_first(s: &State, drives: &mut [Drive]) {
    drives.sort_by_key(|d| !s.is_favorite(&d.id));
}

fn clamp(i: usize, len: usize) -> usize {
    if len == 0 { 0 } else { i.min(len - 1) }
}

/// Swaps in a freshly loaded list, keeping the selection, the cursor and the shift-click anchor
/// on the same episodes.
fn replace_list(s: &mut State, pane: Pane, mut fresh: Vec<Episode>) {
    let old = s.list(pane);
    let selected: HashSet<&str> = old
        .iter()
        .filter(|e| e.selected)
        .map(|e| e.id.as_str())
        .collect();
    let id_at = |i: Option<usize>| i.and_then(|i| old.get(i)).map(|e| e.id.clone());
    let cursor_id = id_at(Some(s.index(pane)));
    let anchor_id = id_at(match pane {
        Pane::Mac => s.mac_anchor,
        Pane::Drive => s.drive_anchor,
    });
    for e in fresh.iter_mut() {
        e.selected = selected.contains(e.id.as_str());
    }
    let find = |id: Option<String>| id.and_then(|id| fresh.iter().position(|e| e.id == id));
    let cursor = find(cursor_id).unwrap_or_else(|| clamp(s.index(pane), fresh.len()));
    let anchor = find(anchor_id);
    *s.list_mut(pane) = fresh;
    s.set_index(pane, cursor);
    *s.anchor_mut(pane) = anchor;
}

/// Applies one answer from a job.
pub fn apply(s: &mut State, msg: Msg) {
    match msg {
        Msg::Settings(settings) => {
            if is_theme(&settings.theme) {
                s.theme = settings.theme.clone();
                s.saved_theme = settings.theme;
            }
            s.favorites = settings.favorite_drives;
        }
        Msg::MacLoaded {
            generation,
            version,
            result,
        } => {
            if generation != s.mac_generation {
                return;
            }
            s.loading_mac = false;
            let quiet = std::mem::take(&mut s.quiet_reload);
            s.library_version = version;
            match result {
                Ok(episodes) => {
                    s.mac_load_failed = false;
                    s.mac_error = None;
                    s.recovered(ErrorFrom::Library);
                    let same = episodes.len() == s.mac.len()
                        && episodes.iter().zip(&s.mac).all(|(a, b)| a.id == b.id);
                    if !(quiet && same) {
                        s.log(
                            format!("Loaded {} Mac episodes", episodes.len()),
                            Level::Info,
                        );
                    }
                    replace_list(s, Pane::Mac, episodes);
                    remark(s);
                }
                Err(e) => {
                    // The next check retries, whatever the version says. With no list to
                    // show, the pane explains; over a list, the banner does, once per problem.
                    s.mac_load_failed = true;
                    if s.mac_error.as_ref() != Some(&e) {
                        s.log(e.clone(), Level::Error);
                        if !s.mac.is_empty() {
                            s.fail(ErrorFrom::Library, e.clone());
                        }
                    }
                    s.mac_error = Some(e);
                }
            }
        }
        Msg::DrivesScanned {
            reason: reason @ (ScanReason::Boot | ScanReason::Full),
            epoch,
            result,
        } => {
            s.scanning = false;
            if epoch != s.scan_epoch {
                // Started before an eject: look again.
                scan_for_drives(s);
                return;
            }
            match result {
                Ok(mut drives) => {
                    s.recovered(ErrorFrom::Scan);
                    s.log(format!("Found {} drives", drives.len()), Level::Info);
                    let highlighted = highlighted_drive(s);
                    for d in &drives {
                        seen(s, &d.id);
                    }
                    // The current drive missing once may just be slow: it stays until the
                    // next look (soon) misses it too.
                    // Only the watch counts misses, one per beat, so two quick scans can't
                    // add up to an unplug.
                    if let Some(cur) = s.current_drive.clone()
                        && !drives.iter().any(|d| d.id == cur.id)
                    {
                        drives.push(cur);
                    }
                    sort_favorites_first(s, &mut drives);
                    s.drives = drives;
                    keep_highlight(s, highlighted);
                    if reason == ScanReason::Boot && s.current_drive.is_none() {
                        let pick = s
                            .drives
                            .iter()
                            .find(|d| s.is_favorite(&d.id))
                            .or(s.drives.first())
                            .cloned();
                        match pick {
                            Some(drive) => select_drive(s, drive),
                            None => s.loading_drive = false,
                        }
                    } else {
                        if s.current_drive.is_none() {
                            s.loading_drive = false;
                        }
                        refresh_current(s);
                    }
                }
                Err(e) => {
                    // The drives already known stay: the watch keeps them current.
                    s.fail(ErrorFrom::Scan, e.clone());
                    s.log(e, Level::Error);
                    if s.current_drive.is_none() {
                        s.loading_drive = false;
                    }
                }
            }
        }
        Msg::DrivesScanned {
            reason: ScanReason::Watch,
            epoch,
            result,
        } => {
            s.watch_in_flight = false;
            if epoch != s.scan_epoch {
                return;
            }
            match result {
                Ok(now) => watch_answer(s, now),
                Err(e) => s.log(format!("Drive listener error: {e}"), Level::Error),
            }
        }
        Msg::DriveLoaded {
            drive_id,
            generation,
            result,
        } => {
            if generation != s.drive_generation
                || s.current_drive.as_ref().is_none_or(|d| d.id != drive_id)
            {
                return;
            }
            s.loading_drive = false;
            match result {
                Ok(episodes) => {
                    s.log(
                        format!("Loaded {} drive episodes", episodes.len()),
                        Level::Info,
                    );
                    s.recovered(ErrorFrom::Drive);
                    s.drive_error = None;
                    replace_list(s, Pane::Drive, episodes);
                    remark(s);
                    if let Some((_, ids)) = s
                        .pending_deselect
                        .take()
                        .filter(|(drive, _)| *drive == drive_id)
                    {
                        for e in s.mac.iter_mut() {
                            if e.on_drive && ids.contains(&e.id) {
                                e.selected = false;
                            }
                        }
                    }
                }
                Err(e) => {
                    s.fail(ErrorFrom::Drive, e.clone());
                    s.log(e.clone(), Level::Error);
                    s.drive_error = Some(e);
                    s.drive_eps.clear();
                    s.pending_deselect = None;
                    remark(s);
                }
            }
            if std::mem::take(&mut s.eject_pending) {
                eject(s);
            }
        }
        Msg::SyncProgress(p) => {
            if s.syncing() {
                s.progress = p;
            }
        }
        Msg::SyncDone(result) => sync_done(s, result),
        Msg::Deleted {
            count,
            bytes,
            result,
        } => {
            s.deleting = false;
            let ok = result.is_ok();
            let deleted: HashSet<String> = std::mem::take(&mut s.doomed)
                .into_iter()
                .map(|e| e.id)
                .collect();
            match result {
                Ok(()) => {
                    s.log(format!("Deleted {}", plural(count, "file")), Level::Info);
                    s.notify(
                        format!(
                            "Deleted {} · {} freed",
                            plural(count, "episode"),
                            format_bytes(bytes)
                        ),
                        Level::Success,
                        None,
                    );
                }
                Err(e) => {
                    s.fail(ErrorFrom::User, e.clone());
                    s.log(e, Level::Error);
                }
            }
            // After a failure, what's still there stays picked to try again; anything picked
            // while the delete ran stays picked either way.
            if ok {
                for e in s.drive_eps.iter_mut() {
                    if deleted.contains(&e.id) {
                        e.selected = false;
                    }
                }
                s.drive_anchor = None;
            }
            match s.current_drive.clone() {
                Some(drive) => load_drive(s, drive),
                None => s.loading_drive = false,
            }
            s.next_drive_watch = 0.0;
        }
        Msg::Ejected {
            drive_id,
            name,
            result,
        } => {
            s.ejecting = false;
            match result {
                Ok(()) => {
                    s.scan_epoch += 1;
                    s.sail(BoatMove::Voyage);
                    s.log(format!("Ejected {name}"), Level::Info);
                    s.notify(
                        format!("{name} was ejected. It's safe to unplug."),
                        Level::Success,
                        None,
                    );
                    drive_gone(s, &drive_id);
                }
                Err(e) => {
                    s.log(e.clone(), Level::Error);
                    s.notify(e, Level::Error, None);
                }
            }
        }
        Msg::LibraryVersion(version) => {
            s.library_check_in_flight = false;
            let changed = version.is_some() && version != s.library_version;
            if (changed || s.mac_load_failed) && !s.loading_mac && !s.syncing() {
                load_library(s, true);
            }
        }
        Msg::Saved { what, result } => match result {
            Ok(()) => s.log(format!("Saved {what}"), Level::Info),
            Err(e) => s.log(format!("Failed to save {what}: {e}"), Level::Error),
        },
    }
}

fn sync_done(s: &mut State, result: Result<SyncOutcome, String>) {
    s.sync_cancel = None;
    let ids: HashSet<String> = std::mem::take(&mut s.syncing_ids).into_iter().collect();
    let target = s.sync_drive.take();
    let name = target
        .as_ref()
        .map_or_else(|| "the drive".to_string(), |d| d.name.clone());
    // Eject is offered while the drive synced to is still connected.
    let eject = target
        .as_ref()
        .filter(|t| s.drives.iter().any(|d| d.id == t.id))
        .map(|t| ToastAction::Eject(t.id.clone()));
    // Nothing left to stop: quit as asked if it finished cleanly.
    let asked_to_quit = s.view == AppView::QuitConfirm;
    if asked_to_quit {
        s.view = AppView::Normal;
    }
    let mut partial = false;
    let finished = match result {
        Ok(SyncOutcome::Complete { copied, failed }) => {
            s.log(
                format!("Sync complete: {copied} copied, {} failed", failed.len()),
                Level::Info,
            );
            for (file, err) in &failed {
                s.log(format!("{file}: {err}"), Level::Error);
            }
            s.last_sync_failed = target
                .as_ref()
                .filter(|_| !failed.is_empty())
                .map(|t| (t.id.clone(), failed.len()));
            if let Some((file, err)) = failed.first() {
                partial = true;
                let unplugged = target
                    .as_ref()
                    .is_some_and(|t| !s.drives.iter().any(|d| d.id == t.id));
                s.fail(
                    ErrorFrom::User,
                    if unplugged {
                        format!(
                            "{name} was disconnected, so {} didn’t copy",
                            plural(failed.len(), "file")
                        )
                    } else {
                        format!(
                            "{} failed to copy ({file}: {err})",
                            plural(failed.len(), "file")
                        )
                    },
                );
                s.notify(
                    format!("Copied {copied} of {} to {name}", copied + failed.len()),
                    Level::Warn,
                    None,
                );
            } else {
                if copied > 0 {
                    s.sail(BoatMove::Voyage);
                }
                s.notify(
                    format!("Copied {} to {name}", plural(copied, "episode")),
                    Level::Success,
                    eject,
                );
            }
            true
        }
        Ok(SyncOutcome::AlreadySynced) => {
            s.log("All episodes already synced", Level::Info);
            s.notify(
                format!("Everything selected is already on {name}"),
                Level::Info,
                eject,
            );
            true
        }
        Ok(SyncOutcome::Cancelled) => {
            s.log("Sync cancelled by user", Level::Info);
            s.notify("Sync cancelled", Level::Info, None);
            false
        }
        Err(e) => {
            s.log(format!("Sync failed: {e}"), Level::Error);
            s.fail(ErrorFrom::User, e);
            false
        }
    };
    if finished && partial {
        // Deselect only what made it, once the drive's list shows it; the rest stay picked to
        // try again.
        s.pending_deselect = target.map(|t| (t.id, ids.into_iter().collect()));
    } else if finished {
        // Only what was synced: anything picked while it ran stays picked.
        for e in s.mac.iter_mut() {
            if ids.contains(&e.id) {
                e.selected = false;
            }
        }
        s.mac_anchor = None;
    }
    if asked_to_quit && finished && !partial {
        s.quit_when_idle = true;
    }
    // Even a cancelled or failed sync may have copied some files.
    if let Some(drive) = s.current_drive.clone() {
        load_drive(s, drive);
    }
    s.next_drive_watch = 0.0;
}

/// Copies fresh details (free space) of the current drive from `s.drives`.
fn refresh_current(s: &mut State) {
    if let Some(cur) = &s.current_drive
        && let Some(fresh) = s.drives.iter().find(|d| d.id == cur.id)
        && fresh != cur
    {
        s.current_drive = Some(fresh.clone());
    }
}

fn drive_gone(s: &mut State, drive_id: &str) {
    s.drives.retain(|d| d.id != drive_id);
    if let Some(t) = s.toast.as_mut()
        && t.action == Some(ToastAction::Eject(drive_id.to_string()))
    {
        t.action = None;
    }
    if s.current_drive.as_ref().is_some_and(|d| d.id == drive_id) {
        s.current_drive = None;
        s.drive_eps.clear();
        s.drive_index = 0;
        s.drive_anchor = None;
        s.loading_drive = false;
        s.eject_pending = false;
        s.pending_deselect = None;
        s.drive_error = None;
        s.drive_picked = false;
        s.recovered(ErrorFrom::Drive);
        // Drops the answer of a load still in flight.
        s.drive_generation += 1;
        unmark(&mut s.mac);
        if s.view == AppView::Confirm {
            s.view = AppView::Normal;
        }
    }
    s.drive_menu_index = clamp(s.drive_menu_index, s.drives.len());
}

/// Drives that appeared or disappeared, from the difference between two scans; drives still
/// there take their fresh free space.
fn watch_answer(s: &mut State, now: Vec<Drive>) {
    let highlighted = highlighted_drive(s);
    for d in &now {
        seen(s, &d.id);
    }
    let missing: Vec<Drive> = s
        .drives
        .iter()
        .filter(|d| !now.iter().any(|n| n.id == d.id))
        .cloned()
        .collect();
    let gone: Vec<Drive> = missing
        .into_iter()
        .filter(|d| missed(s, &d.id) >= MISSES_TO_GO)
        .collect();
    let new: Vec<Drive> = now
        .iter()
        .filter(|n| !s.drives.iter().any(|d| d.id == n.id))
        .cloned()
        .collect();
    for d in s.drives.iter_mut() {
        if let Some(fresh) = now.iter().find(|n| n.id == d.id) {
            *d = fresh.clone();
        }
    }
    refresh_current(s);
    for drive in gone {
        unplugged(s, &drive.id);
    }
    for drive in &new {
        s.drives.push(drive.clone());
        s.log(
            format!("Drive appeared: {} ({})", drive.name, drive.id),
            Level::Info,
        );
    }
    let mut drives = std::mem::take(&mut s.drives);
    sort_favorites_first(s, &mut drives);
    s.drives = drives;
    // A drive that appears is chosen when none is. A favourite also takes over from a drive
    // that isn't one, but only one picked automatically, with nothing checked and nothing open:
    // never from under the user. Never under a running sync, delete or eject.
    let favourite = new.iter().find(|d| s.is_favorite(&d.id)).cloned();
    let idle = s.view == AppView::Normal
        && !s.mac.iter().any(|e| e.selected)
        && !s.drive_eps.iter().any(|e| e.selected);
    let pick = match &s.current_drive {
        None => favourite.or_else(|| new.first().cloned()),
        Some(cur) if !s.is_favorite(&cur.id) && !s.drive_picked && idle => favourite,
        Some(_) => None,
    };
    if let Some(drive) = pick
        && !s.busy()
    {
        if let Some(from) = s.current_drive.as_ref().map(|d| d.name.clone()) {
            s.notify(
                format!("Switched from {from} to {}, your favourite", drive.name),
                Level::Info,
                None,
            );
        }
        select_drive(s, drive);
    }
    keep_highlight(s, highlighted);
}

/// The drive the drive menu highlights, while it's open.
fn highlighted_drive(s: &State) -> Option<String> {
    (s.view == AppView::DriveSelection)
        .then(|| s.drives.get(s.drive_menu_index).map(|d| d.id.clone()))
        .flatten()
}

/// Keeps the drive menu's highlight on the drive it was on (or the current drive) when the
/// list changes under it.
fn keep_highlight(s: &mut State, highlighted: Option<String>) {
    let at = |id: &str| s.drives.iter().position(|d| d.id == id);
    s.drive_menu_index = highlighted
        .as_deref()
        .and_then(at)
        .or_else(|| s.current_drive.as_ref().and_then(|c| at(&c.id)))
        .unwrap_or(0);
}

/// Counts one more scan that missed drive `id`; returns how many in a row have.
fn missed(s: &mut State, id: &str) -> u32 {
    match s.drive_misses.iter_mut().find(|(d, _)| d == id) {
        Some((_, n)) => {
            *n += 1;
            *n
        }
        None => {
            s.drive_misses.push((id.to_string(), 1));
            1
        }
    }
}

fn seen(s: &mut State, id: &str) {
    s.drive_misses.retain(|(d, _)| d != id);
}

/// A drive went away without an eject: says so when it was in use.
fn unplugged(s: &mut State, id: &str) {
    seen(s, id);
    let Some(drive) = s.drives.iter().find(|d| d.id == id).cloned() else {
        drive_gone(s, id);
        return;
    };
    s.log(
        format!("Drive disappeared: {} ({})", drive.name, drive.id),
        Level::Info,
    );
    // A sync to it that just ended with failures: this is why.
    if let Some((_, n)) = s.last_sync_failed.take().filter(|(d, _)| d == id) {
        s.fail(
            ErrorFrom::User,
            format!(
                "{} was disconnected, so {} didn’t copy",
                drive.name,
                plural(n, "file")
            ),
        );
    }
    let syncing_to = s.sync_drive.as_ref().is_some_and(|d| d.id == id);
    let current = s.current_drive.as_ref().is_some_and(|d| d.id == id);
    if syncing_to {
        s.notify(
            format!("{} was disconnected during the sync", drive.name),
            Level::Error,
            None,
        );
    } else if current {
        s.notify(
            format!("{} was disconnected", drive.name),
            Level::Warn,
            None,
        );
    }
    drive_gone(s, id);
}

/// Keeps each pane's cursor on a row that's on screen when the search or filter changes.
fn fit_cursors(s: &mut State, tx: &mut Tx) -> bool {
    let filter = (s.query(), s.hide_synced);
    if filter == s.last_filter {
        return false;
    }
    s.last_filter = filter;
    for pane in [Pane::Mac, Pane::Drive] {
        let visible = s.visible(pane);
        if !visible.contains(&s.index(pane))
            && let Some(&first) = visible.first()
        {
            s.set_index(pane, first);
            tx.scroll_into_view(crate::keys::row_key(pane, first));
        }
        let anchor = *s.anchor_mut(pane);
        if anchor.is_some_and(|a| !visible.contains(&a)) {
            *s.anchor_mut(pane) = None;
        }
    }
    true
}

/// `AppSpec::poll`: apply answers, expire the toast, and re-read the drive list and the
/// library's version every couple of seconds.
pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !s.booted {
        boot(s);
        s.next_drive_watch = clock + DRIVE_WATCH_SECS;
        changed = true;
    }
    // An answer can start more work (a drive scan selects a drive and loads it); inline jobs
    // answer at once, so keep going until the queue is empty.
    if s.paced {
        s.backlog.extend(s.jobs.drain());
        while let Some(msg) = s.backlog.pop_front() {
            let step = matches!(msg, Msg::SyncProgress(_));
            apply(s, msg);
            s.backlog.extend(s.jobs.drain());
            changed = true;
            if step {
                break;
            }
        }
        if !s.backlog.is_empty() {
            tx.wake_after(Duration::from_millis(1));
        }
    } else {
        for _ in 0..16 {
            let msgs = s.jobs.drain();
            if msgs.is_empty() {
                break;
            }
            for msg in msgs {
                apply(s, msg);
            }
            changed = true;
        }
    }
    if s.quit_when_idle && !s.busy() {
        s.quit_when_idle = false;
        s.quit_requested = true;
        tx.quit();
    }
    changed |= fit_cursors(s, tx);
    if let Some(t) = &mut s.toast {
        if s.toast_hover
            && let Some(until) = t.until
        {
            // Held up while the pointer is on it, and for a moment after.
            t.until = Some(until.max(clock + 1.5));
        }
        match t.until {
            // Errors stay until dismissed or replaced.
            None if t.level == Level::Error => {}
            None => {
                t.until = Some(clock + TOAST_SECS);
                tx.wake_after(Duration::from_secs_f64(TOAST_SECS));
                changed = true;
            }
            Some(until) if clock >= until => {
                s.toast = None;
                changed = true;
            }
            Some(until) => tx.wake_after(Duration::from_secs_f64((until - clock).max(0.05))),
        }
    }
    if s.reveal_pending {
        s.reveal_pending = false;
        crate::keys::reveal(s, tx);
    }
    if s.watch_drives && s.booted {
        if clock >= s.next_drive_watch && !s.watch_in_flight && !s.scanning {
            s.watch_in_flight = true;
            s.next_drive_watch = clock + DRIVE_WATCH_SECS;
            let check_library = !s.library_check_in_flight && !s.loading_mac && !s.syncing();
            s.library_check_in_flight |= check_library;
            let epoch = s.scan_epoch;
            s.jobs.spawn(&s.backend, move |b, emit| {
                emit.send(Msg::DrivesScanned {
                    reason: ScanReason::Watch,
                    epoch,
                    result: b.scan_drives(),
                });
                if check_library {
                    emit.send(Msg::LibraryVersion(b.library_version()));
                }
            });
            // An inline job has answered already.
            for msg in s.jobs.drain() {
                apply(s, msg);
                changed = true;
            }
        }
        tx.wake_after(Duration::from_secs_f64(
            (s.next_drive_watch - clock).max(0.05),
        ));
    }
    crate::menus::sync(s);
    changed
}
