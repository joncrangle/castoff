//! ID3 tagging of copied episodes.
//!
//! The podcast's own tag is kept (artwork, chapters, artist) with the fields below set to what
//! Apple Podcasts shows. The audio is untouched.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use chrono::Datelike;
use id3::{Tag, TagLike, Version, frame::Comment};

use crate::format::local_date;

/// What gets written. Empty fields are left as they are in the file's own tag.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodcastTags {
    pub title: String,
    pub album: String,
    pub genre: String,
    /// Only for a file that names no artist.
    pub fallback_artist: String,
    /// Only for a file with no comment.
    pub fallback_comment: String,
    pub year: Option<i32>,
}

impl PodcastTags {
    /// The tags written for a synced episode: title, album = show, genre "Podcast" and the year
    /// (local time). A file without an artist gets the show, and one without a comment gets
    /// "Published: YYYY-MM-DD" (local date).
    ///
    /// The year and comment are left out when the publication date is unknown.
    pub fn for_episode(title: &str, show_name: &str, published: Option<i64>) -> Self {
        let date = published.and_then(local_date);
        PodcastTags {
            title: title.to_string(),
            album: show_name.to_string(),
            genre: "Podcast".to_string(),
            fallback_artist: show_name.to_string(),
            fallback_comment: date.map_or_else(String::new, |d| format!("Published: {d}")),
            year: date.map(|d| d.year()),
        }
    }
}

/// Whether this file should be tagged: ID3 only belongs on MP3s. (Prepending an ID3 header
/// to an `.m4a` would break it.)
pub fn is_taggable(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
}

/// The ID3v2.3 tag to write in place of the one `source` starts with, leaving `source` where its
/// audio begins. A copy is these bytes and then the rest of `source`, so a slow card is written
/// once, front to back.
///
/// Tagging is best effort: when it can't be done this is empty and `source` is at its start, for
/// a plain copy.
pub fn retag<R: Read + Seek>(source: &mut R, tags: &PodcastTags) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let made = merged_tag(source, tags)
        .write_to(&mut bytes, Version::Id3v23)
        .is_ok();
    let end = source.seek(SeekFrom::End(0))?;
    source.seek(SeekFrom::Start(0))?;
    let audio = match Tag::skip(&mut *source) {
        Ok(true) => source.stream_position()?,
        // No tag. (`skip` has read ahead to find out.)
        Ok(false) => 0,
        // Not a tag anyone can measure.
        Err(_) => end,
    };
    // A tag that claims the whole file is damaged: better its old tag than no audio.
    if !made || audio >= end {
        source.seek(SeekFrom::Start(0))?;
        return Ok(Vec::new());
    }
    source.seek(SeekFrom::Start(audio))?;
    Ok(bytes)
}

fn merged_tag<R: Read + Seek>(source: &mut R, tags: &PodcastTags) -> Tag {
    // A damaged tag keeps what could be read of it.
    let mut tag =
        Tag::read_from2(source).unwrap_or_else(|e| e.partial_tag.unwrap_or_else(Tag::new));
    if !tags.title.is_empty() {
        tag.set_title(tags.title.as_str());
    }
    if !tags.album.is_empty() {
        tag.set_album(tags.album.as_str());
    }
    if !tags.genre.is_empty() {
        tag.set_genre(tags.genre.as_str());
    }
    if tag.artist().is_none_or(|a| a.trim().is_empty()) && !tags.fallback_artist.is_empty() {
        tag.set_artist(tags.fallback_artist.as_str());
    }
    if let Some(year) = tags.year {
        // ID3v2.4's date, which v2.3 players don't read.
        tag.remove("TDRC");
        tag.set_year(year);
    }
    if tag.comments().next().is_none() && !tags.fallback_comment.is_empty() {
        tag.add_frame(Comment {
            lang: "eng".to_string(),
            description: String::new(),
            text: tags.fallback_comment.clone(),
        });
    }
    tag
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};
    use id3::frame::{Chapter, Picture, PictureType};
    use std::io::Cursor;

    fn audio() -> Vec<u8> {
        (0..=255u8).rev().cycle().take(5000).collect()
    }

    fn episode_tags() -> PodcastTags {
        let noon = Local.with_ymd_and_hms(2024, 1, 15, 12, 0, 0).unwrap();
        PodcastTags::for_episode("Episode: One", "Tech Talk", Some(noon.timestamp()))
    }

    /// `file` as a sync would write it.
    fn retagged(file: &[u8]) -> Vec<u8> {
        let mut source = Cursor::new(file);
        let mut out = retag(&mut source, &episode_tags()).unwrap();
        source.read_to_end(&mut out).unwrap();
        out
    }

    fn with_tag(tag: &Tag, version: Version) -> Vec<u8> {
        let mut file = Vec::new();
        tag.write_to(&mut file, version).unwrap();
        file.extend(audio());
        file
    }

    #[test]
    fn an_untagged_file_gets_every_field() {
        let out = retagged(&audio());
        assert!(out.starts_with(b"ID3\x03"), "ID3v2.3 header");
        assert!(out.ends_with(&audio()), "audio untouched");

        let tag = Tag::read_from2(Cursor::new(&out)).unwrap();
        assert_eq!(tag.title(), Some("Episode: One"));
        assert_eq!(tag.artist(), Some("Tech Talk"));
        assert_eq!(tag.album(), Some("Tech Talk"));
        assert_eq!(tag.genre(), Some("Podcast"));
        assert_eq!(tag.year(), Some(2024));
        let comment = tag.comments().next().unwrap();
        assert_eq!(comment.text, "Published: 2024-01-15");
        assert_eq!(comment.lang, "eng");
    }

    #[test]
    fn the_files_own_tag_is_kept_and_updated() {
        for version in [Version::Id3v22, Version::Id3v23, Version::Id3v24] {
            let mut own = Tag::new();
            own.set_title("Old title");
            own.set_artist("Host");
            own.set_text("TCOM", "Composer");
            own.add_frame(Comment {
                lang: "eng".into(),
                description: String::new(),
                text: "Show notes".into(),
            });
            own.add_frame(Picture {
                mime_type: "image/png".into(),
                picture_type: PictureType::CoverFront,
                description: String::new(),
                data: vec![7; 3000],
            });
            // ID3v2.2 has no chapters.
            let chapters = usize::from(version != Version::Id3v22);
            if chapters > 0 {
                let mut title = Tag::new();
                title.set_title("Intro");
                own.add_frame(Chapter {
                    element_id: "c1".into(),
                    start_time: 0,
                    end_time: 90_000,
                    start_offset: u32::MAX,
                    end_offset: u32::MAX,
                    frames: title.frames().cloned().collect(),
                });
            }
            let out = retagged(&with_tag(&own, version));

            let tag = Tag::read_from2(Cursor::new(&out)).unwrap();
            assert_eq!(tag.title(), Some("Episode: One"), "{version:?}");
            assert_eq!(tag.artist(), Some("Host"));
            assert_eq!(tag.get("TCOM").unwrap().content().text(), Some("Composer"));
            assert_eq!(tag.comments().next().unwrap().text, "Show notes");
            assert_eq!(tag.pictures().next().unwrap().data, vec![7; 3000]);
            let kept: Vec<_> = tag.chapters().collect();
            assert_eq!(kept.len(), chapters, "{version:?}");
            for c in kept {
                assert_eq!((c.element_id.as_str(), c.end_time), ("c1", 90_000));
                assert_eq!(c.frames[0].content().text(), Some("Intro"));
            }
            assert!(out.ends_with(&audio()));
            assert_eq!(
                out.windows(3).filter(|w| *w == b"ID3").count(),
                1,
                "one tag, not two"
            );
        }
    }

    #[test]
    fn a_damaged_tag_never_costs_audio() {
        let mut own = Tag::new();
        own.set_title("Old title");
        let mut file = with_tag(&own, Version::Id3v23);
        // The first frame claims to be far bigger than the tag.
        file[14] = 0x7f;
        assert!(retagged(&file).ends_with(&audio()));
        // Bigger than the file, or a version no one knows: copied as it is.
        for (at, byte) in [(6, 0x7f), (3, 9)] {
            let mut file = with_tag(&own, Version::Id3v23);
            file[at] = byte;
            assert_eq!(retagged(&file), file);
        }
    }

    #[test]
    fn an_unknown_publication_date_leaves_year_and_comment_out() {
        for unknown in [None, Some(0)] {
            let tags = PodcastTags::for_episode("Ep", "Show", unknown);
            assert_eq!(tags.year, None);
            assert_eq!(tags.fallback_comment, "");
        }
    }

    #[test]
    fn only_mp3s_are_taggable() {
        assert!(is_taggable(Path::new("/x/a.mp3")));
        assert!(is_taggable(Path::new("/x/a.MP3")));
        assert!(!is_taggable(Path::new("/x/a.m4a")));
        assert!(!is_taggable(Path::new("/x/mp3")));
    }
}
