pub mod bridge;
pub mod cf_edge;
pub mod chunked_relay;
pub mod config;
pub mod desync;
pub mod doh;
pub mod http;
pub mod probe_env;
pub mod selftest;
pub mod strategy;

pub use bridge::{LocalBridgeHandle, start_local_bridge};
pub use chunked_relay::{is_relay_allowed_url, validate_chunked_relay_url};
pub use config::{
    AttemptEvent, DesyncStrategy, NetConfig, NetMode, NetTelemetry, NetTelemetrySnapshot,
};
pub use http::{
    DEFAULT_USER_AGENT, HttpResponse, NetClient, TransportStream, classify_network_error,
    validate_api_relay_url, validate_proxy_url,
};
pub use probe_env::{NetEnvInfo, detect_net_env};
pub use selftest::{QuickSelftestResult, run_quick_selftest};
pub use strategy::{
    DiagnosticReport, DiagnosticStep, HostGroup, PersistedStrategyEntry, StrategyCache,
};
