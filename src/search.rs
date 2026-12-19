//! Build provider-specific search filters and collect paged results without ranking them.
use crate::client::{OpenSubtitlesError, Provider, upstream};
use crate::download::infer_format_from_filename;
use crate::service::PLUGIN_ID;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use suyori_contracts::buffa::EnumValue;
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain};
use suyori_contracts::suyori::plugin::v1::{SearchSubtitlesRequest, SubtitleTrack};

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
    /// Fallback text query from `release_title` when no strong IDs or hash exist.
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
            q.episode_number = (ep.episode_number > 0).then_some(ep.episode_number);
        }
        let hash = req.file_hash.trim();
        if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            q.moviehash = Some(hash.to_ascii_lowercase());
        }

        let title = req.release_title.trim();
        if !title.is_empty() && !q.has_strong_id() && q.moviehash.is_none() {
            q.query = Some(title.to_lowercase());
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
                "at least one of imdb_id, tmdb_id, file_hash, or release_title is required".into(),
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
        query: &SearchQuery,
    ) -> Result<Vec<SubtitleTrack>, OpenSubtitlesError> {
        let mut params = query.params();
        let mut seen = BTreeSet::new();
        let mut tracks = Vec::new();
        // Bound broad text searches to eight pages and 400 distinct files.
        for page in 1..=8 {
            if page > 1 {
                params.insert("page", page.to_string());
            }
            let parsed: SearchResponseDto = self.api("subtitles", Some(&params), None).await?;
            if parsed.page.is_some_and(|n| n != page) {
                return Err(upstream("unexpected subtitle page"));
            }
            let finished = parsed.total_pages <= page || parsed.data.is_empty();
            for item in parsed.data {
                let attrs = item.attributes;
                let language = attrs
                    .language
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                let hearing_impaired = attrs.hearing_impaired.unwrap_or(false);
                let forced = attrs.foreign_parts_only.unwrap_or(false);
                let confidence = if attrs.moviehash_match == Some(true) {
                    1.0
                } else if query.has_strong_id() {
                    0.85
                } else {
                    0.6
                };

                for file in attrs.files {
                    if tracks.len() >= 400 {
                        return Ok(tracks);
                    }
                    if file.file_id == 0 || !seen.insert(file.file_id) {
                        continue;
                    }
                    let format = file
                        .file_name
                        .as_deref()
                        .and_then(infer_format_from_filename)
                        .unwrap_or_else(|| "srt".to_owned());
                    let label = attrs
                        .release
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            file.file_name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("OpenSubtitles #{}", file.file_id));

                    tracks.push(SubtitleTrack {
                        track_id: format!("os:{}", file.file_id),
                        language: language.clone(),
                        label,
                        format,
                        hearing_impaired,
                        forced,
                        source_plugin_id: PLUGIN_ID.to_owned(),
                        match_confidence: Some(confidence),
                        ..Default::default()
                    });
                }
            }

            if finished || tracks.len() >= 400 {
                break;
            }
        }
        Ok(tracks)
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponseDto {
    page: Option<u32>,
    #[serde(default)]
    total_pages: u32,
    data: Vec<SubtitleItemDto>,
}

#[derive(Debug, Deserialize)]
struct SubtitleItemDto {
    attributes: SubtitleAttributesDto,
}

#[derive(Debug, Deserialize)]
struct SubtitleAttributesDto {
    language: Option<String>,
    hearing_impaired: Option<bool>,
    foreign_parts_only: Option<bool>,
    moviehash_match: Option<bool>,
    release: Option<String>,
    #[serde(default)]
    files: Vec<SubtitleFileDto>,
}

#[derive(Debug, Deserialize)]
struct SubtitleFileDto {
    file_id: u64,
    file_name: Option<String>,
}
