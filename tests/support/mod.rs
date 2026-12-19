use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router as AxumRouter};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

pub const TEST_API_KEY: &str = "opensubtitles-test-fixture-key";
pub const TEST_USER_AGENT: &str = "SuyoriTest v1.0";
pub const SAMPLE_SRT: &str = "1\n00:00:01,000 --> 00:00:04,000\nHello from Suyori subtitles.\n";

#[derive(Clone)]
pub struct MockState {
    pub base_url: String,
    pub last_search_query: Arc<Mutex<HashMap<String, String>>>,
    pub cdn_saw_api_key: Arc<AtomicBool>,
}

pub async fn spawn_mock_opensubtitles() -> (MockState, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock OpenSubtitles");
    let addr = listener.local_addr().expect("read local addr");
    let base_url = format!("http://{addr}/api/v1");

    let state = MockState {
        base_url: base_url.clone(),
        last_search_query: Arc::new(Mutex::new(HashMap::new())),
        cdn_saw_api_key: Arc::new(AtomicBool::new(false)),
    };

    let app = AxumRouter::new()
        .route("/api/v1/infos/formats", get(mock_formats))
        .route("/api/v1/subtitles", get(mock_search))
        .route("/api/v1/download", post(mock_download))
        .route("/cdn/987654/episode.en.srt", get(mock_cdn_file))
        .with_state(state.clone());

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (state, handle)
}

fn check_auth_headers(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let api_key = headers.get("api-key").and_then(|v| v.to_str().ok());
    let ua = headers.get("user-agent").and_then(|v| v.to_str().ok());
    if api_key != Some(TEST_API_KEY) {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "invalid Api-Key" })),
        ));
    }
    if ua != Some(TEST_USER_AGENT) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "message": "missing expected User-Agent" })),
        ));
    }
    Ok(())
}

fn rate_limit_headers(remaining_sec: &str, remaining_day: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-limit-second", HeaderValue::from_static("5"));
    headers.insert(
        "x-ratelimit-remaining-second",
        HeaderValue::from_str(remaining_sec).expect("header value"),
    );
    headers.insert("x-ratelimit-limit-day", HeaderValue::from_static("1000"));
    headers.insert(
        "x-ratelimit-remaining-day",
        HeaderValue::from_str(remaining_day).expect("header value"),
    );
    headers.insert("x-ratelimit-reset-second", HeaderValue::from_static("1"));
    headers
}

async fn mock_formats(
    headers: HeaderMap,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;
    Ok((
        StatusCode::OK,
        rate_limit_headers("4", "999"),
        Json(json!({ "data": { "output_formats": ["srt", "webvtt", "ass"] } })),
    ))
}

async fn mock_search(
    State(state): State<MockState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;
    *state.last_search_query.lock().await = params.clone();

    let hash_match = params.contains_key("moviehash");

    Ok((
        StatusCode::OK,
        rate_limit_headers("3", "998"),
        Json(json!({
            "total_count": 2,
            "data": [
                {
                    "id": "101",
                    "type": "subtitle",
                    "attributes": {
                        "language": "en",
                        "hearing_impaired": false,
                        "foreign_parts_only": false,
                        "moviehash_match": hash_match,
                        "release": "Sample.Show.S02E05.1080p.WEB-DL",
                        "files": [
                            {
                                "file_id": 987654,
                                "cd_number": 1,
                                "file_name": "Sample.Show.S02E05.en.srt"
                            }
                        ]
                    }
                },
                {
                    "id": "102",
                    "type": "subtitle",
                    "attributes": {
                        "language": "ja",
                        "hearing_impaired": true,
                        "foreign_parts_only": true,
                        "moviehash_match": false,
                        "release": "Sample.Show.S02E05.JP.ASS",
                        "files": [
                            {
                                "file_id": 987655,
                                "cd_number": 1,
                                "file_name": "Sample.Show.S02E05.ja.ass"
                            }
                        ]
                    }
                }
            ]
        })),
    ))
}

async fn mock_download(
    State(state): State<MockState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), (StatusCode, Json<Value>)> {
    check_auth_headers(&headers)?;

    let file_id = body.get("file_id").and_then(Value::as_u64).unwrap_or(0);
    if file_id != 987654 {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "file_id not found" })),
        ));
    }

    let cdn_root = state.base_url.trim_end_matches("/api/v1");
    Ok((
        StatusCode::OK,
        rate_limit_headers("2", "997"),
        Json(json!({
            "link": format!("{cdn_root}/cdn/987654/episode.en.srt"),
            "file_name": "Sample.Show.S02E05.en.srt",
            "requests": 3,
            "remaining": 97,
            "reset_time_utc": "2027-01-01T00:00:00Z"
        })),
    ))
}

async fn mock_cdn_file(
    State(state): State<MockState>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap, &'static str) {
    if headers.contains_key("api-key") {
        state.cdn_saw_api_key.store(true, Ordering::SeqCst);
    }
    let mut out = HeaderMap::new();
    out.insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    (StatusCode::OK, out, SAMPLE_SRT)
}
