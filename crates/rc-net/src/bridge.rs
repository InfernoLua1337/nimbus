use crate::http::{NetClient, TransportStream};
use anyhow::{Result, anyhow};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

const MAX_BRIDGE_CLIENTS: usize = 64;
const BRIDGE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const BRIDGE_SESSION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const MAX_BRIDGE_HEADER_BYTES: usize = 8192;

fn is_allowed_bridge_target(host: &str, port: u16) -> bool {
    if !matches!(port, 80 | 443) {
        return false;
    }
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty()
        || clean.len() > 253
        || clean.parse::<IpAddr>().is_ok()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return false;
    }
    matches!(
        clean.as_str(),
        "soundcloud.com" | "sndcdn.com" | "soundcloud.cloud"
    ) || clean.ends_with(".soundcloud.com")
        || clean.ends_with(".sndcdn.com")
        || clean.ends_with(".soundcloud.cloud")
}

/// Запущенный локальный мост (поддерживает HTTP CONNECT, SOCKS5 и раздачу `/proxy.pac` на одном порту).
/// Использует `NetClient::connect_transport_tcp` (DoH + CloudFront + SNI Desync) без MITM и сертификатов.
pub struct LocalBridgeHandle {
    pub port: u16,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl LocalBridgeHandle {
    pub fn proxy_http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn proxy_socks5_url(&self) -> String {
        format!("socks5://127.0.0.1:{}", self.port)
    }

    pub fn pac_url(&self) -> String {
        format!("http://127.0.0.1:{}/proxy.pac", self.port)
    }

    pub fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for LocalBridgeHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Поднимает сверхлёгкий локальный мост на `127.0.0.1:<preferred_port>` (или на свободном порту, если занят).
pub async fn start_local_bridge(
    net: Arc<NetClient>,
    preferred_port: u16,
) -> Result<LocalBridgeHandle> {
    let listener = match TcpListener::bind(("127.0.0.1", preferred_port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let actual_port = listener.local_addr()?.port();
    net.telemetry()
        .bridge_port
        .store(actual_port, Ordering::Relaxed);

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let net_bg = net.clone();

    tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    break;
                }
                _ = clients.join_next(), if !clients.is_empty() => {}
                accepted = listener.accept(), if clients.len() < MAX_BRIDGE_CLIENTS => {
                    let Ok((stream, _peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let net_conn = net_bg.clone();
                    clients.spawn(async move {
                        let _ = handle_client(stream, actual_port, net_conn).await;
                    });
                }
            }
        }
        clients.shutdown().await;
        let _ = net_bg.telemetry().bridge_port.compare_exchange(
            actual_port,
            0,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    });

    Ok(LocalBridgeHandle {
        port: actual_port,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn handle_client(client: TcpStream, bridge_port: u16, net: Arc<NetClient>) -> Result<()> {
    let _ = client.set_nodelay(true);
    let mut client = BufReader::with_capacity(4096, client);
    let handshake = async {
        let first = client.read_u8().await?;
        if first == 5 {
            handle_socks5(&mut client, net).await
        } else {
            handle_http_connect(&mut client, first, bridge_port, net).await
        }
    };
    if let Some(mut upstream) = tokio::time::timeout(BRIDGE_HANDSHAKE_TIMEOUT, handshake).await?? {
        tokio::time::timeout(
            BRIDGE_SESSION_TIMEOUT,
            tokio::io::copy_bidirectional(&mut client, &mut upstream),
        )
        .await??;
    }
    Ok(())
}

async fn handle_socks5(
    client: &mut BufReader<TcpStream>,
    net: Arc<NetClient>,
) -> Result<Option<TransportStream>> {
    let mut nmethods = [0u8; 1];
    client.read_exact(&mut nmethods).await?;
    let mut methods = vec![0u8; nmethods[0] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        client.write_all(&[0x05, 0xff]).await?;
        return Ok(None);
    }
    client.write_all(&[0x05, 0x00]).await?; // NO AUTH

    let mut head = [0u8; 4];
    client.read_exact(&mut head).await?;
    if head[0] != 0x05 || head[1] != 0x01 || head[2] != 0 {
        let _ = client
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Err(anyhow!("Поддерживается только SOCKS5 CONNECT"));
    }

    let host = match head[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip).await?;
            IpAddr::V4(Ipv4Addr::from(ip)).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut dom = vec![0u8; len[0] as usize];
            client.read_exact(&mut dom).await?;
            String::from_utf8_lossy(&dom).into_owned()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip).await?;
            IpAddr::V6(Ipv6Addr::from(ip)).to_string()
        }
        _ => return Err(anyhow!("Неизвестный тип адреса SOCKS5")),
    };

    let mut port_bytes = [0u8; 2];
    client.read_exact(&mut port_bytes).await?;
    let port = u16::from_be_bytes(port_bytes);

    if !is_allowed_bridge_target(&host, port) {
        let _ = client
            .write_all(&[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Err(anyhow!("Локальный мост разрешает только домены SoundCloud/CDN"));
    }

    if port == 443 {
        net.ensure_strategy_for_host(&host, port).await;
    }

    match net.connect_transport_tcp(&host, port).await {
        Ok(upstream) => {
            let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
            let mut reply = vec![0x05, 0x00, 0x00, 0x01];
            if let IpAddr::V4(v4) = bind_addr.ip() {
                reply.extend_from_slice(&v4.octets());
            }
            reply.extend_from_slice(&bind_addr.port().to_be_bytes());
            client.write_all(&reply).await?;
            Ok(Some(upstream))
        }
        Err(e) => {
            let _ = client
                .write_all(&[0x05, 0x04, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            Err(e)
        }
    }
}

async fn handle_http_connect(
    client: &mut BufReader<TcpStream>,
    first_byte: u8,
    bridge_port: u16,
    net: Arc<NetClient>,
) -> Result<Option<TransportStream>> {
    let mut header_buf = Vec::with_capacity(512);
    header_buf.push(first_byte);
    let mut byte = [0u8; 1];
    while header_buf.len() <= MAX_BRIDGE_HEADER_BYTES {
        if header_buf.ends_with(b"\r\n\r\n") || header_buf.ends_with(b"\n\n") {
            break;
        }
        if header_buf.len() == MAX_BRIDGE_HEADER_BYTES {
            client.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
            return Ok(None);
        }
        let n = client.read(&mut byte).await?;
        if n == 0 {
            return Ok(None);
        }
        header_buf.push(byte[0]);
    }
    if !(header_buf.ends_with(b"\r\n\r\n") || header_buf.ends_with(b"\n\n")) {
        client.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
        return Ok(None);
    }

    let req_text = String::from_utf8_lossy(&header_buf);
    let first_line = req_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    // Раздача PAC-скрипта для встроенного браузера: проксируем домены SoundCloud/CDN строго через мост
    // (без `; DIRECT`, чтобы Chromium не сваливался в прямой заблокированный маршрут после единичного таймаута).
    if method.eq_ignore_ascii_case("GET")
        && (target == "/proxy.pac"
            || target.starts_with("/proxy.pac?")
            || target.ends_with("/proxy.pac"))
    {
        let pac = format!(
            "function FindProxyForURL(url, host) {{\n\
               host = host.toLowerCase().replace(/\\.$/, \"\");\n\
               if (host === \"soundcloud.com\" || dnsDomainIs(host, \".soundcloud.com\") ||\n\
                   host === \"sndcdn.com\" || dnsDomainIs(host, \".sndcdn.com\") ||\n\
                   host === \"soundcloud.cloud\" || dnsDomainIs(host, \".soundcloud.cloud\")) {{\n\
                 return \"PROXY 127.0.0.1:{bridge_port}\";\n\
               }}\n\
               return \"DIRECT\";\n\
             }}\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
            pac.len(),
            pac
        );
        client.write_all(resp.as_bytes()).await?;
        return Ok(None);
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, 443)?;
        if !is_allowed_bridge_target(&host, port) {
            let _ = client
                .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .await;
            return Ok(None);
        }
        if port == 443 {
            net.ensure_strategy_for_host(&host, port).await;
        }
        match net.connect_transport_tcp(&host, port).await {
            Ok(upstream) => {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                Ok(Some(upstream))
            }
            Err(e) => {
                let _ = client
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                    .await;
                Err(e)
            }
        }
    } else {
        // Обычный не-HTTPS HTTP-запрос через прокси: разрешаем только http:// на домены SoundCloud/CDN.
        let url = url::Url::parse(target)?;
        if url.scheme() != "http" {
            let _ = client
                .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .await;
            return Ok(None);
        }
        let host = url
            .host_str()
            .ok_or_else(|| anyhow!("HTTP proxy request missing host"))?
            .to_string();
        let port = url.port().unwrap_or(80);
        if !is_allowed_bridge_target(&host, port) {
            let _ = client
                .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .await;
            return Ok(None);
        }
        let mut upstream = net.connect_transport_tcp(&host, port).await?;
        let mut filtered = String::with_capacity(req_text.len());
        for line in req_text.split_inclusive('\n') {
            if line
                .to_ascii_lowercase()
                .starts_with("proxy-authorization:")
            {
                continue;
            }
            filtered.push_str(line);
        }
        upstream.write_all(filtered.as_bytes()).await?;
        Ok(Some(upstream))
    }
}

fn split_host_port(target: &str, default_port: u16) -> Result<(String, u16)> {
    let target = target.trim();
    if let Some(rest) = target.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| anyhow!("Некорректный IPv6-адрес CONNECT"))?;
        if after.is_empty() {
            return Ok((host.to_string(), default_port));
        }
        let port_str = after
            .strip_prefix(':')
            .ok_or_else(|| anyhow!("Некорректный порт CONNECT"))?;
        let port = port_str.parse::<u16>()?;
        anyhow::ensure!(port != 0, "Нулевой порт CONNECT недопустим");
        return Ok((host.to_string(), port));
    }
    if let Some((h, p)) = target.rsplit_once(':') {
        let port = p.parse::<u16>()?;
        anyhow::ensure!(port != 0, "Нулевой порт CONNECT недопустим");
        Ok((h.to_string(), port))
    } else {
        Ok((target.to_string(), default_port))
    }
}
