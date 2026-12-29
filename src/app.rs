//! The app's HTTP interface: the to-do API, the sign-in routes and the page.

use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRef, FromRequestParts, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::sign_in::{Challenge, SignIn, SignInError};
use crate::store::{Store, Todo};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_TITLE_LENGTH: usize = 200; // characters

/// The page's files, compiled into the server.
const PAGE: &[(&str, &str, &str)] = &[
    ("/", "text/html; charset=utf-8", include_str!("../web/index.html")),
    ("/app.js", "text/javascript; charset=utf-8", include_str!("../web/app.js")),
    ("/api.js", "text/javascript; charset=utf-8", include_str!("../web/api.js")),
    ("/desktop.js", "text/javascript; charset=utf-8", include_str!("../web/desktop.js")),
    ("/styles.css", "text/css; charset=utf-8", include_str!("../web/styles.css")),
    ("/favicon.svg", "image/svg+xml", include_str!("../web/favicon.svg")),
];

#[derive(Clone, FromRef)]
struct App {
    store: Arc<Store>,
    /// None where there is no login
    sign_in: Option<Arc<SignIn>>,
}

pub fn router(store: Store, sign_in: Option<SignIn>) -> Router {
    let desktop_origin = sign_in.as_ref().map(|sign_in| sign_in.config.desktop_origin.clone());
    let app = App { store: Arc::new(store), sign_in: sign_in.map(Arc::new) };

    let mut router = Router::new()
        .route("/api/todos", get(list).post(create))
        .route("/api/todos/{id}", patch(update).delete(delete));

    // Another site that frames the page could trick people into clicking in it.
    let framed_by = desktop_origin.as_deref().unwrap_or("'none'");
    let policy = HeaderValue::from_str(&format!("frame-ancestors {framed_by}"))
        .expect("origins are checked when the settings are read");
    for &(path, content_type, content) in PAGE {
        let headers = [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            // Check for a new version on every visit.
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (header::CONTENT_SECURITY_POLICY, policy.clone()),
        ];
        router = router.route(path, get(async move || (headers, content)));
    }

    // Tells the page whether to sign in, and which desktop to trust for it.
    let config = json!({ "desktopOrigin": desktop_origin });
    router = router.route("/api/config", get(async move || Json(config)));

    if app.sign_in.is_some() {
        router = router
            .route("/session/begin", post(begin_session))
            .route("/session/complete", post(complete_session));
    } else {
        // With QloudOS this isn't needed: each request has a session token,
        // which a browser never sends by itself. It would also do harm, since
        // the desktop shows the page without an origin of its own.
        router = router.layer(middleware::from_fn(refuse_other_sites));
    }
    router
        .fallback(async || Error(StatusCode::NOT_FOUND, "not found".into()))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(app)
}

async fn list(
    State(store): State<Arc<Store>>,
    Owner(owner): Owner,
) -> Result<Json<Vec<Todo>>, Error> {
    Ok(Json(blocking(move || store.list(&owner)).await??))
}

async fn create(
    State(store): State<Arc<Store>>,
    Owner(owner): Owner,
    body: Bytes,
) -> Result<(StatusCode, Json<Todo>), Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        title: String,
    }
    let input: Input = read_json(&body)?;
    let title = clean_title(&input.title)?;
    let todo = blocking(move || store.create(&owner, &title)).await??;
    Ok((StatusCode::CREATED, Json(todo)))
}

async fn update(
    State(store): State<Arc<Store>>,
    Owner(owner): Owner,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Todo>, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        title: Option<String>,
        completed: Option<bool>,
    }
    let id = read_id(&id)?;
    let input: Input = read_json(&body)?;
    if input.title.is_none() && input.completed.is_none() {
        return Err(bad_request("provide a title or completed value to change"));
    }
    let title = input.title.as_deref().map(clean_title).transpose()?;
    blocking(move || store.update(&owner, id, title.as_deref(), input.completed))
        .await??
        .map(Json)
        .ok_or_else(todo_not_found)
}

async fn delete(
    State(store): State<Arc<Store>>,
    Owner(owner): Owner,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    let id = read_id(&id)?;
    if blocking(move || store.delete(&owner, id)).await?? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(todo_not_found())
    }
}

async fn begin_session(
    State(sign_in): State<Option<Arc<SignIn>>>,
) -> Result<Json<Challenge>, Error> {
    Ok(Json(sign_in.ok_or_else(signed_out)?.begin()))
}

async fn complete_session(
    State(sign_in): State<Option<Arc<SignIn>>>,
    body: Bytes,
) -> Result<Json<Value>, Error> {
    #[derive(Deserialize)]
    struct Input {
        id: String,
        code: String,
    }
    let sign_in = sign_in.ok_or_else(signed_out)?;
    let input: Input = read_json(&body)?;
    match blocking(move || sign_in.complete(&input.id, &input.code)).await? {
        Ok(token) => Ok(Json(json!({ "token": token }))),
        Err(SignInError::Refused(problem)) => {
            eprintln!("sign-in refused: {problem}");
            Err(Error(StatusCode::FORBIDDEN, "QloudOS did not sign you in to this app.".into()))
        }
        Err(SignInError::Failed(problem)) => {
            eprintln!("sign-in failed: {problem}");
            Err(Error(
                StatusCode::BAD_GATEWAY,
                "QloudOS could not be reached to sign you in.".into(),
            ))
        }
    }
}

/// Whose to-dos a request is about. Requests from people who aren't signed in
/// are turned away.
struct Owner(String);

impl FromRequestParts<App> for Owner {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Error> {
        let Some(sign_in) = &app.sign_in else {
            // Without a login, everyone shares the one list that has no owner.
            return Ok(Self(String::new()));
        };
        parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
            .and_then(|token| sign_in.user_id(token, Instant::now()))
            .map(Self)
            .ok_or_else(signed_out)
    }
}

/// Stops other websites open in the same browser from changing to-dos.
async fn refuse_other_sites(request: Request, next: Next) -> Response {
    let reads = matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if reads || is_same_site(request.headers()) {
        next.run(request).await
    } else {
        Error(StatusCode::FORBIDDEN, "requests from other websites are refused".into())
            .into_response()
    }
}

fn is_same_site(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).map(|value| value.to_str().unwrap_or_default());
    // Browsers send the first of these, and older ones only the second. Other
    // programs, such as curl, send neither.
    match (text(header::HeaderName::from_static("sec-fetch-site")), text(header::ORIGIN)) {
        (Some(site), _) => matches!(site, "same-origin" | "none"),
        (None, Some(origin)) => {
            origin.split_once("://").map(|(_, host)| host) == text(header::HOST)
        }
        (None, None) => true,
    }
}

/// Runs work that waits for the disk or the network without holding up other requests.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work).await.map_err(|error| internal(&error))
}

fn read_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|error| bad_request(format!("invalid JSON body: {error}")))
}

fn read_id(id: &str) -> Result<i64, Error> {
    id.parse()
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| bad_request("id must be a positive whole number"))
}

fn clean_title(title: &str) -> Result<String, Error> {
    let title = title.trim();
    if title.is_empty() {
        return Err(bad_request("title is required"));
    }
    if title.chars().count() > MAX_TITLE_LENGTH {
        return Err(bad_request(format!("title must be {MAX_TITLE_LENGTH} characters or fewer")));
    }
    Ok(title.to_owned())
}

/// A status, and a message that the page shows to the person.
struct Error(StatusCode, String);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        internal(&error)
    }
}

/// Hides internal details from the page and logs them instead.
fn internal(error: &dyn std::error::Error) -> Error {
    eprintln!("request failed: {error}");
    Error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error".into())
}

fn bad_request(message: impl Into<String>) -> Error {
    Error(StatusCode::BAD_REQUEST, message.into())
}

fn todo_not_found() -> Error {
    Error(StatusCode::NOT_FOUND, "todo not found".into())
}

fn signed_out() -> Error {
    Error(StatusCode::UNAUTHORIZED, "sign in first".into())
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    use super::*;
    use crate::sign_in::tests::with_fake;

    fn local_app() -> Router {
        router(Store::open(":memory:".as_ref()).unwrap(), None)
    }

    async fn send(
        app: &Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: impl ToString,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    #[tokio::test]
    async fn creates_changes_and_deletes() {
        let app = local_app();
        assert_eq!(send(&app, "GET", "/api/todos", &[], "").await, (StatusCode::OK, json!([])));

        let (status, milk) =
            send(&app, "POST", "/api/todos", &[], json!({ "title": "  Buy milk " })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(milk["title"], "Buy milk");
        assert_eq!(milk["completed"], false);
        assert!(milk["createdAt"].as_str().unwrap().ends_with('Z'), "{milk}");
        let (_, bread) = send(&app, "POST", "/api/todos", &[], json!({ "title": "Bread" })).await;

        let path = format!("/api/todos/{}", milk["id"]);
        let (status, done) = send(&app, "PATCH", &path, &[], json!({ "completed": true })).await;
        assert_eq!((status, &done["completed"]), (StatusCode::OK, &json!(true)));
        assert_eq!(done["title"], "Buy milk", "the title is kept");
        let (_, renamed) = send(&app, "PATCH", &path, &[], json!({ "title": "Oat milk" })).await;
        assert_eq!(renamed["title"], "Oat milk");
        assert_eq!(renamed["completed"], true, "completed is kept");

        let (_, all) = send(&app, "GET", "/api/todos", &[], "").await;
        assert_eq!(all, json!([bread, renamed]), "newest first");

        assert_eq!(send(&app, "DELETE", &path, &[], "").await.0, StatusCode::NO_CONTENT);
        assert_eq!(send(&app, "DELETE", &path, &[], "").await.0, StatusCode::NOT_FOUND);
        let (status, _) = send(&app, "PATCH", &path, &[], json!({ "completed": false })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn refuses_bad_input() {
        let app = local_app();
        send(&app, "POST", "/api/todos", &[], json!({ "title": "Buy milk" })).await;
        let longest = "ü".repeat(MAX_TITLE_LENGTH);
        let (status, _) = send(&app, "POST", "/api/todos", &[], json!({ "title": longest })).await;
        assert_eq!(status, StatusCode::CREATED);

        let too_long = json!({ "title": longest + "ü" }).to_string();
        for (method, path, body) in [
            ("POST", "/api/todos", "not JSON"),
            ("POST", "/api/todos", "{}"),
            ("POST", "/api/todos", r#"{"title": "a"} {"title": "b"}"#),
            ("POST", "/api/todos", r#"{"title": "a", "owner": "43"}"#),
            ("POST", "/api/todos", r#"{"title": "  "}"#),
            ("POST", "/api/todos", &too_long),
            ("PATCH", "/api/todos/1", "{}"),
            ("PATCH", "/api/todos/1", r#"{"title": ""}"#),
            ("PATCH", "/api/todos/0", r#"{"completed": true}"#),
            ("DELETE", "/api/todos/one", ""),
        ] {
            let (status, answer) = send(&app, method, path, &[], body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path} {body}");
            assert!(answer["error"].is_string(), "{method} {path} {body}: {answer}");
        }
        let huge = json!({ "title": "a".repeat(MAX_BODY_BYTES) });
        let (status, _) = send(&app, "POST", "/api/todos", &[], huge).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn refuses_other_websites_without_a_login() {
        let app = local_app();
        for (headers, want) in [
            (vec![("sec-fetch-site", "same-origin")], StatusCode::CREATED),
            (vec![("sec-fetch-site", "cross-site")], StatusCode::FORBIDDEN),
            (vec![("sec-fetch-site", "same-site")], StatusCode::FORBIDDEN),
            (vec![("origin", "http://127.0.0.1:8080")], StatusCode::CREATED),
            (vec![("origin", "https://evil.example")], StatusCode::FORBIDDEN),
            (vec![("origin", "null")], StatusCode::FORBIDDEN),
        ] {
            let sent = [&headers[..], &[("host", "127.0.0.1:8080")]].concat();
            let (status, _) = send(&app, "POST", "/api/todos", &sent, r#"{"title": "a"}"#).await;
            assert_eq!(status, want, "{headers:?}");
        }
    }

    #[tokio::test]
    async fn serves_the_page_to_the_desktop_alone() {
        let hosted = router(
            Store::open(":memory:".as_ref()).unwrap(),
            Some(with_fake((StatusCode::OK, json!({ "id": "42" }))).await),
        );
        for (app, desktop, policy) in [
            (local_app(), Value::Null, "frame-ancestors 'none'"),
            (hosted, json!("https://app.example.com"), "frame-ancestors https://app.example.com"),
        ] {
            let request = Request::get("/").body(Body::empty()).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-security-policy"], policy);
            let (_, config) = send(&app, "GET", "/api/config", &[], "").await;
            assert_eq!(config["desktopOrigin"], desktop);
        }
    }

    /// Signs in as the person that the fake QloudOS answers, and returns their
    /// Authorization header.
    async fn authorization(app: &Router) -> String {
        let (_, begun) = send(app, "POST", "/session/begin", &[], "").await;
        let code = format!("code-for-{}", begun["challenge"].as_str().unwrap());
        let input = json!({ "id": begun["id"], "code": code });
        let (status, done) = send(app, "POST", "/session/complete", &[], input).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        format!("Bearer {}", done["token"].as_str().unwrap())
    }

    #[tokio::test]
    async fn gives_everyone_a_list_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("todos.db");
        let mut lists = Vec::new();
        for (user_id, title) in [("42", "Anna's"), ("43", "Ben's")] {
            let sign_in = with_fake((StatusCode::OK, json!({ "id": user_id }))).await;
            let app = router(Store::open(&path).unwrap(), Some(sign_in));
            for headers in [vec![], vec![("authorization", "Bearer made-up")]] {
                let (status, _) = send(&app, "GET", "/api/todos", &headers, "").await;
                assert_eq!(status, StatusCode::UNAUTHORIZED);
            }

            let authorization = authorization(&app).await;
            let signed_in = [("authorization", authorization.as_str())];
            // Inside the desktop, the page's requests look cross-site.
            let headers = [&signed_in[..], &[("sec-fetch-site", "cross-site")]].concat();
            send(&app, "POST", "/api/todos", &headers, json!({ "title": title })).await;
            let (_, list) = send(&app, "GET", "/api/todos", &signed_in, "").await;
            assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
            assert_eq!(list[0]["title"], title);
            lists.push(list);

            // Ben can't touch Anna's to-do.
            if user_id == "43" {
                let path = format!("/api/todos/{}", lists[0][0]["id"]);
                let change = json!({ "completed": true });
                let (status, _) = send(&app, "PATCH", &path, &signed_in, change).await;
                assert_eq!(status, StatusCode::NOT_FOUND);
                let (status, _) = send(&app, "DELETE", &path, &signed_in, "").await;
                assert_eq!(status, StatusCode::NOT_FOUND);
            }
        }
    }

    #[tokio::test]
    async fn turns_away_failed_sign_ins() {
        let anna = || (StatusCode::OK, json!({ "id": "42" }));
        for (name, me, own_code, want) in [
            ("a code of another sign-in", anna(), false, StatusCode::FORBIDDEN),
            (
                "the app is not given to the person",
                (StatusCode::FORBIDDEN, json!({ "code": "app_not_granted" })),
                true,
                StatusCode::FORBIDDEN,
            ),
            (
                "QloudOS is failing",
                (StatusCode::SERVICE_UNAVAILABLE, Value::Null),
                true,
                StatusCode::BAD_GATEWAY,
            ),
            ("no ID", (StatusCode::OK, json!({ "id": "" })), true, StatusCode::BAD_GATEWAY),
        ] {
            let app = router(Store::open(":memory:".as_ref()).unwrap(), Some(with_fake(me).await));
            let (_, begun) = send(&app, "POST", "/session/begin", &[], "").await;
            let (_, other) = send(&app, "POST", "/session/begin", &[], "").await;
            let challenge = if own_code { &begun["challenge"] } else { &other["challenge"] };
            let code = format!("code-for-{}", challenge.as_str().unwrap());
            let input = json!({ "id": begun["id"], "code": code });
            let (status, answer) = send(&app, "POST", "/session/complete", &[], input).await;
            assert_eq!(status, want, "{name}");
            assert!(answer["error"].is_string() && answer["token"].is_null(), "{name}: {answer}");
        }
    }
}
