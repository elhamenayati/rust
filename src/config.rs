//! The settings a QloudOS server gives to an app it hosts.

use axum::http::Uri;
use p256::SecretKey;
use p256::ecdsa::SigningKey;
use p256::pkcs8::DecodePrivateKey;

/// Which QloudOS the app belongs to, and how it proves who it is.
#[derive(Clone)]
pub struct Config {
    /// The QloudOS API, such as https://qonnector.example.com
    pub qonnector_url: String,
    /// The identity provider, such as https://auth.example.com
    pub auth_url: String,
    /// The only site that may frame the app
    pub desktop_origin: String,
    /// The app's own address
    pub app_origin: String,
    /// app-<the app's id>
    pub client_id: String,
    /// Names `key` to QloudOS
    pub key_id: String,
    pub key: SigningKey,
}

impl Config {
    /// Reads the settings with `var`. The error names everything that is wrong.
    ///
    /// DESKTOP_ORIGIN and QLOUDOS_AUTH_URL are only needed for local testing.
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |name: &str| var(name).filter(|value| !value.is_empty());
        let on_domain = |host: &str| Some(format!("https://{host}.{}", var("QLOUDOS_DOMAIN")?));
        let app_origin = var("QLOUDOS_APP_ADDRESS").map(|address| {
            if address.contains("://") { address } else { format!("https://{address}") }
        });
        let client_id = var("QLOUDOS_CLIENT_ID")
            .or_else(|| Some(format!("app-{}", var("QLOUDOS_APP_ID")?)))
            .ok_or("QLOUDOS_CLIENT_ID or QLOUDOS_APP_ID is not set".to_owned());
        let key_id = var("QLOUDOS_APP_KEY_ID").ok_or("QLOUDOS_APP_KEY_ID is not set".to_owned());
        let key = var("QLOUDOS_APP_KEY_FILE")
            .ok_or("is not set".to_owned())
            .and_then(|path| read_key(&path))
            .map_err(|problem| format!("QLOUDOS_APP_KEY_FILE {problem}"));

        let mut problems = Vec::new();
        let mut check = |setting: Result<String, String>| {
            setting.map_err(|problem| problems.push(problem)).unwrap_or_default()
        };
        let qonnector_url = check(origin("QLOUDOS_QONNECTOR_URL", var("QLOUDOS_QONNECTOR_URL")));
        let auth_url = check(origin(
            "QLOUDOS_DOMAIN or QLOUDOS_AUTH_URL",
            var("QLOUDOS_AUTH_URL").or_else(|| on_domain("auth")),
        ));
        let desktop_origin = check(origin(
            "QLOUDOS_DOMAIN or DESKTOP_ORIGIN",
            var("DESKTOP_ORIGIN").or_else(|| on_domain("app")),
        ));
        let app_origin = check(origin("QLOUDOS_APP_ADDRESS", app_origin));
        let client_id = check(client_id);
        let key_id = check(key_id);

        match key {
            Ok(key) if problems.is_empty() => Ok(Self {
                qonnector_url,
                auth_url,
                desktop_origin,
                app_origin,
                client_id,
                key_id,
                key,
            }),
            key => {
                problems.extend(key.err());
                Err(problems.join("; "))
            }
        }
    }
}

/// Checks that a setting is a scheme and host with nothing after them.
fn origin(name: &str, value: Option<String>) -> Result<String, String> {
    let value = value.ok_or(format!("{name} is not set"))?;
    let value = value.trim_end_matches('/');
    let is_origin = value.parse::<Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("https" | "http"))
            && uri.authority().is_some_and(|host| value.ends_with(&format!("://{host}")))
    });
    if !is_origin {
        return Err(format!("{name}: {value:?} is not an address like https://example.com"));
    }
    Ok(value.to_owned())
}

fn read_key(path: &str) -> Result<SigningKey, String> {
    let pem = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    SecretKey::from_pkcs8_pem(&pem)
        .ok()
        .or_else(|| SecretKey::from_sec1_pem(&pem).ok())
        .map(SigningKey::from)
        .ok_or(format!("{path}: holds no P-256 key in PEM form"))
}

#[cfg(test)]
mod tests {
    use p256::pkcs8::{EncodePrivateKey, LineEnding};

    use super::*;

    fn read(settings: &[(&str, &str)]) -> Result<Config, String> {
        Config::from_env(|name| {
            settings.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn reads_what_a_hosting_server_sets() {
        let dir = tempfile::tempdir().unwrap();
        let key = SecretKey::from_slice(&[7; 32]).unwrap();
        for (file, pem) in [
            ("pkcs8.pem", key.to_pkcs8_pem(LineEnding::LF).unwrap()),
            ("sec1.pem", key.to_sec1_pem(LineEnding::LF).unwrap()),
        ] {
            let path = dir.path().join(file);
            std::fs::write(&path, pem.as_bytes()).unwrap();
            let config = read(&[
                ("QLOUDOS_DOMAIN", "example.com"),
                ("QLOUDOS_QONNECTOR_URL", "https://qonnector.example.com/"),
                ("QLOUDOS_APP_ID", "todo"),
                ("QLOUDOS_APP_ADDRESS", "todo.apps.example.com"),
                ("QLOUDOS_APP_KEY_ID", "key-1"),
                ("QLOUDOS_APP_KEY_FILE", path.to_str().unwrap()),
                ("QLOUDOS_AUTH_URL", ""),
            ])
            .unwrap();

            assert_eq!(config.qonnector_url, "https://qonnector.example.com");
            assert_eq!(config.auth_url, "https://auth.example.com");
            assert_eq!(config.desktop_origin, "https://app.example.com");
            assert_eq!(config.app_origin, "https://todo.apps.example.com");
            assert_eq!(config.client_id, "app-todo");
            assert_eq!(config.key_id, "key-1");
            assert!(config.key == SigningKey::from(key.clone()), "{file}: read another key");
        }
    }

    #[test]
    fn names_everything_that_is_wrong() {
        let problems = read(&[
            ("QLOUDOS_QONNECTOR_URL", "https://qonnector.example.com/v1"),
            ("QLOUDOS_APP_KEY_FILE", "/nowhere/key.pem"),
        ])
        .err()
        .unwrap();
        for name in [
            "QLOUDOS_QONNECTOR_URL",
            "QLOUDOS_AUTH_URL",
            "DESKTOP_ORIGIN",
            "QLOUDOS_APP_ADDRESS",
            "QLOUDOS_APP_ID",
            "QLOUDOS_APP_KEY_ID",
            "/nowhere/key.pem",
        ] {
            assert!(problems.contains(name), "{name} is not in {problems:?}");
        }
    }
}
