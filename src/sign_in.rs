//! Exchanges sign-in codes from the QloudOS desktop for sessions, as the QloudOS
//! developer documentation describes under "Without the SDK".
//!
//! The page can't use cookies inside the desktop, so it keeps its session token
//! in memory and sends it in the Authorization header.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use p256::ecdsa::Signature;
use p256::ecdsa::signature::Signer;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use ureq::http::Response;
use ureq::{Agent, Body};

use crate::config::Config;

/// A person's QloudOS token lasts this long. Our session ends with it, and the
/// page signs in again, so someone who loses access is soon shut out.
const MAX_SESSION: Duration = Duration::from_secs(10 * 60);

const MAX_RESPONSE_BYTES: u64 = 1 << 20;

pub struct SignIn {
    pub config: Config,
    http: Agent,
    /// Derives PKCE verifiers
    secret: [u8; 32],
    /// By session token
    sessions: Mutex<HashMap<String, Session>>,
}

struct Session {
    user_id: String,
    expires: Instant,
}

/// What the page needs to ask the desktop for a sign-in code. Only this server
/// can redeem a code for the challenge.
#[derive(Serialize)]
pub struct Challenge {
    pub id: String,
    pub challenge: String,
}

#[derive(Debug)]
pub enum SignInError {
    /// QloudOS answered, but would not sign the person in.
    Refused(String),
    /// QloudOS gave no usable answer.
    Failed(String),
}

impl SignIn {
    pub fn new(config: Config) -> Self {
        let http = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .build()
            .into();
        Self { config, http, secret: random(), sessions: Mutex::default() }
    }

    pub fn begin(&self) -> Challenge {
        let id = random_token();
        let challenge = encode(Sha256::digest(self.verifier(&id)));
        Challenge { id, challenge }
    }

    /// Redeems a sign-in code and returns the token of a new session. This
    /// waits for QloudOS.
    pub fn complete(&self, id: &str, code: &str) -> Result<String, SignInError> {
        let (user_id, lifetime) = self.redeem(code, &self.verifier(id))?;
        Ok(self.start_session(user_id, lifetime, Instant::now()))
    }

    /// The QloudOS ID of the person whose session `token` names.
    pub fn user_id(&self, token: &str, now: Instant) -> Option<String> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions.get(token)?;
        (now < session.expires).then(|| session.user_id.clone())
    }

    fn start_session(&self, user_id: String, lifetime: Duration, now: Instant) -> String {
        let token = random_token();
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, session| now < session.expires);
        sessions.insert(token.clone(), Session { user_id, expires: now + lifetime });
        token
    }

    /// Derives the PKCE verifier of a sign-in, so that unfinished sign-ins take
    /// up no memory.
    fn verifier(&self, id: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC takes any key");
        mac.update(id.as_bytes());
        encode(mac.finalize().into_bytes())
    }

    /// Exchanges a sign-in code for the person's ID, and how long their session may last.
    fn redeem(&self, code: &str, verifier: &str) -> Result<(String, Duration), SignInError> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
            #[serde(default)]
            expires_in: u64,
        }
        #[derive(Deserialize)]
        struct Me {
            id: String,
        }

        let token_url = format!("{}/oauth2/token", self.config.auth_url);
        let token: Token = read_answer(
            "redeem code",
            self.http.post(&token_url).send_form([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", &format!("{}/qloudos/callback", self.config.app_origin)),
                ("client_id", &self.config.client_id),
                ("client_assertion_type", "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
                ("client_assertion", &self.client_assertion(&token_url)),
            ]),
        )?;
        let me: Me = read_answer(
            "read person",
            self.http
                .get(format!("{}/v1/me", self.config.qonnector_url))
                .header("Authorization", format!("Bearer {}", token.access_token))
                .call(),
        )?;
        // An empty ID would be the owner of the list that is shared without a login.
        if me.id.is_empty() {
            return Err(SignInError::Failed("read person: the answer has no id".into()));
        }
        let lifetime = match token.expires_in {
            0 => MAX_SESSION,
            seconds => MAX_SESSION.min(Duration::from_secs(seconds)),
        };
        Ok((me.id, lifetime))
    }

    /// Makes the signed JWT that proves this app's identity.
    fn client_assertion(&self, audience: &str) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is set to after 1970")
            .as_secs();
        let header = json!({ "alg": "ES256", "kid": self.config.key_id, "typ": "JWT" });
        let claims = json!({
            "iss": self.config.client_id,
            "sub": self.config.client_id,
            "aud": audience,
            "iat": now,
            "exp": now + 60,
            "jti": random_token(),
        });
        let signed = format!("{}.{}", encode(header.to_string()), encode(claims.to_string()));
        let signature: Signature = self.config.key.sign(signed.as_bytes());
        format!("{signed}.{}", encode(signature.to_bytes()))
    }
}

/// Decodes a successful JSON answer. `action` names the request in errors.
fn read_answer<T: DeserializeOwned>(
    action: &str,
    answer: Result<Response<Body>, ureq::Error>,
) -> Result<T, SignInError> {
    let failed = |error: &dyn std::fmt::Display| SignInError::Failed(format!("{action}: {error}"));

    let mut answer = answer.map_err(|error| failed(&error))?;
    let status = answer.status();
    let body = answer
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|error| failed(&error))?;
    if status.is_success() {
        return serde_json::from_slice(&body).map_err(|error| failed(&error));
    }

    // OAuth errors use "error" and "error_description", /v1 errors use "code"
    // and "message". Only these are logged, never the whole body.
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let detail: Vec<&str> = ["error", "error_description", "code", "message"]
        .iter()
        .filter_map(|field| problem[field].as_str())
        .collect();
    let message = format!("{action}: {status}: {}", detail.join(" "));
    if status.is_client_error() {
        Err(SignInError::Refused(message))
    } else {
        Err(SignInError::Failed(message))
    }
}

fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the system provides random numbers");
    bytes
}

fn random_token() -> String {
    encode(random())
}

fn encode(bytes: impl AsRef<[u8]>) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
pub mod tests {
    use std::sync::Arc;

    use axum::extract::{Form, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Verifier;
    use serde_json::Value;

    use super::*;

    /// Stands in for the identity provider and the /v1 API. The code for a
    /// challenge is `code-for-<challenge>`, and /v1/me answers `me`.
    struct FakeQloudOs {
        url: String,
        me: (StatusCode, Value),
    }

    /// Starts a fake QloudOS, and returns the app's sign-in with it.
    pub async fn with_fake(me: (StatusCode, Value)) -> SignIn {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/oauth2/token", post(fake_token))
            .route("/v1/me", get(fake_me))
            .with_state(Arc::new(FakeQloudOs { url: url.clone(), me }));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        SignIn::new(config(&url))
    }

    fn config(url: &str) -> Config {
        Config {
            qonnector_url: url.into(),
            auth_url: url.into(),
            desktop_origin: "https://app.example.com".into(),
            app_origin: "https://todo.apps.example.com".into(),
            client_id: "app-todo".into(),
            key_id: "key-1".into(),
            key: SigningKey::from_slice(&[7; 32]).unwrap(),
        }
    }

    async fn fake_token(
        State(fake): State<Arc<FakeQloudOs>>,
        Form(form): Form<HashMap<String, String>>,
    ) -> (StatusCode, Json<Value>) {
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["redirect_uri"], "https://todo.apps.example.com/qloudos/callback");
        assert_eq!(form["client_id"], "app-todo");
        assert_eq!(
            form["client_assertion_type"],
            "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
        );
        check_assertion(&form["client_assertion"], &format!("{}/oauth2/token", fake.url));

        let challenge = encode(Sha256::digest(&form["code_verifier"]));
        if form["code"] != format!("code-for-{challenge}") {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })));
        }
        (StatusCode::OK, Json(json!({ "access_token": "person-token", "expires_in": 300 })))
    }

    fn check_assertion(assertion: &str, audience: &str) {
        let (signed, signature) = assertion.rsplit_once('.').unwrap();
        let signature = BASE64_URL_SAFE_NO_PAD.decode(signature).unwrap();
        let signature = Signature::from_slice(&signature).unwrap();
        config("").key.verifying_key().verify(signed.as_bytes(), &signature).unwrap();

        let (header, claims) = signed.split_once('.').unwrap();
        let [header, claims]: [Value; 2] = [header, claims].map(|part| {
            serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
        });
        assert_eq!(header, json!({ "alg": "ES256", "kid": "key-1", "typ": "JWT" }));
        assert_eq!(claims["iss"], "app-todo");
        assert_eq!(claims["sub"], "app-todo");
        assert_eq!(claims["aud"], audience);
        assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), 60);
        assert_eq!(claims["jti"].as_str().unwrap().len(), 43);
    }

    async fn fake_me(
        State(fake): State<Arc<FakeQloudOs>>,
        headers: HeaderMap,
    ) -> (StatusCode, Json<Value>) {
        assert_eq!(headers["authorization"], "Bearer person-token");
        (fake.me.0, Json(fake.me.1.clone()))
    }

    #[test]
    fn sessions_expire() {
        let sign_in = SignIn::new(config("http://127.0.0.1"));
        let start = Instant::now();
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let token = sign_in.start_session("42".into(), minutes(5), start);

        assert_eq!(sign_in.user_id(&token, start + minutes(4)).as_deref(), Some("42"));
        assert_eq!(sign_in.user_id(&token, start + minutes(5)), None);
        assert_eq!(sign_in.user_id("made-up", start), None);

        sign_in.start_session("43".into(), minutes(5), start + minutes(6));
        assert_eq!(sign_in.sessions.lock().unwrap().len(), 1, "the expired session is gone");
    }
}
