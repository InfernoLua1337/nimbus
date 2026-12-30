use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::mpsc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamerOverlayConfig {
    /// Streamer mode / Local HTTP server is OFF by default and must be explicitly enabled in Settings.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_obs_port")]
    pub port: u16,
    /// Enable local JSON player control endpoints (`/api/status`, `/api/toggle`, `/api/next`, `/api/prev`, `/api/volume`, `/api/seek`, `/api/eq`).
    #[serde(default = "default_true")]
    pub enable_control_api: bool,
    /// Optional secret token required on `/api/*` control endpoints (`Authorization: Bearer <token>`, `X-API-Token`, or `?token=`).
    #[serde(default)]
    pub api_token: Option<String>,
}

fn default_obs_port() -> u16 {
    17895
}

impl Default for StreamerOverlayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_obs_port(),
            enable_control_api: true,
            api_token: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ObsControlCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    SetVolume(f32),
    Seek(f64),
    SetEqPreset(Option<String>),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObsNowPlaying {
    pub track_id: u64,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub artwork_url: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub progress: f32,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: String,
    pub eq_preset: String,
    pub loudness_lufs: Option<f32>,
    #[serde(default)]
    pub lyric_line: String,
}

#[derive(Debug, Clone)]
struct ObsRuntimeConfig {
    control_enabled: bool,
    token: Option<String>,
}

/// Lightweight local HTTP server (`127.0.0.1:<port>`) for OBS Studio Browser Source (`/overlay`, `/now.json`)
/// and optional JSON player control API (`/api/*`, strictly bound to localhost with token auth & POST-only mutations).
pub struct ObsOverlayServer {
    state: Arc<RwLock<ObsNowPlaying>>,
    runtime_cfg: Arc<RwLock<ObsRuntimeConfig>>,
    cmd_tx: mpsc::SyncSender<ObsControlCommand>,
    cmd_rx: mpsc::Receiver<ObsControlCommand>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    active_port: u16,
}

impl ObsOverlayServer {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(64);
        Self {
            state: Arc::new(RwLock::new(ObsNowPlaying::default())),
            runtime_cfg: Arc::new(RwLock::new(ObsRuntimeConfig {
                control_enabled: true,
                token: None,
            })),
            cmd_tx,
            cmd_rx,
            shutdown_tx: None,
            active_port: 0,
        }
    }

    pub fn update_state(&self, mut now: ObsNowPlaying) {
        let mut st = self.state.write();
        if now.lyric_line.is_empty() && st.track_id == now.track_id {
            now.lyric_line = std::mem::take(&mut st.lyric_line);
        }
        *st = now;
    }

    pub fn set_lyric_line(&self, track_id: u64, line: String) {
        let mut st = self.state.write();
        if st.track_id == track_id {
            st.lyric_line = line;
        } else if line.is_empty() {
            st.lyric_line.clear();
        }
    }

    pub fn drain_commands(&self) -> Vec<ObsControlCommand> {
        self.cmd_rx.try_iter().collect()
    }

    pub fn sync_config(&mut self, rt: &Handle, cfg: &StreamerOverlayConfig) {
        if !cfg.enabled {
            self.stop();
            return;
        }
        let port = cfg.port.max(1024);
        let clean_token = cfg
            .api_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Update token/control flag live without closing/rebinding the listening socket on the same port.
        {
            let mut rcfg = self.runtime_cfg.write();
            rcfg.control_enabled = cfg.enable_control_api;
            rcfg.token = clean_token;
        }

        if self.shutdown_tx.is_some() && self.active_port == port {
            return;
        }
        self.stop();

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let state_cl = self.state.clone();
        let rcfg_cl = self.runtime_cfg.clone();
        let cmd_tx = self.cmd_tx.clone();

        self.shutdown_tx = Some(shutdown_tx);
        self.active_port = port;

        rt.spawn(async move {
            let mut listener_opt = None;
            for attempt in 0..5 {
                match TcpListener::bind(("127.0.0.1", port)).await {
                    Ok(l) => {
                        listener_opt = Some(l);
                        break;
                    }
                    Err(_) if attempt < 4 => {
                        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    }
                    Err(_) => break,
                }
            }
            let Some(listener) = listener_opt else {
                tracing::warn!("OBS overlay failed to bind 127.0.0.1:{port}");
                return;
            };
            let conn_limit = Arc::new(tokio::sync::Semaphore::new(32));
            let io_timeout = std::time::Duration::from_secs(3);
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        break;
                    }
                    acc = listener.accept() => {
                        let Ok((mut sock, _)) = acc else { continue; };
                        let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
                            drop(sock);
                            continue;
                        };
                        let st = state_cl.clone();
                        let rcfg = rcfg_cl.clone();
                        let tx = cmd_tx.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let Ok(req_bytes) = read_http_request(&mut sock, io_timeout).await else {
                                return;
                            };
                            if req_bytes.is_empty() {
                                return;
                            }
                            let req = String::from_utf8_lossy(&req_bytes);
                            let snap_cfg = rcfg.read().clone();
                            let resp = handle_local_http_request(
                                &req,
                                &st,
                                &tx,
                                snap_cfg.control_enabled,
                                snap_cfg.token.as_deref(),
                            );
                            let _ = tokio::time::timeout(io_timeout, sock.write_all(&resp)).await;
                        });
                    }
                }
            }
        });
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.active_port = 0;
    }
}

async fn read_http_request(
    sock: &mut tokio::net::TcpStream,
    timeout: std::time::Duration,
) -> std::io::Result<Vec<u8>> {
    const MAX_REQ: usize = 4096;
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    let mut expected_total: Option<usize> = None;

    let res = tokio::time::timeout(timeout, async {
        while buf.len() < MAX_REQ {
            let to_read = (MAX_REQ - buf.len()).min(chunk.len());
            let n = sock.read(&mut chunk[..to_read]).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if expected_total.is_none()
                && let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let body_start = hdr_end + 4;
                let hdr_text = String::from_utf8_lossy(&buf[..hdr_end]);
                let content_len = hdr_text
                    .lines()
                    .skip(1)
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| val.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                expected_total = Some((body_start + content_len).min(MAX_REQ));
            }
            if let Some(total) = expected_total
                && buf.len() >= total
            {
                break;
            }
        }
        Ok::<_, std::io::Error>(())
    })
    .await;

    match res {
        Ok(Ok(())) => Ok(buf),
        Ok(Err(e)) => Err(e),
        Err(_) => Ok(buf),
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(percent_decode(v));
        }
    }
    None
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_authorized(req_headers: &str, query: &str, expected: Option<&str>) -> bool {
    let Some(secret) = expected else {
        return true;
    };
    if let Some(tok) = parse_query_param(query, "token")
        && constant_time_eq(&tok, secret)
    {
        return true;
    }
    for line in req_headers.lines().skip(1) {
        if let Some((name, val)) = line.split_once(':') {
            let val = val.trim();
            if name.eq_ignore_ascii_case("x-api-token") && constant_time_eq(val, secret) {
                return true;
            }
            if name.eq_ignore_ascii_case("authorization")
                && let Some(bearer) = val
                    .strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
                && constant_time_eq(bearer.trim(), secret)
            {
                return true;
            }
        }
    }
    false
}

fn format_http_bytes_response(
    status: &str,
    content_type: &str,
    body: &[u8],
    allow_cors: bool,
    cache_control: &str,
) -> Vec<u8> {
    let cors_headers = if allow_cors {
        "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{cors_headers}Cache-Control: {cache_control}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = Vec::with_capacity(head.len() + body.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out
}

fn format_http_response(status: &str, content_type: &str, body: &str, allow_cors: bool) -> Vec<u8> {
    format_http_bytes_response(status, content_type, body.as_bytes(), allow_cors, "no-store")
}

fn embedded_font(path: &str) -> Option<&'static [u8]> {
    match path {
        "/fonts/GolosText-Regular.ttf" => Some(FONT_GOLOS_REGULAR),
        "/fonts/GolosText-Medium.ttf" => Some(FONT_GOLOS_MEDIUM),
        "/fonts/GolosText-SemiBold.ttf" => Some(FONT_GOLOS_SEMIBOLD),
        "/fonts/GolosText-Bold.ttf" => Some(FONT_GOLOS_BOLD),
        "/fonts/Unbounded-Bold.ttf" => Some(FONT_UNBOUNDED_BOLD),
        "/fonts/Unbounded-ExtraBold.ttf" => Some(FONT_UNBOUNDED_EXTRABOLD),
        _ => None,
    }
}

fn handle_local_http_request(
    raw_req: &str,
    state: &RwLock<ObsNowPlaying>,
    tx: &mpsc::SyncSender<ObsControlCommand>,
    control_enabled: bool,
    expected_token: Option<&str>,
) -> Vec<u8> {
    let (headers_part, body_part) = raw_req.split_once("\r\n\r\n").unwrap_or((raw_req, ""));
    let first_line = headers_part.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    if method.eq_ignore_ascii_case("OPTIONS") {
        let is_public_obs = matches!(
            path,
            "/" | "/overlay" | "/styles.css" | "/app.js" | "/now.json"
        ) || embedded_font(path).is_some();
        return format_http_response("204 No Content", "text/plain", "", is_public_obs);
    }

    // Embedded OBS Studio & TikTok LIVE Overlay (16:9 / 9:16 + Safe-Zone Studio)
    if path == "/" || path == "/overlay" {
        return format_http_response("200 OK", "text/html; charset=utf-8", OBS_OVERLAY_HTML, true);
    }
    if path == "/styles.css" {
        return format_http_response("200 OK", "text/css; charset=utf-8", OBS_OVERLAY_CSS, true);
    }
    if path == "/app.js" {
        return format_http_response(
            "200 OK",
            "application/javascript; charset=utf-8",
            OBS_OVERLAY_JS,
            true,
        );
    }
    if let Some(font_bytes) = embedded_font(path) {
        return format_http_bytes_response(
            "200 OK",
            "font/ttf",
            font_bytes,
            true,
            "public, max-age=604800",
        );
    }
    if path == "/now.json" {
        let json = serde_json::to_string(&*state.read()).unwrap_or_else(|_| "{}".to_string());
        return format_http_response("200 OK", "application/json; charset=utf-8", &json, true);
    }

    // Extended Local Control API (`/api/*`) — no wildcard CORS, POST-only mutations!
    if path.starts_with("/api/") {
        if !control_enabled {
            return format_http_response(
                "403 Forbidden",
                "application/json; charset=utf-8",
                r#"{"ok":false,"error":"control_api_disabled"}"#,
                false,
            );
        }
        if !is_authorized(headers_part, query, expected_token) {
            return format_http_response(
                "401 Unauthorized",
                "application/json; charset=utf-8",
                r#"{"ok":false,"error":"unauthorized"}"#,
                false,
            );
        }
        if path == "/api/status" {
            let json = serde_json::to_string(&*state.read()).unwrap_or_else(|_| "{}".to_string());
            return format_http_response("200 OK", "application/json; charset=utf-8", &json, false);
        }

        // Prevent cross-site GET CSRF against playback/volume/EQ control endpoints.
        if !method.eq_ignore_ascii_case("POST") {
            return format_http_response(
                "405 Method Not Allowed",
                "application/json; charset=utf-8",
                r#"{"ok":false,"error":"method_not_allowed"}"#,
                false,
            );
        }

        let json_body: Option<serde_json::Value> =
            serde_json::from_str(body_part.trim()).ok();

        let cmd = match path {
            "/api/play" => Some(ObsControlCommand::Play),
            "/api/pause" => Some(ObsControlCommand::Pause),
            "/api/toggle" => Some(ObsControlCommand::Toggle),
            "/api/next" => Some(ObsControlCommand::Next),
            "/api/prev" => Some(ObsControlCommand::Prev),
            "/api/volume" => {
                let v = parse_query_param(query, "value")
                    .and_then(|s| s.parse::<f32>().ok())
                    .or_else(|| {
                        json_body
                            .as_ref()
                            .and_then(|j| j.get("volume").and_then(|v| v.as_f64()))
                            .map(|v| v as f32)
                    })
                    .filter(|val| val.is_finite());
                v.map(|val| ObsControlCommand::SetVolume(val.clamp(0.0, 1.0)))
            }
            "/api/seek" => {
                let s = parse_query_param(query, "seconds")
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| {
                        json_body
                            .as_ref()
                            .and_then(|j| j.get("seconds").and_then(|v| v.as_f64()))
                    })
                    .filter(|sec| sec.is_finite());
                s.map(|sec| ObsControlCommand::Seek(sec.max(0.0)))
            }
            "/api/eq" => {
                let preset = parse_query_param(query, "preset")
                    .or_else(|| {
                        json_body
                            .as_ref()
                            .and_then(|j| j.get("preset").and_then(|v| v.as_str()))
                            .map(ToString::to_string)
                    });
                Some(ObsControlCommand::SetEqPreset(preset))
            }
            _ => None,
        };

        return match cmd {
            Some(c) => {
                let _ = tx.try_send(c);
                format_http_response(
                    "200 OK",
                    "application/json; charset=utf-8",
                    r#"{"ok":true}"#,
                    false,
                )
            }
            None => format_http_response(
                "400 Bad Request",
                "application/json; charset=utf-8",
                r#"{"ok":false,"error":"invalid_endpoint_or_params"}"#,
                false,
            ),
        };
    }

    format_http_response(
        "404 Not Found",
        "application/json; charset=utf-8",
        r#"{"ok":false,"error":"not_found"}"#,
        false,
    )
}

impl Default for ObsOverlayServer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ObsOverlayServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub const OBS_OVERLAY_HTML: &str = include_str!("../assets/obs_overlay/index.html");
pub const OBS_OVERLAY_CSS: &str = include_str!("../assets/obs_overlay/styles.css");
pub const OBS_OVERLAY_JS: &str = include_str!("../assets/obs_overlay/app.js");

pub const FONT_GOLOS_REGULAR: &[u8] = include_bytes!("../../rc-app/assets/fonts/GolosText-Regular.ttf");
pub const FONT_GOLOS_MEDIUM: &[u8] = include_bytes!("../../rc-app/assets/fonts/GolosText-Medium.ttf");
pub const FONT_GOLOS_SEMIBOLD: &[u8] = include_bytes!("../../rc-app/assets/fonts/GolosText-SemiBold.ttf");
pub const FONT_GOLOS_BOLD: &[u8] = include_bytes!("../../rc-app/assets/fonts/GolosText-Bold.ttf");
pub const FONT_UNBOUNDED_BOLD: &[u8] = include_bytes!("../../rc-app/assets/fonts/Unbounded-Bold.ttf");
pub const FONT_UNBOUNDED_EXTRABOLD: &[u8] =
    include_bytes!("../../rc-app/assets/fonts/Unbounded-ExtraBold.ttf");

#[cfg(test)]
mod tests {
    use super::*;

    fn resp_str(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).expect("utf-8 response")
    }

    #[test]
    fn streamer_mode_is_off_by_default() {
        let cfg = StreamerOverlayConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.port, 17895);
        assert!(cfg.enable_control_api);
        assert!(cfg.api_token.is_none());
        assert!(OBS_OVERLAY_JS.contains("/now.json"));
        assert!(OBS_OVERLAY_HTML.contains("/styles.css"));
        assert!(OBS_OVERLAY_HTML.contains("/app.js"));
    }

    #[test]
    fn embedded_overlay_assets_and_fonts_are_served() {
        let state = RwLock::new(ObsNowPlaying::default());
        let (tx, _rx) = mpsc::sync_channel(4);

        let r_html = resp_str(handle_local_http_request(
            "GET /overlay?layout=island&ratio=9:16 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            None,
        ));
        assert!(r_html.starts_with("HTTP/1.1 200 OK"));
        assert!(r_html.contains("text/html; charset=utf-8"));
        assert!(r_html.contains("Nimbus Now Playing"));

        let r_css = resp_str(handle_local_http_request(
            "GET /styles.css HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            None,
        ));
        assert!(r_css.starts_with("HTTP/1.1 200 OK"));
        assert!(r_css.contains("text/css; charset=utf-8"));

        let r_js = resp_str(handle_local_http_request(
            "GET /app.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            None,
        ));
        assert!(r_js.starts_with("HTTP/1.1 200 OK"));
        assert!(r_js.contains("application/javascript; charset=utf-8"));

        let r_font = handle_local_http_request(
            "GET /fonts/GolosText-Bold.ttf HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            None,
        );
        assert!(r_font.starts_with(b"HTTP/1.1 200 OK"));
        assert!(r_font.len() > 60_000);
    }

    #[test]
    fn local_api_handles_status_commands_and_token_auth() {
        let state = RwLock::new(ObsNowPlaying {
            track_id: 77,
            playing: true,
            title: "Night Drive".into(),
            artist: "Demo".into(),
            volume: 0.75,
            eq_preset: "Flat".into(),
            ..Default::default()
        });
        let (tx, rx) = mpsc::sync_channel(64);

        // Mutating GET requests must be rejected with 405 Method Not Allowed (CSRF protection)
        let r_get = resp_str(handle_local_http_request(
            "GET /api/toggle HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-123\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_get.starts_with("HTTP/1.1 405 Method Not Allowed"));
        assert!(rx.try_recv().is_err());

        // Non-finite volume (NaN) must be rejected with 400 Bad Request
        let r_nan = resp_str(handle_local_http_request(
            "POST /api/volume?value=NaN HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-123\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_nan.starts_with("HTTP/1.1 400 Bad Request"));
        assert!(rx.try_recv().is_err());

        // Unauthorized when token is configured
        let r_unauth = resp_str(handle_local_http_request(
            "POST /api/toggle HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_unauth.starts_with("HTTP/1.1 401 Unauthorized"));
        assert!(rx.try_recv().is_err());

        // Authorized via Bearer header
        let r_ok = resp_str(handle_local_http_request(
            "POST /api/toggle HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-123\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_ok.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(rx.try_recv().unwrap(), ObsControlCommand::Toggle);

        // Volume via query parameter & X-API-Token
        let r_vol = resp_str(handle_local_http_request(
            "POST /api/volume?value=0.45 HTTP/1.1\r\nHost: 127.0.0.1\r\nX-API-Token: secret-123\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_vol.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(rx.try_recv().unwrap(), ObsControlCommand::SetVolume(0.45));

        // Status JSON returns track_id & title
        let r_status = resp_str(handle_local_http_request(
            "GET /api/status?token=secret-123 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            &state,
            &tx,
            true,
            Some("secret-123"),
        ));
        assert!(r_status.starts_with("HTTP/1.1 200 OK"));
        assert!(r_status.contains("\"track_id\":77"));
        assert!(r_status.contains("\"Night Drive\""));
    }
}
