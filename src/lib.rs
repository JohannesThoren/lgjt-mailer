// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

//! lgjt mailer: HTTP-API och webbgränssnitt.
pub mod db;
pub mod mail;
pub mod template;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use lettre::Address;
use lettre::message::Mailbox;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const MAX_RECIPIENTS: usize = 500;
const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);

pub struct Inner {
    db: Mutex<Connection>,
    sessions: Mutex<HashMap<String, Instant>>,
    login_lock: tokio::sync::Mutex<()>,
    password_hash: String,
    cookie_secure: bool,
    pub smtp: mail::Smtp,
    pub from: Mailbox,
    allowed_from: Vec<String>,
    pub send_interval: Duration,
    pub wake: tokio::sync::Notify,
}

impl Inner {
    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub type App = Arc<Inner>;

pub struct Config {
    pub database: String,
    pub admin_password: String,
    pub cookie_secure: bool,
    pub from: String,
    /// Fler tillåtna avsändare: adresser eller "@domän". `from` är alltid tillåten.
    pub allowed_from: Vec<String>,
    pub send_interval: Duration,
    pub smtp: mail::SmtpConfig,
}

pub fn build(cfg: Config) -> Result<App, String> {
    Ok(Arc::new(Inner {
        db: Mutex::new(
            db::open(&cfg.database).map_err(|e| format!("databas {}: {e}", cfg.database))?,
        ),
        sessions: Mutex::default(),
        login_lock: Default::default(),
        password_hash: db::hash(&cfg.admin_password),
        cookie_secure: cfg.cookie_secure,
        allowed_from: cfg
            .allowed_from
            .iter()
            .map(|a| a.trim().to_lowercase())
            .filter(|a| !a.is_empty())
            .collect(),
        smtp: mail::transport(&cfg.smtp)?,
        from: cfg.from.parse().map_err(|e| format!("MAIL_FROM: {e}"))?,
        send_interval: cfg.send_interval,
        wake: Default::default(),
    }))
}

struct Error(StatusCode, String);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        eprintln!("databas: {e}");
        Error(StatusCode::INTERNAL_SERVER_ERROR, "databasfel".into())
    }
}

type ApiResult<T> = std::result::Result<T, Error>;

fn bad(msg: impl Into<String>) -> Error {
    Error(StatusCode::BAD_REQUEST, msg.into())
}

fn unauthorized() -> Error {
    Error(
        StatusCode::UNAUTHORIZED,
        "inte inloggad eller ogiltig nyckel".into(),
    )
}

fn token() -> String {
    rand::random::<[u8; 32]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn api_key(app: &App, h: &HeaderMap) -> ApiResult<i64> {
    let token = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    match token {
        Some(t) => db::find_key(&app.db(), t)?.ok_or_else(unauthorized),
        None => Err(unauthorized()),
    }
}

fn session_token(h: &HeaderMap) -> Option<&str> {
    h.get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| c.trim().strip_prefix("session="))
}

fn session(app: &App, h: &HeaderMap) -> ApiResult<()> {
    let sessions = app.sessions.lock().unwrap_or_else(|e| e.into_inner());
    match session_token(h).and_then(|t| sessions.get(t)) {
        Some(created) if created.elapsed() < SESSION_TTL => Ok(()),
        _ => Err(unauthorized()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    from: Option<String>,
    to: Vec<String>,
    subject: Option<String>,
    /// Namnet på en mall. `vars` fyller i dess `{{variabler}}`.
    template: Option<String>,
    #[serde(default)]
    vars: HashMap<String, String>,
    text: Option<String>,
    html: Option<String>,
}

/// Avsändaren för ett utskick: den begärda om den är tillåten, annars standard.
fn sender(app: &App, requested: Option<&str>) -> ApiResult<Mailbox> {
    let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(app.from.clone());
    };
    let from: Mailbox = match raw.parse() {
        Ok(m) if !raw.chars().any(char::is_control) => m,
        _ => return Err(bad(format!("ogiltig avsändare: {raw}"))),
    };
    let address = from.email.to_string().to_lowercase();
    let domain = format!("@{}", from.email.domain().to_lowercase());
    let default = app.from.email.to_string().to_lowercase();
    if address == default
        || app
            .allowed_from
            .iter()
            .any(|a| *a == address || *a == domain)
    {
        Ok(from)
    } else {
        Err(Error(
            StatusCode::FORBIDDEN,
            format!("avsändaren {address} är inte tillåten"),
        ))
    }
}

fn enqueue(app: &App, req: SendRequest, key: Option<i64>) -> ApiResult<Response> {
    let (subject, text, html) = match &req.template {
        None => (req.subject.unwrap_or_default(), req.text, req.html),
        Some(name) => {
            if req.text.is_some() || req.html.is_some() {
                return Err(bad("ange antingen en mall eller text/html"));
            }
            let t = db::template(&app.db(), name)?
                .ok_or_else(|| bad(format!("mallen {name} finns inte")))?;
            let subject = req
                .subject
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(t.subject);
            let sources = [Some(subject.as_str()), t.text.as_deref(), t.html.as_deref()];
            let missing: Vec<_> = template::variables(sources.into_iter().flatten())
                .into_iter()
                .filter(|v| !req.vars.contains_key(v))
                .collect();
            if !missing.is_empty() {
                return Err(bad(format!("variabler saknas: {}", missing.join(", "))));
            }
            (
                template::render(&subject, &req.vars, false),
                t.text.map(|s| template::render(&s, &req.vars, false)),
                t.html.map(|s| template::render(&s, &req.vars, true)),
            )
        }
    };
    let subject = subject.trim();
    if subject.is_empty() || subject.chars().any(char::is_control) {
        return Err(bad("ämne saknas eller innehåller styrtecken"));
    }
    let text = text.filter(|s| !s.trim().is_empty());
    let html = html.filter(|s| !s.trim().is_empty());
    if text.is_none() && html.is_none() {
        return Err(bad("ange text eller html"));
    }
    let mut seen = HashSet::new();
    let mut to = Vec::new();
    for raw in &req.to {
        let email = raw.trim();
        if email.parse::<Address>().is_err() {
            return Err(bad(format!("ogiltig adress: {email}")));
        }
        if seen.insert(email.to_lowercase()) {
            to.push(email.to_string());
        }
    }
    if to.is_empty() || to.len() > MAX_RECIPIENTS {
        return Err(bad(format!("ange 1–{MAX_RECIPIENTS} mottagare")));
    }
    let from = sender(app, req.from.as_deref())?.to_string();
    let id = db::enqueue(
        &mut app.db(),
        &from,
        subject,
        text.as_deref(),
        html.as_deref(),
        &to,
        key,
    )?;
    app.wake.notify_one();
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "id": id, "recipients": to.len() })),
    )
        .into_response())
}

fn status(app: &App, id: i64, key: Option<i64>) -> ApiResult<Response> {
    let c = app.db();
    let summary = db::summaries(&c, key, Some(id))?
        .pop()
        .ok_or_else(|| Error(StatusCode::NOT_FOUND, "finns inte".into()))?;
    Ok(Json(json!({ "message": summary, "recipients": db::recipients(&c, id)? })).into_response())
}

async fn api_send(
    State(app): State<App>,
    h: HeaderMap,
    Json(req): Json<SendRequest>,
) -> ApiResult<Response> {
    let key = api_key(&app, &h)?;
    enqueue(&app, req, Some(key))
}

async fn api_status(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    let key = api_key(&app, &h)?;
    status(&app, id, Some(key))
}

#[derive(Deserialize)]
struct Login {
    password: String,
}

async fn login(State(app): State<App>, Json(req): Json<Login>) -> ApiResult<Response> {
    // Ett försök i taget, och fel lösenord kostar en sekund.
    let _turn = app.login_lock.lock().await;
    if db::hash(&req.password) != app.password_hash {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return Err(Error(StatusCode::UNAUTHORIZED, "fel lösenord".into()));
    }
    let t = token();
    let mut sessions = app.sessions.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|_, created| created.elapsed() < SESSION_TTL);
    sessions.insert(t.clone(), Instant::now());
    let secure = if app.cookie_secure { "; Secure" } else { "" };
    let cookie = format!(
        "session={t}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{secure}",
        SESSION_TTL.as_secs()
    );
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

async fn logout(State(app): State<App>, h: HeaderMap) -> Response {
    if let Some(t) = session_token(&h) {
        app.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(t);
    }
    (
        [(header::SET_COOKIE, "session=; Path=/; Max-Age=0")],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

async fn ui_send(
    State(app): State<App>,
    h: HeaderMap,
    Json(req): Json<SendRequest>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    enqueue(&app, req, None)
}

async fn ui_config(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    session(&app, &h)?;
    Ok(
        Json(json!({ "from": app.from.to_string(), "allowed_from": app.allowed_from }))
            .into_response(),
    )
}

async fn ui_messages(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    session(&app, &h)?;
    let list = db::summaries(&app.db(), None, None)?;
    Ok(Json(list).into_response())
}

async fn ui_message(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    status(&app, id, None)
}

/// Mallarna med sina variabelnamn.
fn template_list(app: &App) -> ApiResult<Response> {
    let list = db::templates(&app.db())?;
    let list: Vec<_> = list
        .into_iter()
        .map(|t| {
            let sources = [Some(t.subject.as_str()), t.text.as_deref(), t.html.as_deref()];
            let variables = template::variables(sources.into_iter().flatten());
            json!({ "id": t.id, "name": t.name, "subject": t.subject, "text": t.text, "html": t.html, "variables": variables })
        })
        .collect();
    Ok(Json(list).into_response())
}

async fn api_templates(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    api_key(&app, &h)?;
    template_list(&app)
}

async fn ui_templates(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    session(&app, &h)?;
    template_list(&app)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateRequest {
    name: String,
    subject: String,
    text: Option<String>,
    html: Option<String>,
}

fn save_template(app: &App, id: Option<i64>, req: TemplateRequest) -> ApiResult<Response> {
    let (name, subject) = (req.name.trim(), req.subject.trim());
    if name.is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
        return Err(bad("ange ett namn (högst 100 tecken)"));
    }
    if subject.is_empty() || subject.chars().any(char::is_control) {
        return Err(bad("ämne saknas eller innehåller styrtecken"));
    }
    let text = req.text.filter(|s| !s.trim().is_empty());
    let html = req.html.filter(|s| !s.trim().is_empty());
    if text.is_none() && html.is_none() {
        return Err(bad("ange text eller html"));
    }
    match db::save_template(
        &app.db(),
        id,
        name,
        subject,
        text.as_deref(),
        html.as_deref(),
    ) {
        Ok(Some(id)) => Ok((StatusCode::OK, Json(json!({ "id": id }))).into_response()),
        Ok(None) => Err(Error(StatusCode::NOT_FOUND, "finns inte".into())),
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) => {
            Err(Error(
                StatusCode::CONFLICT,
                format!("det finns redan en mall som heter {name}"),
            ))
        }
        Err(e) => Err(e.into()),
    }
}

async fn ui_add_template(
    State(app): State<App>,
    h: HeaderMap,
    Json(req): Json<TemplateRequest>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    save_template(&app, None, req)
}

async fn ui_update_template(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<TemplateRequest>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    save_template(&app, Some(id), req)
}

async fn ui_delete_template(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    db::delete_template(&app.db(), id)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct Preview {
    subject: String,
    text: String,
    html: String,
    vars: HashMap<String, String>,
}

/// Förhandsvisning av en mall, även en som inte är sparad. Skickar ingenting.
async fn ui_preview(
    State(app): State<App>,
    h: HeaderMap,
    Json(p): Json<Preview>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    Ok(Json(json!({
        "subject": template::render(&p.subject, &p.vars, false),
        "text": template::render(&p.text, &p.vars, false),
        "html": template::render(&p.html, &p.vars, true),
        "variables": template::variables([p.subject.as_str(), &p.text, &p.html]),
    }))
    .into_response())
}

async fn ui_keys(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    session(&app, &h)?;
    let keys = db::keys(&app.db())?;
    Ok(Json(keys).into_response())
}

#[derive(Deserialize)]
struct NewKey {
    name: String,
}

async fn ui_add_key(
    State(app): State<App>,
    h: HeaderMap,
    Json(req): Json<NewKey>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    let name = req.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(bad("ange ett namn (högst 100 tecken)"));
    }
    let key = format!("lgm_{}", token());
    db::add_key(&app.db(), name, &key)?;
    Ok((StatusCode::CREATED, Json(json!({ "key": key }))).into_response())
}

async fn ui_revoke_key(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    session(&app, &h)?;
    db::revoke_key(&app.db(), id)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

macro_rules! asset {
    ($file:literal, $mime:literal) => {
        get(|| async {
            (
                [(header::CONTENT_TYPE, $mime)],
                include_str!(concat!("../static/", $file)),
            )
        })
    };
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", asset!("index.html", "text/html; charset=utf-8"))
        .route(
            "/app.js",
            asset!("app.js", "text/javascript; charset=utf-8"),
        )
        .route("/lgjt.css", asset!("lgjt.css", "text/css; charset=utf-8"))
        .route("/core.css", asset!("core.css", "text/css; charset=utf-8"))
        .route(
            "/utilities.css",
            asset!("utilities.css", "text/css; charset=utf-8"),
        )
        .route("/app.css", asset!("app.css", "text/css; charset=utf-8"))
        .route(
            "/logo.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], mail::LOGO) }),
        )
        .route("/health", get(|| async { "ok" }))
        .route("/api/send", post(api_send))
        .route("/api/messages/{id}", get(api_status))
        .route("/api/templates", get(api_templates))
        .route("/ui/templates", get(ui_templates).post(ui_add_template))
        .route(
            "/ui/templates/{id}",
            put(ui_update_template).delete(ui_delete_template),
        )
        .route("/ui/preview", post(ui_preview))
        .route("/ui/login", post(login))
        .route("/ui/logout", post(logout))
        .route("/ui/send", post(ui_send))
        .route("/ui/config", get(ui_config))
        .route("/ui/messages", get(ui_messages))
        .route("/ui/messages/{id}", get(ui_message))
        .route("/ui/keys", get(ui_keys).post(ui_add_key))
        .route("/ui/keys/{id}", delete(ui_revoke_key))
        .with_state(app)
}
