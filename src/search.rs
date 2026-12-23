//! Construct provider search filters and retry empty results with less specific input.
use crate::client::{OpenSubtitlesError, Provider, upstream};
use std::collections::{BTreeMap, BTreeSet};
use suyori_contracts::buffa::EnumValue;
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::{SearchSubtitlesRequest, SubtitleTrack};

mod tracks;
use tracks::{Page, Tracks};

/// Query criteria extracted from a [`SearchSubtitlesRequest`].
#[derive(Debug, Default, Clone)]
pub struct SearchQuery {
    /// IMDb numeric identifier (leading `tt` stripped when numeric).
    pub imdb_id: Option<String>,
    /// TMDB identifier.
    pub tmdb_id: Option<String>,
    /// IMDb series ID for an episodic request.
    pub parent_imdb_id: Option<String>,
    /// TMDB series ID for an episodic request.
    pub parent_tmdb_id: Option<String>,
    /// OpenSubtitles 64-bit file hash (`moviehash`).
    pub moviehash: Option<String>,
    /// Lowercase release filename or fallback title for a text search.
    pub query: Option<String>,
    /// Comma-separated lowercase language codes.
    pub languages: Option<String>,
    /// Optional season number.
    pub season_number: Option<u32>,
    /// Optional episode number.
    pub episode_number: Option<u32>,
}

impl SearchQuery {
    /// Extract OpenSubtitles query parameters from a Suyori [`SearchSubtitlesRequest`].
    pub fn from_request(req: &SearchSubtitlesRequest) -> Result<Self, OpenSubtitlesError> {
        let mut q = Self::default();

        let episode = req.episode.as_option();
        let media = req.media.as_option();
        let domain = media.map(|m| m.domain).unwrap_or_default();
        if episode.is_some() && domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_MOVIE) {
            return Err(OpenSubtitlesError::InvalidArgument(
                "a movie cannot have an episode".into(),
            ));
        }
        if let Some(media) = media {
            let imdb = find_id(&media.external_ids, "imdb", domain);
            let tmdb = find_id(&media.external_ids, "tmdb", domain);
            if episode.is_some() || domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW) {
                q.parent_imdb_id = imdb;
                q.parent_tmdb_id = tmdb;
            } else {
                q.imdb_id = imdb;
                q.tmdb_id = tmdb;
            }
        }
        if let Some(ep) = episode {
            if let Some(media) = media
                && !ep.canonical_media_id.is_empty()
                && !media.canonical_id.is_empty()
                && ep.canonical_media_id != media.canonical_id
            {
                return Err(OpenSubtitlesError::InvalidArgument(
                    "episode does not belong to media".into(),
                ));
            }
            q.imdb_id = find_id(&ep.external_ids, "imdb", domain);
            q.tmdb_id = find_id(&ep.external_ids, "tmdb", domain);
            q.season_number = ep.season_number;
            q.episode_number = ep.episode_number.or_else(|| {
                (domain == EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME))
                    .then_some(ep.absolute_number)
                    .flatten()
                    .filter(|number| *number > 0)
            });
        }
        q.moviehash = extract_moviehash(req);

        let name = filename(req)?;
        if !q.has_strong_id() {
            q.query = name;
            if q.moviehash.is_none() && q.query.is_none() {
                q.query = release_title(req);
            }
        }

        let langs: BTreeSet<String> = req
            .languages
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        if !langs.is_empty() {
            q.languages = Some(langs.into_iter().collect::<Vec<_>>().join(","));
        }

        if !q.has_strong_id() && q.moviehash.is_none() && q.query.is_none() {
            return Err(OpenSubtitlesError::InvalidArgument(
                "provide an IMDb or TMDB mapping, moviehash, file_name or release_title".into(),
            ));
        }

        Ok(q)
    }

    fn has_strong_id(&self) -> bool {
        self.imdb_id.is_some()
            || self.tmdb_id.is_some()
            || self.parent_imdb_id.is_some()
            || self.parent_tmdb_id.is_some()
    }

    fn attempts(&self, req: &SearchSubtitlesRequest) -> Vec<Self> {
        // An episode ID is already specific. Combining it with parent/season
        // filters can hide a correct match when numbering differs.
        let mut first = self.clone();
        if first.imdb_id.is_some() || first.tmdb_id.is_some() {
            first.parent_imdb_id = None;
            first.parent_tmdb_id = None;
            first.episode_number = None;
            first.season_number = None;
        }
        let mut attempts = vec![first.clone()];
        if first.moviehash.take().is_some() && (first.has_strong_id() || first.query.is_some()) {
            attempts.push(first);
        }
        if (self.imdb_id.is_some() || self.tmdb_id.is_some())
            && (self.parent_imdb_id.is_some() || self.parent_tmdb_id.is_some())
            && self.episode_number.is_some()
        {
            attempts.push(Self {
                imdb_id: None,
                tmdb_id: None,
                moviehash: None,
                ..self.clone()
            });
        }
        let text = Self {
            languages: self.languages.clone(),
            season_number: self.season_number,
            episode_number: self.episode_number,
            ..Default::default()
        };
        let name = req
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        for query in [name, release_title(req)].into_iter().flatten() {
            if !attempts
                .iter()
                .any(|q| q.moviehash.is_none() && q.query.as_ref() == Some(&query))
            {
                attempts.push(Self {
                    query: Some(query),
                    ..text.clone()
                });
            }
        }
        attempts
    }

    fn params(&self) -> BTreeMap<&'static str, String> {
        [
            ("imdb_id", self.imdb_id.clone()),
            ("tmdb_id", self.tmdb_id.clone()),
            ("parent_imdb_id", self.parent_imdb_id.clone()),
            ("parent_tmdb_id", self.parent_tmdb_id.clone()),
            ("moviehash", self.moviehash.clone()),
            ("query", self.query.clone()),
            ("languages", self.languages.clone()),
            ("season_number", self.season_number.map(|v| v.to_string())),
            ("episode_number", self.episode_number.map(|v| v.to_string())),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
    }
}

const SUPPORTED_HASH_ALGORITHMS: &[&str] = &["opensubtitles_moviehash", "moviehash"];

fn normalize_moviehash(raw: &str) -> Option<String> {
    let hash = raw.trim();
    (hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

fn extract_moviehash(req: &SearchSubtitlesRequest) -> Option<String> {
    for algorithm in SUPPORTED_HASH_ALGORITHMS {
        if let Some(value) = req.file_hashes.iter().find_map(|(key, value)| {
            key.trim()
                .eq_ignore_ascii_case(algorithm)
                .then_some(value.as_str())
                .and_then(normalize_moviehash)
        }) {
            return Some(value);
        }
    }
    normalize_moviehash(&req.file_hash)
}

fn filename(req: &SearchSubtitlesRequest) -> Result<Option<String>, OpenSubtitlesError> {
    let Some(raw) = req.file_name.as_deref() else {
        return Ok(None);
    };
    let name = raw.trim();
    if name.len() > 1024
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':', '?'])
        || raw.chars().any(char::is_control)
    {
        return Err(OpenSubtitlesError::InvalidArgument(
            "file_name must be a base filename".into(),
        ));
    }
    Ok((!name.is_empty()).then(|| name.to_lowercase()))
}

fn release_title(req: &SearchSubtitlesRequest) -> Option<String> {
    let title = req.release_title.trim();
    (!title.is_empty()
        && title.len() <= 1024
        && !title.contains("://")
        && !title.starts_with(['/', '\\'])
        && !title.chars().any(char::is_control))
    .then(|| title.to_lowercase())
}

fn find_id(ids: &[ExternalId], provider: &str, domain: EnumValue<MediaDomain>) -> Option<String> {
    ids.iter().find_map(|id| {
        if !id.provider.trim().eq_ignore_ascii_case(provider)
            || (id.domain != domain
                && id.domain != EnumValue::from(MediaDomain::MEDIA_DOMAIN_UNSPECIFIED))
        {
            return None;
        }
        let raw = id.value.trim();
        let digits = if provider == "imdb" {
            raw.strip_prefix("tt")
                .or_else(|| raw.strip_prefix("TT"))
                .unwrap_or(raw)
        } else {
            raw
        };
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .map(|id| id.to_string())
    })
}

impl Provider {
    pub(crate) async fn search(
        &self,
        req: &SearchSubtitlesRequest,
    ) -> Result<Vec<SubtitleTrack>, OpenSubtitlesError> {
        let query = SearchQuery::from_request(req)?;
        let mut tracks = Tracks::new(req);
        let mut requests = 0;
        // Share the eight-page budget across every fallback. An API error
        // (including a rate limit) must never trigger another search.
        for attempt in query.attempts(req) {
            let mut params = attempt.params();
            if !attempt.has_strong_id()
                && let Some(media) = req.media.as_option()
            {
                if req.episode.is_set() || media.domain == MediaDomain::MEDIA_DOMAIN_SHOW {
                    params.insert("type", "episode".into());
                } else if media.domain == MediaDomain::MEDIA_DOMAIN_MOVIE {
                    params.insert("type", "movie".into());
                }
            }
            for page in 1..=8 {
                if page > 1 {
                    params.insert("page", page.to_string());
                }
                requests += 1;
                let parsed: Page = self.api("subtitles", Some(&params), None).await?;
                if parsed.page.is_some_and(|n| n != page) {
                    return Err(upstream("unexpected subtitle page"));
                }
                let finished = parsed.total_pages <= page || parsed.data.is_empty();
                tracks.extend(parsed, &attempt);
                if tracks.is_full() || requests == 8 {
                    return Ok(tracks.finish());
                }
                if finished {
                    break;
                }
            }
            if !tracks.is_empty() {
                break;
            }
        }
        Ok(tracks.finish())
    }
}
