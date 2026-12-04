use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::net::UdpSocket;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::uptime::probe::{Failure, Passed, resolve, split_host_port};

const MAX_REPLY_BYTES: usize = 64 * 1024;

fn get_local_address(remote: SocketAddr) -> SocketAddr {
    match remote {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    }
}

fn to_failure(error: std::io::Error) -> Failure {
    Failure::new(match error.kind() {
        ErrorKind::ConnectionRefused => "The port is closed".to_string(),
        _ => format!("UDP failed: {error}"),
    })
}

pub async fn probe(check: &UptimeCheck) -> Result<Passed, Failure> {
    let (host, port) = split_host_port(&check.target)?;
    let remote = resolve(host, port).await?[0];

    let socket = UdpSocket::bind(get_local_address(remote)).await.map_err(to_failure)?;
    socket.connect(remote).await.map_err(to_failure)?;
    let payload = check.request_body.as_deref().unwrap_or_default();
    socket.send(payload.as_bytes()).await.map_err(to_failure)?;

    let mut buffer = vec![0; MAX_REPLY_BYTES];
    let size = socket.recv(&mut buffer).await.map_err(to_failure)?;
    let reply = String::from_utf8_lossy(&buffer[..size]);

    if let Some(text) = &check.body_contains
        && !reply.contains(text.as_str())
    {
        return Err(Failure::new(format!("The response does not contain \"{text}\"")));
    }
    Ok(Passed::default())
}
