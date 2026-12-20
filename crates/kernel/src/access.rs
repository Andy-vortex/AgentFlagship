//! Local access rules (process.md "HTTP surface rules shared by all routes", ws.md "Connecting"):
//! loopback Host and same-origin Origin, CORS for those origins only, the session token as a
//! Bearer header on `/api/*` and as the `auth.<token>` WebSocket sub-protocol, compared in
//! constant time.

use axum::http::{HeaderMap, HeaderValue, header};
use subtle::ConstantTimeEq;

pub const SOCKET_PROTOCOL: &str = "agentflagship.v1";
const LOOPBACK: [&str; 2] = ["127.0.0.1", "localhost"];
pub const DEV_UI_PORT: u16 = 5173;
pub const ALLOW_METHODS: &str = "GET,HEAD,POST,PATCH,PUT,DELETE";
pub const ALLOW_HEADERS: &str = "Authorization,Content-Type,X-Delivery-View";

pub struct Access {
    token: String,
    port: u16,
    dev_ui: bool,
}

/// What a WebSocket upgrade request gets.
#[derive(Debug, PartialEq, Eq)]
pub enum Upgrade {
    Accept,
    Refuse(u16),
}

impl Access {
    /// A new token: 32 random bytes as base64url without padding (43 characters).
    pub fn new(port: u16, dev_ui: bool) -> Access {
        Access { token: crate::util::base64url(&crate::util::random_bytes::<32>()), port, dev_ui }
    }

    #[cfg(test)]
    pub fn with_token(token: &str, port: u16, dev_ui: bool) -> Access {
        Access { token: token.to_string(), port, dev_ui }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn token_matches(&self, candidate: &str) -> bool {
        let expected = self.token.as_bytes();
        let given = candidate.as_bytes();
        given.len() == expected.len() && bool::from(given.ct_eq(expected))
    }

    pub fn allowed_host(&self, host: &str) -> bool {
        LOOPBACK.iter().any(|name| host == format!("{name}:{}", self.port))
    }

    pub fn allowed_origin(&self, origin: &str) -> bool {
        LOOPBACK.iter().any(|name| {
            origin == format!("http://{name}:{}", self.port) || (self.dev_ui && origin == format!("http://{name}:{DEV_UI_PORT}"))
        })
    }

    /// Exactly one Host header, on the loopback list, and an Origin (when present) of this server.
    pub fn guard_allows(&self, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let host_ok = match (hosts.next(), hosts.next()) {
            (Some(host), None) => host.to_str().map(|h| self.allowed_host(h)).unwrap_or(false),
            _ => false,
        };
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let origin_ok = match (origins.next(), origins.next()) {
            (None, _) => true,
            (Some(origin), None) => origin.to_str().map(|o| self.allowed_origin(o)).unwrap_or(false),
            _ => false,
        };
        host_ok && origin_ok
    }

    /// `Authorization: Bearer <token>` with the right token.
    pub fn authorized(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        match (values.next(), values.next()) {
            (Some(value), None) => {
                value.to_str().ok().and_then(|v| v.strip_prefix("Bearer ")).is_some_and(|token| self.token_matches(token))
            }
            _ => false,
        }
    }

    /// The CORS origin to echo, when the request carries one this server allows.
    pub fn cors_origin(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        let origin = headers.get(header::ORIGIN)?;
        origin.to_str().ok().filter(|o| self.allowed_origin(o)).map(|_| origin.clone())
    }

    /// ws.md "Connecting": path `/ws` exactly (404), one loopback Host and a same-origin Origin
    /// (403), then exactly `agentflagship.v1, auth.<token>` (401).
    pub fn check_upgrade(&self, path_and_query: &str, headers: &HeaderMap) -> Upgrade {
        if path_and_query != "/ws" {
            return Upgrade::Refuse(404);
        }
        let mut hosts = headers.get_all(header::HOST).iter();
        let host_ok = match (hosts.next(), hosts.next()) {
            (Some(host), None) => host.to_str().map(|h| self.allowed_host(h)).unwrap_or(false),
            _ => false,
        };
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let origin_ok = match (origins.next(), origins.next()) {
            (Some(origin), None) => origin.to_str().map(|o| self.allowed_origin(o)).unwrap_or(false),
            _ => false,
        };
        if !host_ok || !origin_ok {
            return Upgrade::Refuse(403);
        }
        let joined: Vec<&str> = headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter().filter_map(|v| v.to_str().ok()).collect();
        let joined = joined.join(",");
        let protocols: Vec<&str> = joined.split(',').map(str::trim).collect();
        let ok = protocols.len() == 2
            && protocols[0] == SOCKET_PROTOCOL
            && protocols[1].strip_prefix("auth.").is_some_and(|token| self.token_matches(token));
        if ok { Upgrade::Accept } else { Upgrade::Refuse(401) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn new_tokens_are_43_characters_of_base64url() {
        let access = Access::new(1, false);
        assert_eq!(access.token().len(), 43);
        assert!(access.token().chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(access.token(), Access::new(1, false).token());
    }

    #[test]
    fn host_must_be_single_and_loopback_with_the_port() {
        let access = Access::with_token(TOKEN, 4000, false);
        assert!(access.guard_allows(&headers(&[("host", "127.0.0.1:4000")])));
        assert!(access.guard_allows(&headers(&[("host", "localhost:4000")])));
        for host in ["example.invalid", "127.0.0.1:1", "0.0.0.0:4000", "127.0.0.1"] {
            assert!(!access.guard_allows(&headers(&[("host", host)])), "{host}");
        }
        assert!(!access.guard_allows(&headers(&[("host", "127.0.0.1:4000"), ("host", "127.0.0.1:4000")])));
        assert!(!access.guard_allows(&headers(&[])));
    }

    #[test]
    fn origin_when_present_must_be_this_server() {
        let access = Access::with_token(TOKEN, 4000, false);
        let ok = |origin| access.guard_allows(&headers(&[("host", "127.0.0.1:4000"), ("origin", origin)]));
        assert!(ok("http://127.0.0.1:4000"));
        assert!(ok("http://localhost:4000"));
        for origin in ["null", "https://example.invalid", "http://127.0.0.1:1", "https://127.0.0.1:4000", "http://localhost:5173"] {
            assert!(!ok(origin), "{origin}");
        }
        let dev = Access::with_token(TOKEN, 4000, true);
        assert!(dev.guard_allows(&headers(&[("host", "127.0.0.1:4000"), ("origin", "http://localhost:5173")])));
    }

    #[test]
    fn bearer_token_is_checked_exactly() {
        let access = Access::with_token(TOKEN, 4000, false);
        assert!(access.authorized(&headers(&[("authorization", &format!("Bearer {TOKEN}"))])));
        for value in [
            TOKEN.to_string(),
            format!("bearer {TOKEN}"),
            format!("Bearer {TOKEN}x"),
            "Bearer ".to_string(),
            format!("Bearer {}", &TOKEN[1..]),
        ] {
            assert!(!access.authorized(&headers(&[("authorization", &value)])), "{value}");
        }
        assert!(!access.authorized(&headers(&[])));
    }

    #[test]
    fn upgrade_rules_in_order() {
        let access = Access::with_token(TOKEN, 4000, false);
        let good = format!("{SOCKET_PROTOCOL}, auth.{TOKEN}");
        let base = |protocols: &str| {
            headers(&[("host", "127.0.0.1:4000"), ("origin", "http://127.0.0.1:4000"), ("sec-websocket-protocol", protocols)])
        };
        assert_eq!(access.check_upgrade("/ws", &base(&good)), Upgrade::Accept);
        assert_eq!(access.check_upgrade("/other", &base(&good)), Upgrade::Refuse(404));
        assert_eq!(access.check_upgrade("/ws?x=1", &base(&good)), Upgrade::Refuse(404));
        assert_eq!(access.check_upgrade("/ws", &base(SOCKET_PROTOCOL)), Upgrade::Refuse(401));
        assert_eq!(access.check_upgrade("/ws", &base(&format!("{SOCKET_PROTOCOL}, auth.wrong"))), Upgrade::Refuse(401));
        assert_eq!(access.check_upgrade("/ws", &base(&format!("auth.{TOKEN}, {SOCKET_PROTOCOL}"))), Upgrade::Refuse(401));
        assert_eq!(access.check_upgrade("/ws", &base(&format!("{good}, extra"))), Upgrade::Refuse(401));
        let no_origin = headers(&[("host", "127.0.0.1:4000"), ("sec-websocket-protocol", &good)]);
        assert_eq!(access.check_upgrade("/ws", &no_origin), Upgrade::Refuse(403));
        let foreign = headers(&[("host", "127.0.0.1:4000"), ("origin", "https://example.invalid"), ("sec-websocket-protocol", &good)]);
        assert_eq!(access.check_upgrade("/ws", &foreign), Upgrade::Refuse(403));
        let bad_host = headers(&[("host", "example.invalid"), ("origin", "http://127.0.0.1:4000"), ("sec-websocket-protocol", &good)]);
        assert_eq!(access.check_upgrade("/ws", &bad_host), Upgrade::Refuse(403));
        let dup_origin = headers(&[
            ("host", "127.0.0.1:4000"),
            ("origin", "http://127.0.0.1:4000"),
            ("origin", "https://example.invalid"),
            ("sec-websocket-protocol", &good),
        ]);
        assert_eq!(access.check_upgrade("/ws", &dup_origin), Upgrade::Refuse(403));
    }

    #[test]
    fn dev_ui_allows_only_loopback_5173_origins_and_keeps_host_and_token_rules() {
        let plain = Access::with_token(TOKEN, 4000, false);
        let dev = Access::with_token(TOKEN, 4000, true);
        for origin in ["http://localhost:5173", "http://127.0.0.1:5173"] {
            let h = headers(&[("host", "127.0.0.1:4000"), ("origin", origin)]);
            assert!(!plain.guard_allows(&h), "plain refuses {origin}");
            assert_eq!(plain.cors_origin(&h), None);
            assert!(dev.guard_allows(&h), "dev allows {origin}");
            assert_eq!(dev.cors_origin(&h), Some(HeaderValue::from_str(origin).unwrap()));
        }
        for origin in [
            "https://localhost:5173",
            "https://127.0.0.1:5173",
            "http://localhost:5174",
            "http://127.0.0.1:5174",
            "http://example.invalid:5173",
            "https://example.invalid",
            "null",
        ] {
            let h = headers(&[("host", "127.0.0.1:4000"), ("origin", origin)]);
            assert!(!dev.guard_allows(&h), "dev refuses {origin}");
            assert_eq!(dev.cors_origin(&h), None);
        }
        for host in ["localhost:5173", "127.0.0.1:5173"] {
            assert!(!dev.guard_allows(&headers(&[("host", host), ("origin", "http://localhost:5173")])), "{host}");
        }
        assert!(!dev.authorized(&headers(&[("origin", "http://localhost:5173")])));
        assert!(!dev.authorized(&headers(&[("origin", "http://localhost:5173"), ("authorization", "Bearer wrong")])));
        assert!(dev.authorized(&headers(&[("origin", "http://localhost:5173"), ("authorization", &format!("Bearer {TOKEN}"))])));
    }

    #[test]
    fn dev_ui_upgrade_allows_5173_and_refuses_foreign_or_duplicate_origin() {
        let plain = Access::with_token(TOKEN, 4000, false);
        let dev = Access::with_token(TOKEN, 4000, true);
        let good = format!("{SOCKET_PROTOCOL}, auth.{TOKEN}");
        for origin in ["http://localhost:5173", "http://127.0.0.1:5173"] {
            let h = headers(&[("host", "127.0.0.1:4000"), ("origin", origin), ("sec-websocket-protocol", &good)]);
            assert_eq!(plain.check_upgrade("/ws", &h), Upgrade::Refuse(403), "plain refuses {origin}");
            assert_eq!(dev.check_upgrade("/ws", &h), Upgrade::Accept, "dev accepts {origin}");
            let no_token = headers(&[("host", "127.0.0.1:4000"), ("origin", origin), ("sec-websocket-protocol", SOCKET_PROTOCOL)]);
            assert_eq!(dev.check_upgrade("/ws", &no_token), Upgrade::Refuse(401));
        }
        for origin in ["https://localhost:5173", "http://localhost:5174", "https://example.invalid"] {
            let h = headers(&[("host", "127.0.0.1:4000"), ("origin", origin), ("sec-websocket-protocol", &good)]);
            assert_eq!(dev.check_upgrade("/ws", &h), Upgrade::Refuse(403), "{origin}");
        }
        let bad_host = headers(&[("host", "localhost:5173"), ("origin", "http://localhost:5173"), ("sec-websocket-protocol", &good)]);
        assert_eq!(dev.check_upgrade("/ws", &bad_host), Upgrade::Refuse(403));
        let dup = headers(&[
            ("host", "127.0.0.1:4000"),
            ("origin", "http://localhost:5173"),
            ("origin", "https://example.invalid"),
            ("sec-websocket-protocol", &good),
        ]);
        assert_eq!(dev.check_upgrade("/ws", &dup), Upgrade::Refuse(403));
    }
}
