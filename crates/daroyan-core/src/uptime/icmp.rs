use std::io::ErrorKind;
use std::net::IpAddr;
use std::time::Duration;

use surge_ping::{Client, Config, ICMP, PingIdentifier, PingSequence, SurgeError};

use crate::uptime::probe::{Failure, Passed, resolve};

const PINGS: u16 = 3;
const PAYLOAD: [u8; 32] = [0; 32];

fn open_client(ip: IpAddr) -> Result<Client, Failure> {
    let kind = if ip.is_ipv4() { ICMP::V4 } else { ICMP::V6 };
    Client::new(&Config::builder().kind(kind).build()).map_err(|error| {
        Failure::new(match error.kind() {
            ErrorKind::PermissionDenied => "Could not open an ICMP socket. Allow ping for the API user with net.ipv4.ping_group_range, or give it CAP_NET_RAW".to_string(),
            _ => format!("Could not open an ICMP socket: {error}"),
        })
    })
}

pub async fn probe(target: &str, timeout: Duration) -> Result<Passed, Failure> {
    let ip = resolve(target, 0).await?[0].ip();
    let client = open_client(ip)?;
    let mut pinger = client.pinger(ip, PingIdentifier(rand::random())).await;
    pinger.timeout(timeout / u32::from(PINGS + 1));

    let mut times = Vec::new();
    let mut last_error = None;
    for seq in 0..PINGS {
        match pinger.ping(PingSequence(seq), &PAYLOAD).await {
            Ok((_, rtt)) => times.push(rtt),
            Err(error) => last_error = Some(error),
        }
    }

    let lost = usize::from(PINGS) - times.len();
    let packet_loss = Some(lost as f64 * 100.0 / f64::from(PINGS));
    if times.is_empty() {
        let error = match last_error {
            Some(SurgeError::Timeout { .. }) | None => {
                format!("No reply to {PINGS} pings")
            }
            Some(error) => format!("Ping failed: {error}"),
        };
        return Err(Failure { packet_loss, ..Failure::new(error) });
    }

    let total: Duration = times.iter().sum();
    let average = total / u32::try_from(times.len()).unwrap_or(1);
    Ok(Passed {
        response_ms: Some(u32::try_from(average.as_millis()).unwrap_or(u32::MAX)),
        packet_loss,
        ..Passed::default()
    })
}
