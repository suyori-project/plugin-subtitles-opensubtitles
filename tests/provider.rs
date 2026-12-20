//! Wire tests with the generated binary Connect client and mounted Axum router.
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use http::Uri;
use serde_json::{Value, json};
use suyori_contracts::connectrpc::client::{ClientConfig, HttpClient};
use suyori_contracts::connectrpc::{ErrorCode, Protocol};
use suyori_contracts::suyori::plugin::v1::{
    GetRateLimitStatusRequest, PluginServiceClient, SearchSubtitlesRequest,
    SubtitlesPluginServiceClient,
};
use suyori_plugin_sdk::{bind_axum, build_http_client, conformance::assert_plugin_conformance_uri};
use suyori_plugin_subtitles_opensubtitles::{OpenSubtitlesConfig, build_axum_router};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone, Copy)]
enum Mode {
    PublishedSearch,
    Expired,
    Rejected,
    Refused,
    Limited,
    Redirect,
    ForeignLogin,
}

struct StateData {
    mode: Mode,
    logins: AtomicUsize,
    searches: AtomicUsize,
    redirections: AtomicUsize,
}

fn example(field: &str) -> Value {
    serde_json::from_str::<Value>(include_str!("fixtures/openapi.json")).unwrap()[field].clone()
}

async fn login(
    State(state): State<Arc<StateData>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let count = state.logins.fetch_add(1, SeqCst) + 1;
    if !headers.contains_key("api-key")
        || headers.contains_key("authorization")
        || body["username"] != "fixture-user"
        || body["password"] != "fixture-password"
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if matches!(state.mode, Mode::Rejected) {
        return (StatusCode::UNAUTHORIZED, "private provider text").into_response();
    }
    if matches!(state.mode, Mode::Redirect) {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", "/trap")]).into_response();
    }
    let mut reply = example("login");
    reply["base_url"] = if matches!(state.mode, Mode::ForeignLogin) {
        json!("unexpected.example.com")
    } else {
        json!("127.0.0.1")
    };
    reply["token"] = json!(format!("fixture-session-{count}"));
    Json(reply).into_response()
}

async fn search(State(state): State<Arc<StateData>>, headers: HeaderMap) -> Response {
    state.searches.fetch_add(1, SeqCst);
    if !headers.contains_key("api-key") || !headers.contains_key("authorization") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if matches!(state.mode, Mode::PublishedSearch) {
        return Json(serde_json::from_str::<Value>(include_str!("fixtures/search.json")).unwrap())
            .into_response();
    }
    if matches!(state.mode, Mode::Limited) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("Retry-After", "45")],
            "private provider text",
        )
            .into_response();
    }
    if matches!(state.mode, Mode::Refused) || headers["authorization"] == "Bearer fixture-session-1"
    {
        return (StatusCode::UNAUTHORIZED, "private provider text").into_response();
    }
    Json(example("search")).into_response()
}

struct Harness {
    state: Arc<StateData>,
    client: SubtitlesPluginServiceClient<HttpClient>,
    uri: Uri,
    tasks: [JoinHandle<()>; 2],
}
impl Drop for Harness {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Harness {
    async fn start(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/", listener.local_addr().unwrap());
        let state = Arc::new(StateData {
            mode,
            logins: 0.into(),
            searches: 0.into(),
            redirections: 0.into(),
        });
        let upstream = Router::new()
            .route("/api/v1/login", post(login))
            .route("/api/v1/subtitles", get(search))
            .route(
                "/api/v1/infos/formats",
                get(|| async { Json(example("formats")) }),
            )
            .route(
                "/trap",
                post(|State(state): State<Arc<StateData>>| async move {
                    state.redirections.fetch_add(1, SeqCst);
                    StatusCode::BAD_REQUEST
                }),
            )
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| {
            let file = dir.path().join(name);
            fs::write(&file, format!("fixture-{name}\n")).unwrap();
            format!("file://{}", file.display())
        };
        let config = OpenSubtitlesConfig::default()
            .with_api_base_url(base)
            .with_api_key_file(&path("key"))
            .unwrap()
            .with_login_files(&path("user"), &path("password"))
            .unwrap();
        assert!(!format!("{config:?}").contains("fixture-"));
        let mounted = Router::new().nest(
            "/plugins/subtitles_opensubtitles",
            build_axum_router(config),
        );
        let service = bind_axum("127.0.0.1:0".parse().unwrap(), mounted)
            .await
            .unwrap();
        let uri: Uri = format!(
            "http://{}/plugins/subtitles_opensubtitles",
            service.local_addr()
        )
        .parse()
        .unwrap();
        let task = tokio::spawn(async move {
            service.serve_until(std::future::pending()).await.unwrap();
        });
        let client = SubtitlesPluginServiceClient::new(
            build_http_client(&uri).unwrap(),
            ClientConfig::new(uri.clone()).with_protocol(Protocol::Connect),
        );
        Self {
            state,
            client,
            uri,
            tasks: [server, task],
        }
    }
    async fn search(&self) -> Result<String, ErrorCode> {
        match self
            .client
            .search_subtitles(SearchSubtitlesRequest {
                release_title: "Sample".into(),
                ..Default::default()
            })
            .await
        {
            Ok(response) => Ok(response.into_view().to_owned_message().tracks[0]
                .track_id
                .clone()),
            Err(err) => {
                assert!(!err.to_string().contains("private provider text"));
                assert!(!err.to_string().contains("fixture-"));
                Err(err.code)
            }
        }
    }
}

#[tokio::test]
async fn published_results_follow_the_requested_language_then_trust_and_popularity() {
    let app = Harness::start(Mode::PublishedSearch).await;
    for languages in [["en", "fr"], ["fr", "en"]] {
        let tracks = app
            .client
            .search_subtitles(SearchSubtitlesRequest {
                file_name: Some("episode.mkv".into()),
                languages: languages.map(str::to_owned).to_vec(),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_view()
            .to_owned_message()
            .tracks;
        let english = ["os:1349324", "os:7703193", "os:1349583"];
        let french = ["os:1348525", "os:1348886", "os:9443515"];
        let expected = if languages[0] == "en" {
            [english, french]
        } else {
            [french, english]
        };
        assert_eq!(
            tracks
                .iter()
                .map(|t| t.track_id.as_str())
                .collect::<Vec<_>>(),
            expected.concat()
        );
    }
    assert_eq!(app.state.searches.load(SeqCst), 2);
}

#[tokio::test]
async fn concurrent_refresh_is_coalesced_and_mounted_rpcs_work() {
    let app = Harness::start(Mode::Expired).await;
    assert_plugin_conformance_uri(&app.uri).await.unwrap();
    let (a, b, c) = tokio::join!(app.search(), app.search(), app.search());
    for track in [a, b, c] {
        assert_eq!(track.unwrap(), "os:9443515");
    }
    assert_eq!(app.state.logins.load(SeqCst), 2);
    assert_eq!(app.search().await.unwrap(), "os:9443515");
    assert_eq!(app.state.logins.load(SeqCst), 2);
}

#[tokio::test]
async fn rejected_login_is_never_retried_anonymously_or_repeated() {
    let app = Harness::start(Mode::Rejected).await;
    for _ in 0..2 {
        assert_eq!(app.search().await, Err(ErrorCode::Unauthenticated));
    }
    assert_eq!(app.state.logins.load(SeqCst), 1);
    assert_eq!(app.state.searches.load(SeqCst), 0);
}

#[tokio::test]
async fn expired_session_only_retries_once() {
    let app = Harness::start(Mode::Refused).await;
    assert_eq!(app.search().await, Err(ErrorCode::Unauthenticated));
    assert_eq!(app.state.logins.load(SeqCst), 2);
    assert_eq!(app.state.searches.load(SeqCst), 2);
}

#[tokio::test]
async fn retry_after_alone_halts_requests_and_populates_a_bucket() {
    let app = Harness::start(Mode::Limited).await;
    for _ in 0..2 {
        assert_eq!(app.search().await, Err(ErrorCode::ResourceExhausted));
    }
    assert_eq!(app.state.searches.load(SeqCst), 1);
    let client = PluginServiceClient::new(
        build_http_client(&app.uri).unwrap(),
        ClientConfig::new(app.uri.clone()),
    );
    let buckets = client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .unwrap()
        .into_view()
        .to_owned_message()
        .buckets;
    assert!(
        buckets
            .iter()
            .any(|b| b.bucket_name == "opensubtitles_retry"
                && b.remaining == 0
                && b.reset_at.is_set())
    );
}

#[tokio::test]
async fn never_send_login_credentials_or_bearer_to_redirects() {
    for mode in [Mode::Redirect, Mode::ForeignLogin] {
        let app = Harness::start(mode).await;
        assert_eq!(app.search().await, Err(ErrorCode::Unavailable));
        assert_eq!(app.state.searches.load(SeqCst), 0);
        assert_eq!(app.state.redirections.load(SeqCst), 0);
    }
}
