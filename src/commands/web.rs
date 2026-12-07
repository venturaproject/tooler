use crate::{
    commands::play::{self, Playbook},
    context::Context,
    project,
};
use anyhow::{Context as _, Result, bail};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};

const MAX_PLAYBOOK_BYTES: u64 = 1024 * 1024;

#[derive(Args)]
pub struct WebArgs {
    /// Loopback address for the local web console
    #[arg(long, default_value = "127.0.0.1:8643")]
    pub bind: String,
}

struct WebState {
    project_root: PathBuf,
    playbooks_dir: PathBuf,
    context: Context,
}

struct ApiSecurity {
    token: String,
    host: String,
    origin: String,
}

#[derive(Serialize)]
struct PlaybookSummary {
    id: String,
    file_name: String,
    name: String,
    description: Option<String>,
    task_count: usize,
    modified_at: Option<String>,
    valid: bool,
    error: Option<String>,
}

struct PlaybookFile {
    id: String,
    path: PathBuf,
}

pub fn run(args: WebArgs, ctx: &Context) -> Result<()> {
    let (_, project_root) = project::load()?;
    let playbooks_dir = project_root.join("playbooks");
    let addr: SocketAddr = args
        .bind
        .parse()
        .with_context(|| format!("invalid --bind address '{}'", args.bind))?;
    if !addr.ip().is_loopback() {
        bail!(
            "tooler web only accepts loopback addresses; refusing to expose the console on {addr}"
        );
    }

    let mut token_bytes = [0u8; 32];
    getrandom::fill(&mut token_bytes)
        .map_err(|error| anyhow::anyhow!("could not generate a local UI session token: {error}"))?;
    let token = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        token_bytes,
    );

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let actual_addr = listener.local_addr()?;
        let host = format_host(actual_addr);
        let origin = format!("http://{host}");
        let security = Arc::new(ApiSecurity {
            token: token.clone(),
            host: host.clone(),
            origin,
        });
        let state = Arc::new(WebState {
            project_root,
            playbooks_dir,
            context: Context::new(ctx.output, ctx.profile.clone(), ctx.config.clone()),
        });
        let api = Router::new()
            .route("/health", get(health))
            .route("/schema", get(schema))
            .route("/playbooks", get(list_playbooks))
            .route("/playbooks/{id}", get(playbook_detail))
            .route("/playbooks/{id}/lint", get(lint_playbook))
            .route("/history", get(list_history))
            .with_state(state)
            .layer(middleware::from_fn_with_state(security, authorize_api));
        let app = Router::new()
            .route("/", get(index))
            .route("/favicon.svg", get(favicon))
            .route("/assets/app.js", get(app_js))
            .route("/assets/app.css", get(app_css))
            .nest("/api/v1", api)
            .layer(middleware::from_fn(security_headers));

        eprintln!("tooler web: local read-only console at http://{host}/#token={token}");
        eprintln!("tooler web: project playbooks are inspected only; task execution is disabled");
        axum::serve(listener, app).await?;
        anyhow::Ok(())
    })
}

fn format_host(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => v4.to_string(),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
    }
}

async fn index() -> impl IntoResponse {
    Html(include_str!("../../web/dist/index.html"))
}

async fn favicon() -> Response {
    asset(
        "image/svg+xml",
        include_bytes!("../../web/dist/favicon.svg"),
    )
}

async fn app_js() -> Response {
    asset(
        "text/javascript; charset=utf-8",
        include_bytes!("../../web/dist/assets/app.js"),
    )
}

async fn app_css() -> Response {
    asset(
        "text/css; charset=utf-8",
        include_bytes!("../../web/dist/assets/app.css"),
    )
}

fn asset(content_type: &'static str, bytes: &'static [u8]) -> Response {
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn security_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

async fn authorize_api(
    State(expected): State<Arc<ApiSecurity>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let host_ok = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        == Some(expected.host.as_str());
    let origin_ok = match request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        Some(origin) => origin == expected.origin,
        None => {
            request
                .headers()
                .get("sec-fetch-site")
                .and_then(|value| value.to_str().ok())
                == Some("same-origin")
        }
    };
    let token_ok = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.token.as_bytes()));
    if host_ok && origin_ok && token_ok {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok", "mode": "read-only"}))
}

async fn schema() -> Json<serde_json::Value> {
    let schema = schemars::schema_for!(Playbook);
    Json(serde_json::to_value(schema).unwrap_or(serde_json::Value::Null))
}

#[derive(Deserialize)]
struct HistoryQueryParams {
    limit: Option<u32>,
    command: Option<String>,
    failed: Option<bool>,
    playbook: Option<String>,
}

async fn list_history(
    Query(query): Query<HistoryQueryParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let handler = crate::history::ListHistoryHandler::new(Arc::new(
        crate::history::SqliteHistoryReadRepository,
    ));
    let runs = handler
        .handle(crate::history::ListHistoryQuery {
            limit: query.limit.unwrap_or(100).clamp(1, 1000),
            command: query.command.filter(|command| !command.is_empty()),
            failed: query.failed.unwrap_or(false),
            playbook: query.playbook.filter(|playbook| !playbook.is_empty()),
        })
        .map_err(|error| {
            eprintln!("tooler web: could not read command history: {error:#}");
            ApiError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                message: "Command history could not be read.".into(),
            }
        })?;
    Ok(Json(serde_json::json!({"runs": runs})))
}

async fn list_playbooks(State(state): State<Arc<WebState>>) -> Json<serde_json::Value> {
    let mut summaries = Vec::new();
    for entry in read_playbook_files(&state.playbooks_dir) {
        let modified_at = std::fs::metadata(&entry.path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .map(chrono::DateTime::<chrono::Utc>::from)
            .map(|modified| modified.to_rfc3339());
        let (name, description, task_count, valid, error) =
            match read_playbook(&entry.path).map(|pb| {
                let name = pb.name;
                let description = pb.description;
                let count = pb.tasks.len();
                (name, description, count)
            }) {
                Ok((name, description, count)) => (name, description, count, true, None),
                Err(error) => (entry.id.clone(), None, 0, false, Some(error.message)),
            };
        summaries.push(PlaybookSummary {
            id: entry.id,
            file_name: entry
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
            name,
            description,
            task_count,
            modified_at,
            valid,
            error,
        });
    }
    Json(serde_json::json!({
        "project_root": state.project_root,
        "playbooks_dir": state.playbooks_dir,
        "playbooks": summaries,
    }))
}

async fn playbook_detail(
    State(state): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let path = find_playbook(&state.playbooks_dir, &id)?;
    let playbook = read_playbook(&path)?;
    let tasks = play::build_task_list(&playbook.tasks);
    let mut parameters = playbook
        .params
        .iter()
        .map(|(name, spec)| {
            let param_type = match &spec.param_type {
                play::ParamType::String => "string",
                play::ParamType::Number => "number",
                play::ParamType::Boolean => "boolean",
            };
            serde_json::json!({
                "name": name,
                "type": param_type,
                "description": spec.description,
                "required": spec.required,
            })
        })
        .collect::<Vec<_>>();
    parameters.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(Json(serde_json::json!({
        "id": id,
        "name": playbook.name,
        "description": playbook.description,
        "tasks": tasks,
        "parameters": parameters,
    })))
}

async fn lint_playbook(
    State(state): State<Arc<WebState>>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let path = find_playbook(&state.playbooks_dir, &id)?;
    let playbook = read_playbook(&path)?;
    let dir = path.parent().unwrap_or(FsPath::new("."));
    let findings = play::lint_playbook(&playbook, dir, &state.project_root, &state.context)
        .into_iter()
        .map(|finding| {
            serde_json::json!({
                "task": finding.task,
                "message": finding.message,
                "severity": finding.severity,
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(serde_json::json!({"findings": findings})))
}

fn read_playbook_files(directory: &FsPath) -> Vec<PlaybookFile> {
    let Ok(canonical_dir) = directory.canonicalize() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&canonical_dir) else {
        return Vec::new();
    };
    let mut files = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("yml" | "yaml")
            ) {
                return None;
            }
            let canonical = path.canonicalize().ok()?;
            if canonical.parent() != Some(canonical_dir.as_path())
                || std::fs::metadata(&canonical).ok()?.len() > MAX_PLAYBOOK_BYTES
            {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_string();
            Some(PlaybookFile {
                id,
                path: canonical,
            })
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| {
        a.id.cmp(&b.id).then_with(|| {
            let a_yaml = a
                .path
                .extension()
                .is_some_and(|extension| extension == "yml");
            let b_yaml = b
                .path
                .extension()
                .is_some_and(|extension| extension == "yml");
            b_yaml.cmp(&a_yaml)
        })
    });
    files.dedup_by(|a, b| a.id == b.id);
    files
}

fn find_playbook(directory: &FsPath, id: &str) -> Result<PathBuf, ApiError> {
    if id.is_empty() {
        return Err(ApiError::not_found());
    }
    read_playbook_files(directory)
        .into_iter()
        .find(|file| file.id == id)
        .map(|file| file.path)
        .ok_or_else(ApiError::not_found)
}

fn read_playbook(path: &FsPath) -> Result<Playbook, ApiError> {
    let metadata = std::fs::metadata(path).map_err(|_| ApiError::not_found())?;
    if metadata.len() > MAX_PLAYBOOK_BYTES {
        return Err(ApiError::bad_request(
            "Playbook exceeds the 1 MiB inspection limit.",
        ));
    }
    let content = std::fs::read_to_string(path)
        .map_err(|_| ApiError::bad_request("Playbook could not be read as UTF-8 text."))?;
    serde_yaml::from_str(&content).map_err(|error| {
        let message = error
            .location()
            .map(|location| {
                format!(
                    "Invalid playbook YAML at line {}, column {}.",
                    location.line(),
                    location.column()
                )
            })
            .unwrap_or_else(|| "Playbook YAML is invalid or uses unsupported fields.".into());
        ApiError::bad_request(message)
    })
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: "Playbook not found.".into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({"error": self.message})),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tower::ServiceExt;

    #[tokio::test]
    async fn favicon_is_served_as_svg() {
        let app = Router::new().route("/favicon.svg", get(favicon));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/favicon.svg")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/svg+xml"
        );
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("<svg"));
    }

    #[test]
    fn constant_time_eq_requires_equal_bytes() {
        assert!(constant_time_eq(b"token", b"token"));
        assert!(!constant_time_eq(b"token", b"Token"));
        assert!(!constant_time_eq(b"token", b"token-long"));
    }

    #[test]
    fn rejects_unsafe_playbook_ids() {
        for id in ["../secret", "sub/file", "", "with space"] {
            assert!(find_playbook(FsPath::new("/not-used"), id).is_err());
        }
    }

    #[test]
    fn playbook_scan_only_returns_small_direct_children() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("safe.yml"), "name: Safe\ntasks: []\n").unwrap();
        std::fs::write(
            directory.path().join("too-large.yaml"),
            vec![b' '; MAX_PLAYBOOK_BYTES as usize + 1],
        )
        .unwrap();
        std::fs::write(directory.path().join("ignored.txt"), "not yaml").unwrap();
        let files = read_playbook_files(directory.path());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].id, "safe");
    }

    #[tokio::test]
    async fn api_requires_token_and_same_origin() {
        let security = Arc::new(ApiSecurity {
            token: "test-token".into(),
            host: "127.0.0.1:8643".into(),
            origin: "http://127.0.0.1:8643".into(),
        });
        let app = Router::new()
            .route("/api", get(|| async { StatusCode::NO_CONTENT }))
            .layer(middleware::from_fn_with_state(security, authorize_api));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api")
                    .header(header::HOST, "127.0.0.1:8643")
                    .header(header::ORIGIN, "http://127.0.0.1:8643")
                    .header(header::AUTHORIZATION, "Bearer test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api")
                    .header(header::HOST, "127.0.0.1:8643")
                    .header(header::ORIGIN, "http://evil.example")
                    .header(header::AUTHORIZATION, "Bearer test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api")
                    .header(header::HOST, "127.0.0.1:8643")
                    .header(header::ORIGIN, "http://127.0.0.1:8643")
                    .header(header::AUTHORIZATION, "Bearer wrong-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn playbook_handlers_return_only_safe_inspection_data() {
        let directory = tempfile::tempdir().unwrap();
        let playbooks_dir = directory.path().join("playbooks");
        std::fs::create_dir(&playbooks_dir).unwrap();
        std::fs::write(
            playbooks_dir.join("demo.yml"),
            "name: Demo\ndescription: Safe inspection\nparams:\n  env:\n    type: string\n    required: true\n    default: production\ntasks:\n  - name: print message\n    debug: '{{missing}}'\n",
        )
        .unwrap();
        std::fs::write(playbooks_dir.join("broken.yml"), "name: Broken\ntasks: [\n").unwrap();
        let context = Context::new(
            crate::output::OutputFormat::Plain,
            "default".into(),
            crate::config::Config::default(),
        );
        let state = Arc::new(WebState {
            project_root: directory.path().to_path_buf(),
            playbooks_dir,
            context,
        });

        let Json(list) = list_playbooks(State(state.clone())).await;
        let demo = list["playbooks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "demo")
            .unwrap();
        assert_eq!(demo["name"], "Demo");
        assert_eq!(demo["task_count"], 1);
        assert!(demo["modified_at"].as_str().is_some());
        assert_eq!(
            list["project_root"],
            directory.path().to_string_lossy().as_ref()
        );
        let broken = list["playbooks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "broken")
            .unwrap();
        assert_eq!(broken["file_name"], "broken.yml");
        assert_eq!(broken["valid"], false);
        assert!(broken["error"].as_str().unwrap().contains("line"));

        let Json(detail) = playbook_detail(State(state.clone()), Path("demo".into()))
            .await
            .unwrap();
        assert_eq!(detail["tasks"][0]["name"], "print message");
        assert_eq!(detail["tasks"][0]["action"], "debug");
        assert!(detail["tasks"][0].get("debug").is_none());
        assert_eq!(detail["parameters"][0]["name"], "env");
        assert_eq!(detail["parameters"][0]["type"], "string");
        assert!(detail["parameters"][0].get("default").is_none());

        let Json(lint) = lint_playbook(State(state), Path("demo".into()))
            .await
            .unwrap();
        assert!(lint["findings"].is_array());
        assert_eq!(lint["findings"][0]["severity"], "recommendation");
    }

    #[cfg(unix)]
    #[test]
    fn playbook_scan_rejects_symlinks_outside_the_project() {
        let directory = tempfile::tempdir().unwrap();
        let playbooks = directory.path().join("playbooks");
        let outside = directory.path().join("outside.yml");
        std::fs::create_dir(&playbooks).unwrap();
        std::fs::write(&outside, "name: Outside\ntasks: []\n").unwrap();
        std::os::unix::fs::symlink(&outside, playbooks.join("linked.yml")).unwrap();

        assert!(read_playbook_files(&playbooks).is_empty());
    }
}
