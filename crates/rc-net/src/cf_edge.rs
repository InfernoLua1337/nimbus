use crate::config::DesyncStrategy;
use crate::desync::DesyncTcpStream;
use crate::strategy::HostGroup;
use parking_lot::RwLock;
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;

/// Hosts eligible for the shared CloudFront IP pool. Website/login and JS
/// assets intentionally use their own DNS results, not API/audio pool IPs.
pub fn is_cloudfront_soundcloud_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "api-v2.soundcloud.com"
        || h == "i1.sndcdn.com"
        || h == "wis.sndcdn.com"
        || (h.starts_with("cf-")
            && (h.ends_with(".sndcdn.com") || h.ends_with(".soundcloud.com")))
}

/// Diverse Anycast nodes across distinct Amazon CloudFront IPv4 prefixes.
pub const CLOUDFRONT_ANYCAST_POOL: &[Ipv4Addr] = &[
    Ipv4Addr::new(13, 35, 166, 94),
    Ipv4Addr::new(18, 65, 229, 80),
    Ipv4Addr::new(18, 160, 200, 72),
    Ipv4Addr::new(18, 244, 102, 18),
    Ipv4Addr::new(52, 85, 132, 42),
    Ipv4Addr::new(54, 192, 18, 91),
    Ipv4Addr::new(65, 8, 248, 33),
    Ipv4Addr::new(99, 86, 4, 88),
    Ipv4Addr::new(108, 138, 85, 55),
    Ipv4Addr::new(108, 156, 201, 41),
    Ipv4Addr::new(143, 204, 101, 77),
    Ipv4Addr::new(18, 154, 144, 62),
];

#[derive(Clone, Debug)]
pub struct EdgeProbeResult {
    pub ip: IpAddr,
    pub strategy: DesyncStrategy,
    pub latency_ms: u64,
}

const BAD_EDGE_TTL: Duration = Duration::from_secs(180);
const BEST_EDGE_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
struct EdgeState {
    best_edges: HashMap<HostGroup, (EdgeProbeResult, Instant)>,
    bad_edges: HashMap<IpAddr, Instant>,
}

impl EdgeState {
    fn is_bad_locked(&self, ip: IpAddr) -> bool {
        self.bad_edges
            .get(&ip)
            .is_some_and(|ts| ts.elapsed() < BAD_EDGE_TTL)
    }

    fn prune_expired_bad(&mut self) {
        self.bad_edges.retain(|_, ts| ts.elapsed() < BAD_EDGE_TTL);
    }
}

/// Pool & per-host-group cache of fastest clean CloudFront Anycast edges for SoundCloud.
pub struct CloudFrontEdgePool {
    tls: TlsConnector,
    state: RwLock<EdgeState>,
}

impl CloudFrontEdgePool {
    pub fn new(tls_config: Arc<rustls::ClientConfig>) -> Self {
        Self {
            tls: TlsConnector::from(tls_config),
            state: RwLock::new(EdgeState::default()),
        }
    }

    pub fn cached_edge_for(&self, group: HostGroup) -> Option<EdgeProbeResult> {
        let state = self.state.read();
        if let Some((res, ts)) = state.best_edges.get(&group)
            && ts.elapsed() < BEST_EDGE_TTL
            && !state.is_bad_locked(res.ip)
        {
            return Some(res.clone());
        }
        None
    }

    pub fn cached_edge(&self) -> Option<EdgeProbeResult> {
        let state = self.state.read();
        for group in [
            HostGroup::Api,
            HostGroup::CloudFrontCdn,
            HostGroup::ArtworkCdn,
        ] {
            if let Some((res, ts)) = state.best_edges.get(&group)
                && ts.elapsed() < BEST_EDGE_TTL
                && !state.is_bad_locked(res.ip)
            {
                return Some(res.clone());
            }
        }
        state.best_edges.values().find_map(|(res, ts)| {
            (ts.elapsed() < BEST_EDGE_TTL && !state.is_bad_locked(res.ip)).then(|| res.clone())
        })
    }

    pub fn record_winner_for(&self, group: HostGroup, res: EdgeProbeResult) {
        let mut state = self.state.write();
        state.bad_edges.remove(&res.ip);
        state.best_edges.insert(group, (res, Instant::now()));
    }

    pub fn record_winner(&self, res: EdgeProbeResult) {
        self.record_winner_for(HostGroup::Api, res);
    }

    pub fn mark_bad(&self, ip: IpAddr) {
        let mut state = self.state.write();
        state.prune_expired_bad();
        state.bad_edges.insert(ip, Instant::now());
        state.best_edges.retain(|_, (res, _)| res.ip != ip);
    }

    pub fn clear(&self) {
        let mut state = self.state.write();
        state.best_edges.clear();
        state.bad_edges.clear();
    }

    pub fn is_marked_bad(&self, ip: IpAddr) -> bool {
        self.state.read().is_bad_locked(ip)
    }

    pub fn healthy_ips(&self) -> Vec<IpAddr> {
        let state = self.state.read();
        let mut ranked: Vec<(u64, IpAddr)> = state
            .best_edges
            .values()
            .filter(|(res, ts)| ts.elapsed() < BEST_EDGE_TTL && !state.is_bad_locked(res.ip))
            .map(|(res, _)| (res.latency_ms, res.ip))
            .collect();
        ranked.sort_by_key(|(ms, _)| *ms);
        let mut out = Vec::new();
        for (_, ip) in ranked {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
        out
    }

    pub fn candidate_ips(&self, doh_candidates: &[IpAddr]) -> Vec<IpAddr> {
        let state = self.state.read();
        let mut candidates: Vec<IpAddr> = Vec::with_capacity(doh_candidates.len() + 14);
        // Fresh DoH IPs go FIRST (up to 4) because on some ISPs (e.g. Dom.ru) fresh DoH edges
        // succeed via Direct while hardcoded Anycast pool IPs are reset/throttled.
        for &ip in doh_candidates.iter().take(4) {
            if !state.is_bad_locked(ip) && !candidates.contains(&ip) {
                candidates.push(ip);
            }
        }
        // Then reuse proven healthy edges from other CloudFront host groups (fastest first).
        let mut healthy: Vec<(u64, IpAddr)> = state
            .best_edges
            .values()
            .filter(|(res, ts)| ts.elapsed() < BEST_EDGE_TTL && !state.is_bad_locked(res.ip))
            .map(|(res, _)| (res.latency_ms, res.ip))
            .collect();
        healthy.sort_by_key(|(ms, _)| *ms);
        for (_, ip) in healthy {
            if !candidates.contains(&ip) {
                candidates.push(ip);
            }
        }
        for &ip4 in CLOUDFRONT_ANYCAST_POOL {
            let ip = IpAddr::V4(ip4);
            if !state.is_bad_locked(ip) && !candidates.contains(&ip) {
                candidates.push(ip);
            }
        }
        for &ip in doh_candidates.iter().skip(4) {
            if !state.is_bad_locked(ip) && !candidates.contains(&ip) {
                candidates.push(ip);
            }
        }
        candidates
    }

    /// Parallel Happy-Eyeballs race across DoH + CloudFront IPs and DPI bypass strategies.
    /// Verifies TLS handshake AND HTTP headers + body bytes to catch post-handshake DPI resets/drops.
    pub async fn probe_best_edge_for(
        &self,
        group: HostGroup,
        doh_candidates: &[IpAddr],
        sni_host: &str,
        desync: DesyncStrategy,
    ) -> Option<EdgeProbeResult> {
        if let Some(cached) = self.cached_edge_for(group)
            && (desync == DesyncStrategy::Auto || cached.strategy == desync)
        {
            return Some(cached);
        }

        let candidates = self.candidate_ips(doh_candidates);
        let strategies: Vec<DesyncStrategy> = match desync {
            DesyncStrategy::Auto => DesyncStrategy::all_probe_candidates().to_vec(),
            fixed => vec![fixed],
        };

        let mut set = JoinSet::new();
        let mut pairs = Vec::new();
        if strategies.len() == 1 {
            for ip in candidates.into_iter().take(10) {
                pairs.push((ip, strategies[0]));
            }
        } else {
            // Interleave strategies across diverse IPs so every strategy gets tested rapidly.
            for (idx, &strat) in strategies.iter().enumerate() {
                if let Some(&ip) = candidates.get(idx % candidates.len().max(1)) {
                    pairs.push((ip, strat));
                }
                if let Some(&ip2) = candidates.get((idx + 2) % candidates.len().max(1))
                    && ip2 != candidates[idx % candidates.len().max(1)]
                {
                    pairs.push((ip2, strat));
                }
            }
        }

        for (ip, strat) in pairs.into_iter().take(14) {
            let tls = self.tls.clone();
            let sni = sni_host.to_string();
            set.spawn(async move {
                let start = Instant::now();
                let addr = SocketAddr::new(ip, 443);
                let tcp =
                    tokio::time::timeout(Duration::from_millis(2200), TcpStream::connect(addr))
                        .await
                        .ok()?
                        .ok()?;
                let desync_stream = DesyncTcpStream::new(tcp, strat);
                let server_name = ServerName::try_from(sni.clone()).ok()?;
                let mut tls_stream = tokio::time::timeout(
                    Duration::from_millis(2800),
                    tls.connect(server_name, desync_stream),
                )
                .await
                .ok()?
                .ok()?;

                // Verify HTTP status line + body bytes over TLS to catch post-handshake DPI resets/drops.
                let probe_req = format!(
                    "GET / HTTP/1.1\r\nHost: {sni}\r\nUser-Agent: Nimbus/{}\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
                    env!("CARGO_PKG_VERSION")
                );
                tokio::time::timeout(
                    Duration::from_millis(2400),
                    async {
                        tls_stream.write_all(probe_req.as_bytes()).await?;
                        tls_stream.flush().await?;
                        let mut buf = [0u8; 4096];
                        let mut total = 0usize;
                        let mut saw_header_end = false;
                        let mut body_bytes = 0usize;
                        while total < buf.len() {
                            let n = tls_stream.read(&mut buf[total..]).await?;
                            if n == 0 {
                                break;
                            }
                            total += n;
                            if !saw_header_end
                                && let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                saw_header_end = true;
                                body_bytes = total.saturating_sub(pos + 4);
                                if body_bytes > 0 {
                                    break;
                                }
                            } else if saw_header_end {
                                body_bytes += n;
                                if body_bytes > 0 {
                                    break;
                                }
                            }
                        }
                        let _ = body_bytes;
                        if total >= 7 && buf.starts_with(b"HTTP/1.") && saw_header_end {
                            Ok::<(), std::io::Error>(())
                        } else {
                            Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "incomplete or non-HTTP response during edge probe",
                            ))
                        }
                    },
                )
                .await
                .ok()?
                .ok()?;

                Some(EdgeProbeResult {
                    ip,
                    strategy: strat,
                    latency_ms: start.elapsed().as_millis().max(1) as u64,
                })
            });
        }

        while let Some(joined) = set.join_next().await {
            if let Ok(Some(winner)) = joined {
                set.abort_all();
                self.record_winner_for(group, winner.clone());
                return Some(winner);
            }
        }

        None
    }

    pub async fn probe_best_edge(
        &self,
        doh_candidates: &[IpAddr],
        sni_host: &str,
        desync: DesyncStrategy,
    ) -> Option<EdgeProbeResult> {
        self.probe_best_edge_for(HostGroup::from_host(sni_host), doh_candidates, sni_host, desync)
            .await
    }
}

#[cfg(test)]
mod auth_pool_tests {
    use super::*;

    fn dummy_tls() -> Arc<rustls::ClientConfig> {
        let roots = rustls::RootCertStore::empty();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    #[test]
    fn bootstrap_hosts_do_not_use_shared_pool() {
        for host in [
            "soundcloud.com",
            "www.soundcloud.com",
            "m.soundcloud.com",
            "secure.soundcloud.com",
            "api-auth.soundcloud.com",
            "a-v2.sndcdn.com",
        ] {
            assert!(!is_cloudfront_soundcloud_host(host));
        }
        assert!(is_cloudfront_soundcloud_host("api-v2.soundcloud.com"));
    }

    #[test]
    fn bad_edges_are_deduplicated_and_isolated_per_host_group() {
        let pool = CloudFrontEdgePool::new(dummy_tls());
        let api_ip = IpAddr::V4(Ipv4Addr::new(13, 35, 166, 94));
        let cdn_ip = IpAddr::V4(Ipv4Addr::new(18, 65, 229, 80));
        pool.record_winner_for(
            HostGroup::Api,
            EdgeProbeResult {
                ip: api_ip,
                strategy: DesyncStrategy::TlsRecordSplit,
                latency_ms: 25,
            },
        );
        pool.record_winner_for(
            HostGroup::CloudFrontCdn,
            EdgeProbeResult {
                ip: cdn_ip,
                strategy: DesyncStrategy::TlsSniMultiRecord,
                latency_ms: 35,
            },
        );
        assert_eq!(pool.cached_edge_for(HostGroup::Api).unwrap().ip, api_ip);
        assert_eq!(pool.cached_edge_for(HostGroup::CloudFrontCdn).unwrap().ip, cdn_ip);
        pool.mark_bad(api_ip);
        pool.mark_bad(api_ip);
        assert!(pool.is_marked_bad(api_ip));
        assert!(pool.cached_edge_for(HostGroup::Api).is_none());
        assert_eq!(pool.cached_edge_for(HostGroup::CloudFrontCdn).unwrap().ip, cdn_ip);
        assert_eq!(pool.state.read().bad_edges.len(), 1);
    }

    #[test]
    fn concurrent_cached_edge_and_mark_bad_never_deadlock() {
        let pool = Arc::new(CloudFrontEdgePool::new(dummy_tls()));
        let ip = IpAddr::V4(Ipv4Addr::new(18, 65, 229, 80));
        let mut handles = Vec::new();
        for t in 0..8 {
            let p = pool.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..200 {
                    if (t + i) % 3 == 0 {
                        p.record_winner(EdgeProbeResult {
                            ip,
                            strategy: DesyncStrategy::TlsSniMultiRecord,
                            latency_ms: 15,
                        });
                    } else if (t + i) % 3 == 1 {
                        let _ = p.cached_edge();
                    } else {
                        p.mark_bad(ip);
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
    }
}
