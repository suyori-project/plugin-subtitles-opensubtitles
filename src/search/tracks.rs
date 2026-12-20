//! Prefer better matches within this provider. Core still selects among
//! providers, embedded tracks, and the viewer's playback preferences.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use suyori_contracts::suyori::common::v1::MediaDomain;
use suyori_contracts::suyori::plugin::v1::{SearchSubtitlesRequest, SubtitleTrack};

use super::SearchQuery;
use crate::{download::infer_format_from_filename, service::PLUGIN_ID};

#[derive(Deserialize)]
pub(super) struct Page {
    pub page: Option<u32>,
    #[serde(default)]
    pub total_pages: u32,
    pub data: Vec<Item>,
}

#[derive(Deserialize)]
pub(super) struct Item {
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Attributes {
    language: Option<String>,
    hearing_impaired: Option<bool>,
    foreign_parts_only: Option<bool>,
    moviehash_match: Option<bool>,
    release: Option<String>,
    from_trusted: Option<bool>,
    download_count: Option<u64>,
    new_download_count: Option<u64>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    file_id: u64,
    file_name: Option<String>,
    cd_number: Option<u32>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    language: usize,
    confidence: Reverse<u8>,
    format: usize,
    hearing_impaired: bool,
    forced: bool,
    trusted: Reverse<bool>,
    downloads: Reverse<u64>,
    recent: Reverse<u64>,
    id: u64,
}

// Do not merge different translations, accessibility variants, or discs.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Edition {
    release: String,
    filename: String,
    language: String,
    format: String,
    hearing_impaired: bool,
    forced: bool,
    disc: u32,
}

struct Candidate {
    rank: Rank,
    edition: Option<Edition>,
    track: SubtitleTrack,
}

pub(super) struct Tracks {
    preferred: BTreeMap<String, usize>,
    anime: bool,
    release: Option<String>,
    files: BTreeMap<u64, Candidate>,
}

impl Tracks {
    pub fn new(request: &SearchSubtitlesRequest) -> Self {
        let mut preferred = BTreeMap::new();
        for (index, language) in request.languages.iter().enumerate() {
            let language = language.trim().to_ascii_lowercase();
            if !language.is_empty() {
                preferred.entry(language).or_insert(index);
            }
        }
        let anime = request
            .media
            .as_option()
            .is_some_and(|media| media.domain == MediaDomain::MEDIA_DOMAIN_ANIME);
        let release = request
            .file_name
            .as_deref()
            .map(video_stem)
            .filter(|s| !s.is_empty());
        Self {
            preferred,
            anime,
            release,
            files: BTreeMap::new(),
        }
    }

    pub fn is_full(&self) -> bool {
        self.files.len() >= 400
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn extend(&mut self, page: Page, query: &SearchQuery) {
        for item in page.data {
            let attrs = item.attributes;
            for file in &attrs.files {
                if file.file_id == 0 || self.is_full() && !self.files.contains_key(&file.file_id) {
                    continue;
                }
                let candidate = self.candidate(query, &attrs, file);
                if self
                    .files
                    .get(&file.file_id)
                    .is_none_or(|old| candidate.rank < old.rank)
                {
                    self.files.insert(file.file_id, candidate);
                }
            }
        }
    }

    pub fn finish(self) -> Vec<SubtitleTrack> {
        let mut candidates: Vec<_> = self.files.into_values().collect();
        candidates.sort_by(|a, b| a.rank.cmp(&b.rank));
        let mut editions = BTreeSet::new();
        candidates
            .into_iter()
            .filter_map(|candidate| {
                if let Some(key) = candidate.edition
                    && !editions.insert(key)
                {
                    return None;
                }
                Some(candidate.track)
            })
            .collect()
    }

    fn candidate(&self, query: &SearchQuery, attrs: &Attributes, file: &File) -> Candidate {
        let language = field(attrs.language.as_deref(), 32).to_ascii_lowercase();
        let hearing_impaired = attrs.hearing_impaired.unwrap_or(false);
        let forced = attrs.foreign_parts_only.unwrap_or(false);
        let filename = field(file.file_name.as_deref(), 1024);
        let release = field(attrs.release.as_deref(), 1024);
        let known = infer_format_from_filename(filename);
        let stem = if known.is_some() {
            filename.rsplit_once('.').map_or(filename, |(stem, _)| stem)
        } else {
            filename
        };
        let format = known.unwrap_or_else(|| "srt".into());
        let formats = if self.anime {
            ["ass", "ssa", "vtt", "srt"]
        } else {
            ["vtt", "srt", "ass", "ssa"]
        };
        let name = normalize(stem);
        let release_key = normalize(release);
        let confidence = if query.moviehash.is_some() && attrs.moviehash_match == Some(true) {
            100
        } else if self.release.as_ref().is_some_and(|selected| {
            selected == &release_key
                || selected == &name
                || name
                    .strip_suffix(&language)
                    .and_then(|s| s.strip_suffix(' '))
                    == Some(selected.as_str())
        }) {
            95
        } else if query.has_strong_id() {
            85
        } else {
            60
        };
        let label = [release, filename]
            .into_iter()
            .find(|s| !s.is_empty())
            .map(|s| s.chars().take(512).collect())
            .unwrap_or_else(|| format!("OpenSubtitles #{}", file.file_id));
        let edition = (!name.is_empty() || !release_key.is_empty()).then(|| Edition {
            release: release_key,
            filename: name,
            language: language.clone(),
            format: format.clone(),
            hearing_impaired,
            forced,
            disc: file.cd_number.unwrap_or(1),
        });
        Candidate {
            rank: Rank {
                language: self.preferred.get(&language).copied().unwrap_or(usize::MAX),
                confidence: Reverse(confidence),
                format: formats
                    .iter()
                    .position(|f| *f == format)
                    .unwrap_or(formats.len()),
                hearing_impaired,
                forced,
                trusted: Reverse(attrs.from_trusted.unwrap_or(false)),
                downloads: Reverse(attrs.download_count.unwrap_or(0)),
                recent: Reverse(attrs.new_download_count.unwrap_or(0)),
                id: file.file_id,
            },
            edition,
            track: SubtitleTrack {
                track_id: format!("os:{}", file.file_id),
                language,
                label,
                format,
                hearing_impaired,
                forced,
                source_plugin_id: PLUGIN_ID.to_owned(),
                match_confidence: Some(f32::from(confidence) / 100.0),
                ..Default::default()
            },
        }
    }
}

// Release and language fields may be shared by hundreds of files. Bound
// each field before copying it into candidate labels and comparison keys.
fn field(value: Option<&str>, limit: usize) -> &str {
    value
        .filter(|s| s.len() <= limit && !s.chars().any(char::is_control))
        .unwrap_or_default()
        .trim()
}

fn normalize(value: &str) -> String {
    value
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn video_stem(filename: &str) -> String {
    let stem = filename
        .trim()
        .rsplit_once('.')
        .filter(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "mkv" | "mp4" | "webm" | "mov" | "avi" | "m4v" | "ts" | "m2ts"
            )
        })
        .map_or(filename, |(name, _)| name);
    normalize(stem)
}
