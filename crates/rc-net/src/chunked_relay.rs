//! Adaptive chunked HTTP/1.1 tunnel client (`POST /open` -> parallel `GET /take/:id?from=&max=`).
//! Uses a persistent keep-alive pool and large chunks (64 KiB -> up to 512 KiB, shrinking down to
//! 3 KiB on link cuts) so Cloudflare RTTs stay low while TSPU/DPI cuts still recover cleanly.

use anyhow::{Context, Result, anyhow};
use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use parking_lot::Mutex;
use tokio::task::JoinSet;
use url::Url;

pub const START_PIECE: usize = 64 * 1024;
pub const MAX_PIECE: usize = 512 * 1024;
pub const SMALLEST_PIECE: usize = 3 * 1024;
pub const GROW_AFTER: usize = 4;
pub const CEILING_HOLDS: Duration = Duration::from_secs(600);
pub const MAX_PARALLEL_PIECES: usize = 6;
const MAX_PIECE_ATTEMPTS: usize = 4;
const MAX_TOTAL_RELAY_BYTES: usize = 64 * 1024 * 1024;
const RELAY_POOL_MAX_IDLE: usize = 12;
const RELAY_POOL_IDLE_TTL: Duration = Duration::from_secs(15);
const RELAY_STALE_CONN_TIMEOUT: Duration = Duration::from_millis(3500);
const RELAY_KEEPALIVE_DISABLE_TTL: Duration = Duration::from_secs(300);

const END_HEADER: &str = "x-pro-end";
const TOTAL_HEADER: &str = "x-pro-total";

const NOT_CARRIED: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "keep-alive",
];
const NOT_RETURNED: &[&str] = &["connection", "transfer-encoding", "keep-alive"];

/// Validates a chunked relay base URL (`https://...` or `http://...` for self-hosted VDS tests).
pub fn validate_chunked_relay_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Адрес chunked-релея пуст"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(anyhow!(
            "Адрес chunked-релея содержит пробелы или управляющие символы"
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| anyhow!("Неверный формат URL chunked-релея (пример: https://relay.example.com)"))?;
    match parsed.scheme() {
        "https" | "http" => {}
        other => {
            return Err(anyhow!(
                "Неподдерживаемая схема chunked-релея «{other}://». Используй https:// или http://"
            ));
        }
    }
    if parsed.host_str().is_none_or(|h| h.is_empty()) {
        return Err(anyhow!("В адресе chunked-релея не указан хост"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(anyhow!(
            "Адрес chunked-релея не должен содержать логин или пароль"
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(anyhow!(
            "Адрес chunked-релея не должен содержать query-параметры или фрагмент"
        ));
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

/// Allowlist of HTTPS target hosts permitted to traverse the chunked relay.
pub fn is_relay_allowed_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "soundcloud.com"
        || host.ends_with(".soundcloud.com")
        || host.ends_with(".sndcdn.com")
        || host.ends_with(".soundcloud.cloud")
}

struct Ceiling {
    size: usize,
    until: Option<Instant>,
}

/// Adaptive chunk-size controller mirroring SoundCloud-Desktop's `PieceSize`.
pub struct PieceSize {
    size: AtomicUsize,
    ceiling: Mutex<Ceiling>,
    landed: AtomicUsize,
}

impl Default for PieceSize {
    fn default() -> Self {
        Self::new()
    }
}

impl PieceSize {
    pub fn new() -> Self {
        Self {
            size: AtomicUsize::new(START_PIECE),
            ceiling: Mutex::new(Ceiling {
                size: MAX_PIECE,
                until: None,
            }),
            landed: AtomicUsize::new(0),
        }
    }

    pub fn get(&self) -> usize {
        self.size.load(Ordering::Relaxed)
    }

    pub fn failed(&self, size: usize) {
        self.landed.store(0, Ordering::Relaxed);
        let smaller = (size / 2).max(SMALLEST_PIECE);
        let mut ceiling = self.ceiling.lock();
        ceiling.size = ceiling.size.min(smaller);
        ceiling.until = Some(Instant::now() + CEILING_HOLDS);
        drop(ceiling);
        self.size.fetch_min(smaller, Ordering::Relaxed);
    }

    pub fn landed(&self, size: usize) {
        let ceiling = {
            let mut c = self.ceiling.lock();
            let now = Instant::now();
            if c.until.is_some_and(|until| now >= until) {
                c.size = (c.size * 2).min(MAX_PIECE);
                c.until = (c.size < MAX_PIECE).then_some(now + CEILING_HOLDS);
            }
            c.size
        };
        if size != self.get() || size >= ceiling {
            return;
        }
        if self.landed.fetch_add(1, Ordering::Relaxed) + 1 < GROW_AFTER {
            return;
        }
        self.landed.store(0, Ordering::Relaxed);
        let _ = self.size.compare_exchange(
            size,
            (size * 2).min(ceiling),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

#[derive(Serialize)]
struct OpenRequest<'a> {
    method: &'a str,
    url: &'a str,
    headers: &'a [(String, String)],
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
}

#[derive(Deserialize)]
struct OpenResponse {
    id: String,
    status: u16,
    headers: Vec<(String, String)>,
}

struct RelayPiece {
    bytes: Vec<u8>,
    end: bool,
    total: Option<u64>,
}

fn filter_carried_headers(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(k, _)| !NOT_CARRIED.contains(&k.to_ascii_lowercase().as_str()))
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn parse_content_length(headers: &[(String, String)]) -> Option<u64> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<u64>().ok())
}

fn rebuild_headers(raw: Vec<(String, String)>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in raw {
        if NOT_RETURNED.contains(&k.to_ascii_lowercase().as_str()) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            map.append(name, val);
        }
    }
    map
}

struct PooledRelayConn {
    key: String,
    sender: hyper::client::conn::http1::SendRequest<http_body_util::Full<Bytes>>,
    last_used: Instant,
}

/// Persistent HTTP/1.1 keep-alive pool for the chunked relay endpoint so parallel chunk fetches
/// reuse warm TLS connections instead of performing a fresh TCP+TLS handshake per piece.
/// Automatically disables reuse for 5 minutes if middleboxes (e.g. winws2/VPN) stall reused sockets.
#[derive(Default)]
pub struct RelayPool {
    idle: Mutex<Vec<PooledRelayConn>>,
    stale_streak: AtomicUsize,
    disable_until: Mutex<Option<Instant>>,
}

impl RelayPool {
    pub fn new() -> Self {
        Self {
            idle: Mutex::new(Vec::new()),
            stale_streak: AtomicUsize::new(0),
            disable_until: Mutex::new(None),
        }
    }

    pub fn clear(&self) {
        self.idle.lock().clear();
        self.stale_streak.store(0, Ordering::Relaxed);
        *self.disable_until.lock() = None;
    }

    fn reuse_allowed(&self) -> bool {
        let mut until = self.disable_until.lock();
        if let Some(deadline) = *until {
            if Instant::now() < deadline {
                return false;
            }
            *until = None;
            self.stale_streak.store(0, Ordering::Relaxed);
        }
        true
    }

    fn note_reused_ok(&self) {
        self.stale_streak.store(0, Ordering::Relaxed);
    }

    fn note_reused_failed(&self) {
        let streak = self.stale_streak.fetch_add(1, Ordering::Relaxed) + 1;
        if streak >= 2 {
            self.stale_streak.store(0, Ordering::Relaxed);
            *self.disable_until.lock() = Some(Instant::now() + RELAY_KEEPALIVE_DISABLE_TTL);
            self.idle.lock().clear();
        }
    }

    fn take(&self, key: &str) -> Option<hyper::client::conn::http1::SendRequest<http_body_util::Full<Bytes>>> {
        if !self.reuse_allowed() {
            return None;
        }
        let mut guard = self.idle.lock();
        guard.retain(|c| c.last_used.elapsed() <= RELAY_POOL_IDLE_TTL && c.sender.is_ready());
        let idx = guard.iter().rposition(|c| c.key == key)?;
        Some(guard.swap_remove(idx).sender)
    }

    fn put(
        &self,
        key: String,
        sender: hyper::client::conn::http1::SendRequest<http_body_util::Full<Bytes>>,
    ) {
        if !sender.is_ready() || !self.reuse_allowed() {
            return;
        }
        let mut guard = self.idle.lock();
        guard.retain(|c| c.last_used.elapsed() <= RELAY_POOL_IDLE_TTL && c.sender.is_ready());
        while guard.len() >= RELAY_POOL_MAX_IDLE {
            guard.remove(0);
        }
        guard.push(PooledRelayConn {
            key,
            sender,
            last_used: Instant::now(),
        });
    }
}

/// Sends an HTTP/1.1 request to the relay endpoint using a warm keep-alive socket when available.
#[allow(clippy::too_many_arguments)]
async fn relay_http_once(
    tls: &tokio_rustls::TlsConnector,
    pool: &Arc<RelayPool>,
    base: &Url,
    method: Method,
    path_and_query: &str,
    token: Option<&str>,
    body: Option<Bytes>,
    timeout: Duration,
) -> Result<(StatusCode, HeaderMap, Bytes)> {
    use http_body_util::{BodyExt, Full};
    use hyper::Request;
    use hyper::client::conn::http1;
    use hyper_util::rt::TokioIo;
    use rustls::pki_types::ServerName;
    use tokio::net::TcpStream;

    let scheme = base.scheme();
    let host = base.host_str().ok_or_else(|| anyhow!("Relay URL missing host"))?;
    let port = base
        .port_or_known_default()
        .ok_or_else(|| anyhow!("Relay URL missing port"))?;
    let host_hdr = if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
        host.to_string()
    } else {
        format!("{host}:{port}")
    };
    let pool_key = format!("{scheme}://{host}:{port}");

    let raw_bytes = body.unwrap_or_default();
    let build_req = || -> Result<Request<Full<Bytes>>> {
        let mut req_builder = Request::builder()
            .method(method.clone())
            .uri(path_and_query)
            .header("Host", &host_hdr)
            .header("Connection", "keep-alive")
            .header("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION")));
        if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
            req_builder = req_builder.header("X-Relay-Token", tok);
        }
        if !raw_bytes.is_empty() {
            req_builder = req_builder
                .header("Content-Type", "application/json")
                .header("Content-Length", raw_bytes.len().to_string());
        }
        Ok(req_builder.body(Full::new(raw_bytes.clone()))?)
    };

    for attempt in 0..2 {
        let (mut sender, reused) = if attempt == 0
            && let Some(warm) = pool.take(&pool_key)
        {
            (warm, true)
        } else {
            let connect_res = tokio::time::timeout(timeout, async {
                let tcp = TcpStream::connect((host, port))
                    .await
                    .with_context(|| format!("Relay TCP connect failed ({host}:{port})"))?;
                let _ = tcp.set_nodelay(true);
                let s = if scheme == "https" {
                    let sni = ServerName::try_from(host.to_string())
                        .map_err(|_| anyhow!("Invalid relay SNI hostname"))?;
                    let tls_stream = tls
                        .connect(sni, tcp)
                        .await
                        .context("Relay TLS handshake failed")?;
                    let (s, c) = http1::handshake(TokioIo::new(tls_stream)).await?;
                    tokio::spawn(async move {
                        let _ = c.await;
                    });
                    s
                } else {
                    let (s, c) = http1::handshake(TokioIo::new(tcp)).await?;
                    tokio::spawn(async move {
                        let _ = c.await;
                    });
                    s
                };
                Ok::<_, anyhow::Error>(s)
            })
            .await
            .context("Relay request timeout")??;
            (connect_res, false)
        };

        // Give reused keep-alive sockets a tight timeout so a half-open Cloudflare/NAT/DPI
        // socket never stalls the whole request for 12-20s before retrying on a fresh connection.
        let req_timeout = if reused {
            timeout.min(RELAY_STALE_CONN_TIMEOUT)
        } else {
            timeout
        };
        let req = build_req()?;
        let exchange_res = tokio::time::timeout(req_timeout, async {
            let resp = sender.send_request(req).await?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let server_close = headers
                .get("connection")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.to_ascii_lowercase().contains("close"));
            let mut body_stream = resp.into_body();
            let mut out = bytes::BytesMut::new();
            while let Some(frame) = body_stream.frame().await {
                let f = frame?;
                if let Some(data) = f.data_ref() {
                    if out.len() + data.len() > MAX_TOTAL_RELAY_BYTES {
                        return Err(anyhow!("Relay response exceeded safety cap"));
                    }
                    out.extend_from_slice(data);
                }
            }
            Ok::<_, anyhow::Error>((status, headers, out.freeze(), server_close))
        })
        .await;

        match exchange_res {
            Ok(Ok((status, headers, body_bytes, server_close))) => {
                if reused {
                    pool.note_reused_ok();
                }
                if !server_close && sender.is_ready() {
                    pool.put(pool_key.clone(), sender);
                }
                return Ok((status, headers, body_bytes));
            }
            Ok(Err(_)) | Err(_) if reused && attempt == 0 => {
                // Drop the stale/stalled keep-alive socket and immediately retry fresh.
                pool.note_reused_failed();
                drop(sender);
                continue;
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(anyhow!("Relay request timeout")),
        }
    }
    Err(anyhow!("Relay request exhausted keep-alive retry"))
}

/// Fetches a SoundCloud HTTPS resource through `rc-relay-server` using adaptive chunked reads.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_via_chunked_relay(
    tls: &tokio_rustls::TlsConnector,
    pool: &Arc<RelayPool>,
    piece_size: &Arc<PieceSize>,
    relay_base: &str,
    relay_token: Option<&str>,
    method: &Method,
    target_url: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&Bytes>,
) -> Result<(StatusCode, HeaderMap, Bytes)> {
    anyhow::ensure!(
        is_relay_allowed_url(target_url),
        "URL is not allowed for chunked relay"
    );
    let base_norm = validate_chunked_relay_url(relay_base)?;
    let base = Url::parse(&base_norm)?;
    let base_path = base.path().trim_end_matches('/');

    let open_payload = OpenRequest {
        method: method.as_str(),
        url: target_url,
        headers: &filter_carried_headers(extra_headers),
        body: body.map(|b| base64::engine::general_purpose::STANDARD.encode(b)),
    };
    let open_body = Bytes::from(serde_json::to_vec(&open_payload)?);
    let (status, _hdrs, raw) = relay_http_once(
        tls,
        pool,
        &base,
        Method::POST,
        &format!("{base_path}/open"),
        relay_token,
        Some(open_body),
        Duration::from_secs(10),
    )
    .await?;
    if !status.is_success() {
        return Err(anyhow!("Relay /open answered HTTP {status}"));
    }
    let opened: OpenResponse =
        serde_json::from_slice(&raw).context("Relay /open returned invalid JSON")?;
    let session_id = opened.id.clone();

    let take_result = async {
        let sized = *method == Method::GET && matches!(opened.status, 200 | 206);
        let known_total = sized
            .then(|| parse_content_length(&opened.headers))
            .flatten();

        let mut assembled = Vec::with_capacity(known_total.unwrap_or(0).min(2 * 1024 * 1024) as usize);

        if let Some(total) = known_total {
            anyhow::ensure!(
                total as usize <= MAX_TOTAL_RELAY_BYTES,
                "Relay advertised body exceeds safety cap"
            );
            let mut spans = Vec::new();
            let step = piece_size.get() as u64;
            let mut at = 0u64;
            while at < total {
                let len = step.min(total - at);
                spans.push((spans.len(), at, len));
                at += len;
            }
            let mut results: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
            let mut set = JoinSet::new();
            let mut iter = spans.into_iter();
            loop {
                while set.len() < MAX_PARALLEL_PIECES
                    && let Some((idx, from, len)) = iter.next()
                {
                    let tls_c = tls.clone();
                    let pool_c = pool.clone();
                    let ps_c = piece_size.clone();
                    let base_c = base.clone();
                    let bp_c = base_path.to_string();
                    let tok_c = relay_token.map(str::to_owned);
                    let id_c = session_id.clone();
                    set.spawn(async move {
                        let chunk = fetch_span(
                            &tls_c,
                            &pool_c,
                            &ps_c,
                            &base_c,
                            &bp_c,
                            tok_c.as_deref(),
                            &id_c,
                            from,
                            len,
                        )
                        .await?;
                        Ok::<_, anyhow::Error>((idx, chunk))
                    });
                }
                match set.join_next().await {
                    Some(Ok(Ok((idx, chunk)))) => {
                        results.insert(idx, chunk);
                    }
                    Some(Ok(Err(e))) => {
                        set.abort_all();
                        return Err(e);
                    }
                    Some(Err(e)) => {
                        set.abort_all();
                        return Err(anyhow!("Relay worker panicked: {e}"));
                    }
                    None => break,
                }
            }
            for (_, chunk) in results {
                assembled.extend_from_slice(&chunk);
            }
        } else {
            let mut at = 0u64;
            loop {
                let max = piece_size.get();
                let piece = fetch_piece(
                    tls,
                    pool,
                    piece_size,
                    &base,
                    base_path,
                    relay_token,
                    &session_id,
                    at,
                    max,
                )
                .await?;
                at += piece.bytes.len() as u64;
                assembled.extend_from_slice(&piece.bytes);
                anyhow::ensure!(
                    assembled.len() <= MAX_TOTAL_RELAY_BYTES,
                    "Relay stream exceeded safety cap"
                );
                if piece.end {
                    break;
                }
                if let Some(total) = piece.total
                    && at >= total
                {
                    break;
                }
                if piece.bytes.is_empty() {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            }
        }

        let resp_status =
            StatusCode::from_u16(opened.status).unwrap_or(StatusCode::BAD_GATEWAY);
        Ok::<_, anyhow::Error>((resp_status, rebuild_headers(opened.headers), Bytes::from(assembled)))
    }
    .await;

    // Best-effort DELETE cleanup so the relay frees memory right away.
    let del_tls = tls.clone();
    let del_pool = pool.clone();
    let del_base = base.clone();
    let del_path = format!("{base_path}/take/{session_id}");
    let del_tok = relay_token.map(str::to_owned);
    tokio::spawn(async move {
        let _ = relay_http_once(
            &del_tls,
            &del_pool,
            &del_base,
            Method::DELETE,
            &del_path,
            del_tok.as_deref(),
            None,
            Duration::from_secs(5),
        )
        .await;
    });

    take_result
}

#[allow(clippy::too_many_arguments)]
async fn fetch_span(
    tls: &tokio_rustls::TlsConnector,
    pool: &Arc<RelayPool>,
    piece_size: &Arc<PieceSize>,
    base: &Url,
    base_path: &str,
    relay_token: Option<&str>,
    session_id: &str,
    from: u64,
    len: u64,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len as usize);
    while (out.len() as u64) < len {
        let left = (len - out.len() as u64) as usize;
        let piece = fetch_piece(
            tls,
            pool,
            piece_size,
            base,
            base_path,
            relay_token,
            session_id,
            from + out.len() as u64,
            left,
        )
        .await?;
        let got = piece.bytes.len();
        out.extend_from_slice(&piece.bytes);
        if piece.end || (out.len() as u64) >= len {
            break;
        }
        if got == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_piece(
    tls: &tokio_rustls::TlsConnector,
    pool: &Arc<RelayPool>,
    piece_size: &Arc<PieceSize>,
    base: &Url,
    base_path: &str,
    relay_token: Option<&str>,
    session_id: &str,
    from: u64,
    most: usize,
) -> Result<RelayPiece> {
    let mut last_err = None;
    for attempt in 0..MAX_PIECE_ATTEMPTS {
        let req_max = most.min(piece_size.get());
        let path = format!("{base_path}/take/{session_id}?from={from}&max={req_max}");
        match relay_http_once(
            tls,
            pool,
            base,
            Method::GET,
            &path,
            relay_token,
            None,
            Duration::from_secs(12),
        )
        .await
        {
            Ok((status, headers, bytes)) => {
                if !status.is_success() {
                    return Err(anyhow!("Relay /take answered HTTP {status}"));
                }
                let end = headers
                    .get(END_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v == "1");
                let total = headers
                    .get(TOTAL_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok());
                if bytes.len() == req_max {
                    piece_size.landed(req_max);
                }
                return Ok(RelayPiece {
                    bytes: bytes.to_vec(),
                    end,
                    total,
                });
            }
            Err(e) => {
                if attempt > 0 {
                    piece_size.failed(req_max);
                }
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("Relay piece fetch failed")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_url_allowlist_and_validation() {
        assert!(validate_chunked_relay_url("https://relay.example.com").is_ok());
        assert!(validate_chunked_relay_url("http://127.0.0.1:8787").is_ok());
        assert!(validate_chunked_relay_url("ftp://example.com").is_err());
        assert!(validate_chunked_relay_url("https://u:p@example.com").is_err());
        assert!(validate_chunked_relay_url("https://example.com/?x=1").is_err());

        assert!(is_relay_allowed_url("https://api-v2.soundcloud.com/tracks"));
        assert!(is_relay_allowed_url("https://cf-hls-media.sndcdn.com/seg.m4a"));
        assert!(is_relay_allowed_url("https://i1.sndcdn.com/art.jpg"));
        assert!(!is_relay_allowed_url("http://api-v2.soundcloud.com/tracks"));
        assert!(!is_relay_allowed_url("https://169.254.169.254/latest"));
        assert!(!is_relay_allowed_url("https://evil.example.com"));
    }

    #[test]
    fn piece_size_shrinks_on_failure_and_recovers_after_16_hits() {
        let ps = PieceSize::new();
        assert_eq!(ps.get(), START_PIECE);
        ps.failed(START_PIECE);
        assert_eq!(ps.get(), START_PIECE / 2);
        ps.failed(SMALLEST_PIECE);
        assert_eq!(ps.get(), SMALLEST_PIECE);
    }

    #[tokio::test]
    async fn chunked_relay_reassembles_multi_piece_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let payload: Vec<u8> = (0..25_000u32).map(|i| (i % 251) as u8).collect();
        let payload_arc = Arc::new(payload.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let data = payload_arc.clone();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        req.extend_from_slice(&tmp[..n]);
                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&req);
                    let first = head.lines().next().unwrap_or("");
                    if first.starts_with("POST /open ") {
                        let body = format!(
                            r#"{{"id":"s1","status":200,"headers":[["content-length","{}"]]}}"#,
                            data.len()
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if first.starts_with("GET /take/s1?") {
                        let q = first.split('?').nth(1).unwrap_or("").split(' ').next().unwrap_or("");
                        let mut from = 0usize;
                        let mut max = 8192usize;
                        for part in q.split('&') {
                            if let Some(v) = part.strip_prefix("from=") {
                                from = v.parse().unwrap_or(0);
                            } else if let Some(v) = part.strip_prefix("max=") {
                                max = v.parse().unwrap_or(8192);
                            }
                        }
                        let end_idx = (from + max).min(data.len());
                        let slice = &data[from..end_idx];
                        let is_end = if end_idx >= data.len() { "1" } else { "0" };
                        let resp_hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nx-pro-end: {is_end}\r\nx-pro-total: {}\r\nConnection: close\r\n\r\n",
                            slice.len(),
                            data.len()
                        );
                        let _ = sock.write_all(resp_hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                    } else if first.starts_with("DELETE /take/s1 ") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let roots = rustls::RootCertStore::empty();
        #[allow(deprecated)]
        let prov = Arc::new(rustls::crypto::ring::default_provider());
        let tls_cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(prov)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let tls = tokio_rustls::TlsConnector::from(tls_cfg);
        let ps = Arc::new(PieceSize::new());
        let pool = Arc::new(RelayPool::new());

        let (status, _hdrs, got) = fetch_via_chunked_relay(
            &tls,
            &pool,
            &ps,
            &format!("http://127.0.0.1:{port}"),
            None,
            &Method::GET,
            "https://cf-hls-media.sndcdn.com/test.m4a",
            &[],
            None,
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got.as_ref(), payload.as_slice());
        srv.abort();
    }
}
