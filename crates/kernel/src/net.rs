//! Outbound HTTP: the one place the kernel talks to the network. Used for model providers (their
//! connectivity test, balance probes and model calls) and for local relays on this machine.
//!
//! Rules for every request (audit item P1-14 and the fork's endpoint rules):
//! - only `https://` anywhere, or `http://` to a loopback host; never a user name or password in
//!   the address ([`check_address`]); a `*.localhost` name is pinned to loopback and never looked
//!   up, so plain http to it cannot leave the machine;
//! - a connect time limit and a total time limit (the body included);
//! - the answer body is read up to a byte limit; a longer body is an error, never silently cut;
//! - no redirects are followed (a redirect is reported as the status it is);
//! - proxy environment variables are ignored, as Node's `fetch` ignores them by default;
//! - TLS through rustls with the bundled Mozilla roots (Node's `fetch` also uses its own bundle).
//!
//! Nothing here logs a header or a body, so keys never reach the log.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use reqwest::Url;

/// Default connect time limit.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default body limit (model lists, balances, chat answers).
pub const BODY_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// The address breaks the rules; the text is user-facing.
    Refused(&'static str),
    /// No connection, or it broke before the whole answer arrived.
    Connect(String),
    /// The time limit ran out.
    Timeout,
    /// The body is longer than the limit.
    TooLarge,
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::Refused(m) => f.write_str(m),
            NetError::Connect(m) => write!(f, "fetch failed: {m}"),
            NetError::Timeout => f.write_str("The operation was aborted due to timeout"),
            NetError::TooLarge => f.write_str("response body too large"),
        }
    }
}

pub const BAD_URL: &str = "Base URL 格式不正确，请填写完整地址（以 https:// 开头）";
pub const CREDENTIALS_IN_URL: &str = "Base URL 不能包含用户名或密码";
pub const SCHEME_NOT_ALLOWED: &str = "只能测试 https 地址，或本机（localhost / 127.0.0.1）上的 http 地址";

/// `isLoopbackHost` of provider-endpoint.ts.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.octets()[0] == 127,
        Ok(IpAddr::V6(v6)) => v6 == Ipv6Addr::LOCALHOST || v6.to_ipv4_mapped().is_some_and(|v4| v4.octets()[0] == 127),
        Err(_) => false,
    }
}

/// `rejectTestEndpoint`: https anywhere, plain http only on this machine, no credentials.
pub fn check_address(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw.trim()).map_err(|_| BAD_URL)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CREDENTIALS_IN_URL);
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if url.host_str().is_some_and(is_loopback_host) => Ok(url),
        _ => Err(SCHEME_NOT_ALLOWED),
    }
}

/// One request.
pub struct Request<'a> {
    pub method: reqwest::Method,
    pub url: &'a str,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Vec<u8>>,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
    pub body_limit: usize,
}

impl<'a> Request<'a> {
    pub fn get(url: &'a str, total_timeout: Duration) -> Request<'a> {
        Request {
            method: reqwest::Method::GET,
            url,
            headers: Vec::new(),
            body: None,
            connect_timeout: CONNECT_TIMEOUT.min(total_timeout),
            total_timeout,
            body_limit: BODY_LIMIT,
        }
    }

    pub fn post_json(url: &'a str, body: Vec<u8>, total_timeout: Duration) -> Request<'a> {
        let mut request = Request::get(url, total_timeout);
        request.method = reqwest::Method::POST;
        request.headers.push(("content-type", "application/json".into()));
        request.body = Some(body);
        request
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Request<'a> {
        self.headers.push((name, value.into()));
        self
    }
}

/// An answer that arrived in full.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }

    /// The body as text (lossy), as `res.text()`.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// The loopback addresses a `*.localhost` name is pinned to (RFC 6761 6.3), or `None` for any
/// other host. Such names count as this machine in [`is_loopback_host`], so plain http is allowed
/// to them; but the Windows resolver (and a Linux one without nss-myhostname) sends them to DNS,
/// which may answer with an address elsewhere. They are therefore never resolved at all. Literal
/// `localhost` and IP literals keep the ordinary path. Port 0 means "the port of the URL".
fn pinned_loopback(host: &str) -> Option<Vec<SocketAddr>> {
    let host = host.to_ascii_lowercase();
    (host.len() > ".localhost".len() && host.ends_with(".localhost"))
        .then(|| vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), SocketAddr::from((Ipv6Addr::LOCALHOST, 0))])
}

fn client(connect_timeout: Duration, host: Option<&str>) -> Result<reqwest::Client, NetError> {
    let mut builder = reqwest::Client::builder();
    if let Some((host, addrs)) = host.and_then(|h| pinned_loopback(h).map(|a| (h, a))) {
        builder = builder.resolve_to_addrs(host, &addrs);
    }
    builder
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect_timeout)
        .user_agent("AgentFlagship-Kernel")
        .build()
        .map_err(|e| NetError::Connect(e.to_string()))
}

/// Sends one request to an address that passes [`check_address`] and reads the whole answer
/// within the total time limit.
pub async fn send(request: Request<'_>) -> Result<Answer, NetError> {
    let url = check_address(request.url).map_err(NetError::Refused)?;
    let deadline = request.total_timeout;
    let limit = request.body_limit;
    let run = async move {
        let client = client(request.connect_timeout, url.host_str())?;
        let mut builder = client.request(request.method, url);
        for (name, value) in request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut response =
            builder.send().await.map_err(|e| if e.is_timeout() { NetError::Timeout } else { NetError::Connect(error_text(&e)) })?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string())))
            .collect();
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(NetError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| NetError::Connect(error_text(&e)))? {
            if body.len() + chunk.len() > limit {
                return Err(NetError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer { status, headers, body })
    };
    tokio::time::timeout(deadline, run).await.unwrap_or(Err(NetError::Timeout))
}

/// The innermost cause of a transport error (the address is not part of it).
fn error_text(error: &reqwest::Error) -> String {
    let mut text = String::new();
    let mut source: Option<&dyn std::error::Error> = std::error::Error::source(error);
    while let Some(e) = source {
        text = e.to_string();
        source = e.source();
    }
    if text.is_empty() { "connection failed".into() } else { text }
}

#[cfg(test)]
pub mod stub {
    //! A one-file HTTP/1.1 stub server on 127.0.0.1 for tests: each accepted connection gets the
    //! next scripted answer; every request line is recorded.

    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    pub struct Reply {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: String,
        /// Wait this long before answering.
        pub delay_ms: u64,
        /// Wait for a permit before answering.
        pub gate: Option<Arc<tokio::sync::Semaphore>>,
    }

    impl Reply {
        pub fn json(status: u16, body: &str) -> Reply {
            Reply { status, headers: vec![("content-type".into(), "application/json".into())], body: body.into(), delay_ms: 0, gate: None }
        }

        pub fn with_header(mut self, name: &str, value: &str) -> Reply {
            self.headers.push((name.into(), value.into()));
            self
        }
    }

    pub struct Stub {
        pub base: String,
        /// `METHOD path` plus the raw request (headers and body) of each request.
        pub requests: Arc<Mutex<Vec<String>>>,
    }

    /// Starts the stub; replies are used in order, the last one repeats.
    pub async fn start(replies: Vec<Reply>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            let mut index = 0usize;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let reply = replies[index.min(replies.len() - 1)].clone();
                index += 1;
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok(n) = socket.read(&mut buf).await else { return };
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&raw).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let length = text[..end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if raw.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    seen.lock().unwrap().push(String::from_utf8_lossy(&raw).to_string());
                    if let Some(gate) = &reply.gate {
                        gate.acquire().await.unwrap().forget();
                    }
                    if reply.delay_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(reply.delay_ms)).await;
                    }
                    let mut head = format!("HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n", reply.status, reply.body.len());
                    for (k, v) in &reply.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(reply.body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Stub { base, requests }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_follow_the_endpoint_rules() {
        assert!(check_address("https://api.example.com/v1").is_ok());
        assert!(check_address("http://127.0.0.1:9/v1").is_ok());
        assert!(check_address("http://localhost:9").is_ok());
        assert!(check_address("http://a.localhost").is_ok());
        assert!(check_address("http://[::1]:9").is_ok());
        assert!(check_address("http://[::ffff:127.0.0.2]:9").is_ok());
        assert_eq!(check_address("http://example.invalid/v1").unwrap_err(), SCHEME_NOT_ALLOWED);
        assert_eq!(check_address("http://10.0.0.1/v1").unwrap_err(), SCHEME_NOT_ALLOWED);
        assert_eq!(check_address("ftp://127.0.0.1").unwrap_err(), SCHEME_NOT_ALLOWED);
        assert_eq!(check_address("file:///etc/passwd").unwrap_err(), SCHEME_NOT_ALLOWED);
        assert_eq!(check_address("https://user:pw@api.example.com").unwrap_err(), CREDENTIALS_IN_URL);
        assert_eq!(check_address("https://user@api.example.com").unwrap_err(), CREDENTIALS_IN_URL);
        assert_eq!(check_address(" ").unwrap_err(), BAD_URL);
        assert_eq!(check_address("api.example.com").unwrap_err(), BAD_URL);
    }

    #[tokio::test]
    async fn bodies_are_bounded_and_time_limits_hold() {
        let big = "x".repeat(2048);
        let server = stub::start(vec![stub::Reply::json(200, &big)]).await;
        let url = format!("{}/big", server.base);
        let mut request = Request::get(&url, Duration::from_secs(5));
        request.body_limit = 1024;
        assert_eq!(send(request).await.unwrap_err(), NetError::TooLarge);

        let slow = stub::start(vec![stub::Reply { delay_ms: 2000, ..stub::Reply::json(200, "{}") }]).await;
        let url = format!("{}/slow", slow.base);
        let started = std::time::Instant::now();
        assert_eq!(send(Request::get(&url, Duration::from_millis(300))).await.unwrap_err(), NetError::Timeout);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn dot_localhost_names_reach_loopback_without_the_system_resolver() {
        // Audit item 8: plain http is allowed to `*.localhost`, so the name must never be
        // looked up in DNS (the Windows resolver does that); it is pinned to loopback instead.
        // The label is random so no hosts entry or DNS answer can exist for it.
        let server = stub::start(vec![stub::Reply::json(200, "{\"ok\":true}")]).await;
        let port = server.base.rsplit(':').next().unwrap().to_string();
        let name = format!("af-{}-{}.localhost", std::process::id(), port);
        let url = format!("http://{name}:{port}/v1/models");
        let answer = send(Request::get(&url, Duration::from_secs(5))).await.unwrap();
        assert_eq!(answer.status, 200);
        let seen = server.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].starts_with("GET /v1/models "), "{}", seen[0]);
        assert!(seen[0].to_ascii_lowercase().contains(&format!("host: {name}:{port}")), "{}", seen[0]);

        // Nested labels are pinned too.
        let url = format!("http://x.y.{name}:{port}/");
        assert_eq!(send(Request::get(&url, Duration::from_secs(5))).await.unwrap().status, 200);
    }

    #[tokio::test]
    async fn literal_localhost_still_uses_the_ordinary_resolver() {
        let server = stub::start(vec![stub::Reply::json(200, "{}")]).await;
        let port = server.base.rsplit(':').next().unwrap().to_string();
        let url = format!("http://localhost:{port}/x");
        assert_eq!(send(Request::get(&url, Duration::from_secs(5))).await.unwrap().status, 200);
        assert_eq!(pinned_loopback("localhost"), None);
        assert_eq!(pinned_loopback("127.0.0.1"), None);
        assert_eq!(pinned_loopback("api.example.com"), None);
        assert_eq!(pinned_loopback("localhost.example.com"), None);
        assert_eq!(pinned_loopback("evil-localhost"), None);
        assert!(pinned_loopback("a.localhost").is_some());
    }

    #[tokio::test]
    async fn redirects_are_not_followed_and_refused_addresses_never_connect() {
        let server = stub::start(vec![stub::Reply::json(302, "").with_header("location", "https://elsewhere.invalid/")]).await;
        let url = format!("{}/r", server.base);
        let answer = send(Request::get(&url, Duration::from_secs(5))).await.unwrap();
        assert_eq!(answer.status, 302);
        assert_eq!(server.requests.lock().unwrap().len(), 1);
        assert_eq!(
            send(Request::get("http://example.invalid/x", Duration::from_secs(5))).await.unwrap_err(),
            NetError::Refused(SCHEME_NOT_ALLOWED)
        );
    }
}
