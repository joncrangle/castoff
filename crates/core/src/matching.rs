//! Matching library episodes to files on the drive. The list's "On drive" badges, the sync plan
//! and the delete warning all use the one rule here, so they can't disagree.
//!
//! A file is an episode's copy when the show, the title and the publication date agree. The date
//! matters because shows reuse titles ("Morning Briefing"). A file or episode without a date
//! matches on show and title alone.

use std::collections::HashMap;

use chrono::NaiveDate;

use crate::api::Episode;
use crate::drive_scan::date_in_file_name;
use crate::format::{local_date, nfc, sanitize_filename};

/// The date in a file name is the local date where it was synced, so the same episode can be a
/// day out after a move between time zones. A daily show's next episode is a day out too: the
/// two are told apart by size, which for one episode differs only by its tag.
const SAME_EPISODE_BYTES: u64 = 64 * 1024;

/// What tells apart episodes with the same show and title.
#[derive(Clone, Copy)]
struct Edition {
    date: Option<NaiveDate>,
    size: u64,
}

impl Edition {
    fn in_library(ep: &Episode) -> Self {
        Edition {
            date: ep.published.and_then(local_date),
            size: ep.file_size,
        }
    }

    /// From the file name: a drive episode's `published` may only be the file's modification time.
    fn on_drive(ep: &Episode) -> Self {
        Edition {
            date: date_in_file_name(&ep.file_path),
            size: ep.file_size,
        }
    }

    fn same_as(self, other: Edition) -> bool {
        let (Some(a), Some(b)) = (self.date, other.date) else {
            return true;
        };
        match a.signed_duration_since(b).num_days().abs() {
            0 => true,
            1 => {
                self.size > 0
                    && other.size > 0
                    && self.size.abs_diff(other.size) <= SAME_EPISODE_BYTES
            }
            _ => false,
        }
    }
}

/// A name in the form both sides share: as it is written in a file name, in one Unicode form
/// (FAT and exFAT hand names back decomposed), with `_` runs as one (the drive's names are shown
/// with spaces, which loses how many there were).
fn comparable(name: &str) -> String {
    let mut out = nfc(&sanitize_filename(name));
    let mut last = '\0';
    out.retain(|c| {
        let repeat = c == '_' && last == '_';
        last = c;
        !repeat
    });
    out
}

fn key(ep: &Episode) -> (String, String) {
    (comparable(&ep.show_name), comparable(&ep.title))
}

#[derive(Default)]
struct Index(HashMap<(String, String), Vec<Edition>>);

impl Index {
    fn new(episodes: &[Episode], edition: fn(&Episode) -> Edition) -> Self {
        let mut index = Index::default();
        for ep in episodes {
            index.0.entry(key(ep)).or_default().push(edition(ep));
        }
        index
    }

    fn has(&self, ep: &Episode, edition: Edition) -> bool {
        self.0
            .get(&key(ep))
            .is_some_and(|all| all.iter().any(|e| e.same_as(edition)))
    }
}

/// The episodes on a drive, for asking which library episodes are among them.
#[derive(Default)]
pub struct DriveIndex(Index);

impl DriveIndex {
    pub fn new(drive: &[Episode]) -> Self {
        DriveIndex(Index::new(drive, Edition::on_drive))
    }

    /// Whether this library episode is on the drive.
    pub fn has(&self, ep: &Episode) -> bool {
        self.0.has(ep, Edition::in_library(ep))
    }
}

/// Sets `on_drive` on every library episode (existing values are overwritten).
pub fn mark_on_drive(mac: &mut [Episode], drive: &[Episode]) {
    let index = DriveIndex::new(drive);
    for episode in mac {
        episode.on_drive = index.has(episode);
    }
}

/// How many of these drive episodes have no copy in the library.
pub fn count_only_on_drive(drive: &[Episode], mac: &[Episode]) -> usize {
    let library = Index::new(mac, Edition::in_library);
    drive
        .iter()
        .filter(|ep| !library.has(ep, Edition::on_drive(ep)))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};
    use std::path::PathBuf;

    fn mac(show: &str, title: &str, day: Option<u32>, size: u64) -> Episode {
        Episode {
            id: "1".into(),
            title: title.into(),
            show_name: show.into(),
            duration_secs: 3600.0,
            published: day.map(|d| {
                Local
                    .with_ymd_and_hms(2024, 1, d, 12, 0, 0)
                    .unwrap()
                    .timestamp()
            }),
            on_drive: false,
            file_path: PathBuf::from("/path/to/ep1.mp3"),
            file_size: size,
            selected: false,
        }
    }

    fn drive(show: &str, title: &str, file_name: &str, size: u64) -> Episode {
        Episode {
            file_path: PathBuf::from("/Volumes/USB/Podcasts/Show").join(file_name),
            // The modification time stands in for a missing date: matching must not use it.
            published: Some(1),
            file_size: size,
            ..mac(show, title, None, size)
        }
    }

    fn matches(mac: Episode, drive: Episode) -> bool {
        let mut list = [mac];
        // Whatever the flag was, marking decides it.
        list[0].on_drive = true;
        mark_on_drive(&mut list, std::slice::from_ref(&drive));
        let orphans = count_only_on_drive(&[drive], &list);
        assert_eq!(orphans == 0, list[0].on_drive, "both directions agree");
        list[0].on_drive
    }

    const MB: u64 = 1024 * 1024;

    #[test]
    fn show_and_title_must_agree() {
        let on_drive = || drive("Show A", "Ep 1", "2024-01-15 - Ep_1.mp3", MB);
        assert!(matches(mac("Show A", "Ep 1", Some(15), MB), on_drive()));
        assert!(!matches(mac("Show A", "Ep 2", Some(15), MB), on_drive()));
        assert!(!matches(mac("Show B", "Ep 1", Some(15), MB), on_drive()));
    }

    #[test]
    fn a_reused_title_is_a_different_episode() {
        let monday = || drive("Daily", "Briefing", "2024-01-15 - Briefing.mp3", 5 * MB);
        assert!(matches(
            mac("Daily", "Briefing", Some(15), 5 * MB),
            monday()
        ));
        assert!(!matches(
            mac("Daily", "Briefing", Some(16), 6 * MB),
            monday()
        ));
        assert!(!matches(
            mac("Daily", "Briefing", Some(22), 5 * MB),
            monday()
        ));
    }

    #[test]
    fn a_day_out_is_the_same_episode_when_the_size_agrees() {
        let file = || drive("Show", "Ep", "2024-01-15 - Ep.mp3", 5 * MB);
        assert!(matches(mac("Show", "Ep", Some(14), 5 * MB + 2000), file()));
        assert!(!matches(mac("Show", "Ep", Some(14), 0), file()));
    }

    #[test]
    fn without_a_date_the_title_decides() {
        let undated = || drive("Show", "Ep", "Ep.mp3", 1);
        let dated = || drive("Show", "Ep", "2024-01-15 - Ep.mp3", 1);
        assert!(matches(mac("Show", "Ep", Some(20), MB), undated()));
        assert!(matches(mac("Show", "Ep", None, MB), undated()));
        assert!(matches(mac("Show", "Ep", None, MB), dated()));
    }

    #[test]
    fn names_match_however_they_were_written() {
        for (library, on_drive) in [
            ("Show & Tell", "Show and Tell"),
            ("What? A/B: test", "What- A-B- test"),
            ("foo_ bar", "foo  bar"),
            // Composed in the library, decomposed on a FAT or exFAT drive.
            ("Caf\u{e9}", "Cafe\u{301}"),
            ("\u{30d0}", "\u{30cf}\u{3099}"),
        ] {
            assert!(
                matches(
                    mac(library, library, None, 1),
                    drive(on_drive, on_drive, "x.mp3", 1)
                ),
                "{library}"
            );
        }
    }

    #[test]
    fn counts_the_only_copies() {
        let library = [mac("Show", "Kept", Some(15), MB)];
        let doomed = [
            drive("Show", "Kept", "2024-01-15 - Kept.mp3", MB),
            drive("Show", "Kept", "2023-06-01 - Kept.mp3", MB),
            drive("Show", "Gone", "2024-01-15 - Gone.mp3", MB),
        ];
        assert_eq!(count_only_on_drive(&doomed, &library), 2);
        assert_eq!(count_only_on_drive(&doomed, &[]), 3);
    }
}
