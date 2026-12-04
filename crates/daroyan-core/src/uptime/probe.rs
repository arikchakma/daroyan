use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rustls::ClientConfig;
use tokio::net::TcpStream;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::net::resolve_reachable;
use crate::uptime::options::CheckKind;
use crate::uptime::{dns, http, icmp, udp};

pub use crate::uptime::http::read_cert_expiry;
pub use crate::uptime::http::{build_insecure_tls_config, build_tls_config};

pub const STATUS_UP: &str = "up";
pub const STATUS_DOWN: &str = "down";
pub const STATUS_CONFIRMING: &str = "confirming";

#[derive(Clone, Debug, Default)]
pub struct Timings {
    pub dns_ms: Option<u32>,
    pub connect_ms: Option<u32>,
    pub tls_ms: Option<u32>,
    pub ttfb_ms: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub at: DateTime<Utc>,
    pub status: &'static str,
    pub code: Option<u16>,
    pub response_ms: Option<u32>,
    pub error: Option<String>,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub packet_loss: Option<f64>,
    pub timings: Timings,
}

#[derive(Clone)]
pub struct TlsConfigs {
    pub verified: Arc<ClientConfig>,
    pub insecure: Arc<ClientConfig>,
}

impl Default for TlsConfigs {
    fn default() -> Self {
        Self {
            verified: build_tls_config(),
            insecure: build_insecure_tls_config(),
        }
    }
}

#[derive(Default)]
pub struct Passed {
    pub code: Option<u16>,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub response_ms: Option<u32>,
    pub packet_loss: Option<f64>,
}

pub struct Failure {
    pub error: String,
    pub code: Option<u16>,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub packet_loss: Option<f64>,
}

impl Failure {
    pub fn new(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            code: None,
            cert_expires_at: None,
            packet_loss: None,
        }
    }
}

pub fn to_ms(since: Instant) -> u32 {
    u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX)
}

pub fn add(total: Option<u32>, value: u32) -> Option<u32> {
    Some(total.unwrap_or_default().saturating_add(value))
}

pub fn trim_brackets(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

pub fn split_host_port(target: &str) -> Result<(&str, u16), Failure> {
    target
        .rsplit_once(':')
        .and_then(|(host, port)| Some((trim_brackets(host), port.parse().ok()?)))
        .ok_or_else(|| Failure::new("The target is not host:port"))
}

pub async fn run_probe(tls: &TlsConfigs, check: &UptimeCheck) -> Probe {
    let at = Utc::now();
    let started = Instant::now();
    let timeout = Duration::from_secs(u64::try_from(check.timeout_secs).unwrap_or(10));
    let mut timings = Timings::default();
    let kind = check.kind.parse().unwrap_or(CheckKind::Http);
    let outcome = tokio::time::timeout(timeout, async {
        match kind {
            CheckKind::Http => http::probe(tls, check, &mut timings).await,
            CheckKind::Tcp => probe_tcp(&check.target, &mut timings).await,
            CheckKind::Ping => icmp::probe(&check.target, timeout).await,
            CheckKind::Dns => dns::probe(check, timeout).await,
            CheckKind::Udp => udp::probe(check).await,
        }
    })
    .await
    .unwrap_or_else(|_| {
        Err(Failure::new(format!("Timed out after {}s", timeout.as_secs())))
    });

    match outcome {
        Ok(passed) => Probe {
            at,
            status: STATUS_UP,
            code: passed.code,
            response_ms: Some(passed.response_ms.unwrap_or_else(|| to_ms(started))),
            error: None,
            cert_expires_at: passed.cert_expires_at,
            packet_loss: passed.packet_loss,
            timings,
        },
        Err(failure) => Probe {
            at,
            status: STATUS_DOWN,
            code: failure.code,
            response_ms: None,
            error: Some(failure.error),
            cert_expires_at: failure.cert_expires_at,
            packet_loss: failure.packet_loss,
            timings,
        },
    }
}

pub async fn connect(
    host: &str,
    port: u16,
    timings: &mut Timings,
) -> Result<TcpStream, Failure> {
    let started = Instant::now();
    let addresses = resolve(host, port).await?;
    timings.dns_ms = add(timings.dns_ms, to_ms(started));

    let started = Instant::now();
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                timings.connect_ms = add(timings.connect_ms, to_ms(started));
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }

    Err(Failure::new(match last_error {
        Some(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            "Connection refused".to_string()
        }
        Some(error) => format!("Could not connect: {error}"),
        None => format!("Could not resolve {host}"),
    }))
}

pub async fn resolve(
    host: &str,
    port: u16,
) -> Result<Vec<std::net::SocketAddr>, Failure> {
    let addresses = resolve_reachable(host, port).await.map_err(|error| {
        Failure::new(match error.kind() {
            std::io::ErrorKind::PermissionDenied => error.to_string(),
            _ => format!("Could not resolve {host}"),
        })
    })?;
    if addresses.is_empty() {
        return Err(Failure::new(format!("Could not resolve {host}")));
    }
    Ok(addresses)
}

async fn probe_tcp(target: &str, timings: &mut Timings) -> Result<Passed, Failure> {
    let (host, port) = split_host_port(target)?;
    connect(host, port, timings).await?;
    Ok(Passed::default())
}
