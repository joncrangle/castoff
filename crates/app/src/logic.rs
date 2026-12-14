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

use crate::state::{AppView, Level, Msg, Pane, ScanReason, State, ToastAction};
use crate::theme::is_theme;

/// How often the drive list (and the library's version) is re-read.
pub const DRIVE_WATCH_SECS: f64 = 2.0;
/// How long a toast stays up.
pub const TOAST_SECS: f64 = 5.0;

fn plural(n: usize, one: &str) -> String {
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
    s.jobs.spawn(&s.backend, move |b, emit| {
        emit.send(Msg::Settings(b.load_settings()));
        let version = b.library_version();
        emit.send(Msg::MacLoaded {
            generation,
            version,
            result: b.load_mac_episodes(),
        });
        emit.send(Msg::DrivesScanned {
            reason: ScanReason::Full,
            result: b.scan_drives(),
        });
    });
}

/// The drive menu's scan.
pub fn scan_for_drives(s: &mut State) {
    s.scanning = true;
    s.jobs.spawn(&s.backend, |b, emit| {
        emit.send(Msg::DrivesScanned {
            reason: ScanReason::Full,
            result: b.scan_drives(),
        });
    });
}

pub fn load_drive(s: &mut State, drive: Drive) {
    s.loading_drive = true;
    s.jobs.spawn(&s.backend, move |b, emit| {
        let result = b.scan_drive(&drive);
        emit.send(Msg::DriveLoaded {
            drive_id: drive.id.clone(),
            result,
        });
    });
}

pub fn select_drive(s: &mut State, drive: Drive) {
    let changed = s.current_drive.as_ref().is_none_or(|d| d.id != drive.id);
    s.current_drive = Some(drive.clone());
    if changed {
        s.drive_eps.clear();
        s.drive_index = 0;
        s.drive_anchor = None;
        unmark(&mut s.mac);
    }
    load_drive(s, drive);
}

/// Reloads the library (keeping the list on screen and its selection) and the current drive.
fn load_library(s: &mut State) {
    s.loading_mac = true;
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
    if s.syncing() {
        return;
    }
    s.error.clear();
    load_library(s);
    match s.current_drive.clone() {
        Some(drive) => load_drive(s, drive),
        None => s.loading_drive = false,
    }
    // Pick up drives plugged in since, and current free space, without waiting.
    s.next_drive_watch = 0.0;
}

pub fn start_sync(s: &mut State, episodes: Vec<Episode>) {
    if s.syncing() || episodes.is_empty() {
        return;
    }
    let Some(drive) = s.current_drive.clone() else {
        s.error = "No drive selected".into();
        return;
    };
    if let Some(short) = s.shortfall() {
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
        current_file: "Preparing...".into(),
        ..Default::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    s.sync_cancel = Some(cancel.clone());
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
    if let Some(cancel) = &s.sync_cancel {
        cancel.store(true, Ordering::SeqCst);
        s.log("Cancelling sync...", Level::Info);
    }
}

/// Opens the delete confirmation when there is something to delete.
pub fn ask_delete(s: &mut State) {
    if !s.busy() && s.drive_eps.iter().any(|e| e.selected) {
        s.view = AppView::Confirm;
    }
}

pub fn delete_selected(s: &mut State) {
    let selected = s.selected(Pane::Drive);
    s.view = AppView::Normal;
    if selected.is_empty() || s.busy() {
        return;
    }
    s.loading_drive = true;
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

pub fn eject(s: &mut State) {
    let Some(drive) = s.current_drive.clone() else {
        return;
    };
    if s.busy() {
        return;
    }
    s.ejecting = true;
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

fn unmark(mac: &mut [Episode]) {
    for e in mac.iter_mut() {
        e.on_drive = false;
    }
}

fn remark(s: &mut State) {
    unmark(&mut s.mac);
    if s.current_drive.is_some() {
        mark_on_drive(&mut s.mac, &s.drive_eps);
    }
}

/// Favourites first, otherwise in scan order (a stable sort).
fn sort_favorites_first(s: &State, drives: &mut [Drive]) {
    drives.sort_by_key(|d| !s.is_favorite(&d.id));
}

fn clamp(i: usize, len: usize) -> usize {
    if len == 0 { 0 } else { i.min(len - 1) }
}

/// Swaps in a freshly loaded list, keeping the selection and the cursor on the same episodes.
fn replace_list(s: &mut State, pane: Pane, mut fresh: Vec<Episode>) {
    let old = s.list(pane);
    let selected: HashSet<&str> = old
        .iter()
        .filter(|e| e.selected)
        .map(|e| e.id.as_str())
        .collect();
    let cursor_id = old.get(s.index(pane)).map(|e| e.id.clone());
    for e in fresh.iter_mut() {
        e.selected = selected.contains(e.id.as_str());
    }
    let cursor = cursor_id
        .and_then(|id| fresh.iter().position(|e| e.id == id))
        .unwrap_or_else(|| clamp(s.index(pane), fresh.len()));
    *s.list_mut(pane) = fresh;
    s.set_index(pane, cursor);
    *s.anchor_mut(pane) = None;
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
            match result {
                Ok(episodes) => {
                    s.log(
                        format!("Loaded {} Mac episodes", episodes.len()),
                        Level::Info,
                    );
                    s.library_version = version;
                    replace_list(s, Pane::Mac, episodes);
                    remark(s);
                }
                Err(e) => {
                    s.error = e.clone();
                    s.log(e, Level::Error);
                }
            }
        }
        Msg::DrivesScanned {
            reason: ScanReason::Full,
            result,
        } => {
            s.scanning = false;
            match result {
                Ok(mut drives) => {
                    sort_favorites_first(s, &mut drives);
                    s.log(format!("Found {} drives", drives.len()), Level::Info);
                    s.drives = drives;
                    s.drive_menu_index = s
                        .current_drive
                        .as_ref()
                        .and_then(|c| s.drives.iter().position(|d| d.id == c.id))
                        .unwrap_or(0);
                    if s.current_drive.is_none() {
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
                        refresh_current(s);
                    }
                }
                Err(e) => {
                    s.error = e.clone();
                    s.log(e, Level::Error);
                    s.drives.clear();
                    s.loading_drive = false;
                }
            }
        }
        Msg::DrivesScanned {
            reason: ScanReason::Watch,
            result,
        } => {
            s.watch_in_flight = false;
            match result {
                Ok(now) => watch_answer(s, now),
                Err(e) => s.log(format!("Drive listener error: {e}"), Level::Error),
            }
        }
        Msg::DriveLoaded { drive_id, result } => {
            if s.current_drive.as_ref().is_none_or(|d| d.id != drive_id) {
                return;
            }
            s.loading_drive = false;
            match result {
                Ok(episodes) => {
                    s.log(
                        format!("Loaded {} drive episodes", episodes.len()),
                        Level::Info,
                    );
                    replace_list(s, Pane::Drive, episodes);
                    remark(s);
                }
                Err(e) => {
                    s.error = e.clone();
                    s.log(e, Level::Error);
                    s.drive_eps.clear();
                    remark(s);
                }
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
            match result {
                Ok(()) => {
                    s.log(format!("Deleted {}", plural(count, "file")), Level::Info);
                    s.notify(
                        format!(
                            "Deleted {} · {} freed",
                            plural(count, "episode"),
                            format_bytes(bytes)
                        ),
                        Level::Info,
                        None,
                    );
                }
                Err(e) => {
                    s.error = e.clone();
                    s.log(e, Level::Error);
                }
            }
            match s.current_drive.clone() {
                Some(drive) => load_drive(s, drive),
                None => s.loading_drive = false,
            }
            for e in s.drive_eps.iter_mut() {
                e.selected = false;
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
                    s.log(format!("Ejected {name}"), Level::Info);
                    s.notify(
                        format!("{name} was ejected. It's safe to unplug."),
                        Level::Info,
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
            if version.is_some()
                && version != s.library_version
                && !s.loading_mac
                && s.library_version.is_some()
            {
                s.log("The Podcasts library changed; reloading", Level::Info);
                load_library(s);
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
    let name = s
        .current_drive
        .as_ref()
        .map_or_else(|| "the drive".to_string(), |d| d.name.clone());
    let finished = match result {
        Ok(SyncOutcome::Complete { copied, failed }) => {
            s.log(
                format!("Sync complete: {copied} copied, {} failed", failed.len()),
                Level::Info,
            );
            for (file, err) in &failed {
                s.log(format!("{file}: {err}"), Level::Error);
            }
            if let Some((file, err)) = failed.first() {
                s.error = format!(
                    "{} failed to copy ({file}: {err})",
                    plural(failed.len(), "file")
                );
                s.notify(
                    format!("Copied {copied} of {} to {name}", copied + failed.len()),
                    Level::Warn,
                    None,
                );
            } else {
                s.notify(
                    format!("Copied {} to {name}", plural(copied, "episode")),
                    Level::Info,
                    Some(ToastAction::Eject),
                );
            }
            true
        }
        Ok(SyncOutcome::AlreadySynced) => {
            s.log("All episodes already synced", Level::Info);
            s.notify(
                format!("Everything selected is already on {name}"),
                Level::Info,
                Some(ToastAction::Eject),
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
            s.error = e;
            false
        }
    };
    if finished {
        if let Some(drive) = s.current_drive.clone() {
            load_drive(s, drive);
        }
        // Only what was synced: anything picked while it ran stays picked.
        for e in s.mac.iter_mut() {
            if ids.contains(&e.id) {
                e.selected = false;
            }
        }
        s.mac_anchor = None;
        s.next_drive_watch = 0.0;
    }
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
    if s.current_drive.as_ref().is_some_and(|d| d.id == drive_id) {
        s.current_drive = None;
        s.drive_eps.clear();
        s.drive_index = 0;
        s.drive_anchor = None;
        s.loading_drive = false;
        unmark(&mut s.mac);
    }
    s.drive_menu_index = clamp(s.drive_menu_index, s.drives.len());
}

/// Drives that appeared or disappeared, from the difference between two scans; drives still
/// there take their fresh free space.
fn watch_answer(s: &mut State, now: Vec<Drive>) {
    let gone: Vec<Drive> = s
        .drives
        .iter()
        .filter(|d| !now.iter().any(|n| n.id == d.id))
        .cloned()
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
        s.log(
            format!("Drive disappeared: {} ({})", drive.name, drive.id),
            Level::Info,
        );
        drive_gone(s, &drive.id);
    }
    for drive in new {
        s.drives.push(drive.clone());
        let mut drives = std::mem::take(&mut s.drives);
        sort_favorites_first(s, &mut drives);
        s.drives = drives;
        s.log(
            format!("Drive appeared: {} ({})", drive.name, drive.id),
            Level::Info,
        );
        if s.current_drive.is_none() {
            select_drive(s, drive);
        }
    }
    s.drive_menu_index = clamp(s.drive_menu_index, s.drives.len());
}

/// Keeps each pane's cursor on a row that's on screen when the search or filter changes.
fn fit_cursors(s: &mut State, tx: &mut Tx) -> bool {
    let query = s.query();
    if query == s.last_query {
        return false;
    }
    s.last_query = query;
    for pane in [Pane::Mac, Pane::Drive] {
        let visible = s.visible(pane);
        if let Some(&first) = visible.first() {
            s.set_index(pane, first);
        }
        *s.anchor_mut(pane) = None;
        tx.scroll_into_view(crate::keys::row_key(pane, s.index(pane)));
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
    changed |= fit_cursors(s, tx);
    if let Some(t) = &mut s.toast {
        match t.until {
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
            s.jobs.spawn(&s.backend, move |b, emit| {
                emit.send(Msg::DrivesScanned {
                    reason: ScanReason::Watch,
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
    changed
}
