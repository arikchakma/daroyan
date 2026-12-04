use std::net::IpAddr;
use std::time::Duration;

use hickory_resolver::config::{NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::RecordType;
use hickory_resolver::{Resolver, TokioResolver};

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::net::{blocked_error, is_reachable};
use crate::uptime::options::shorten;
use crate::uptime::probe::{Failure, Passed};

pub const RECORD_TYPES: [&str; 6] = ["A", "AAAA", "CNAME", "MX", "TXT", "NS"];

fn build_resolver(
    server: Option<&str>,
    timeout: Duration,
) -> Result<TokioResolver, Failure> {
    let mut builder = match server {
        Some(server) => {
            let ip: IpAddr = server
                .parse()
                .map_err(|_| Failure::new("The resolver must be an IP address"))?;
            if !is_reachable(ip) {
                return Err(Failure::new(blocked_error(server)));
            }
            let config =
                ResolverConfig::from_name_servers(vec![NameServerConfig::udp_and_tcp(
                    ip,
                )]);
            Resolver::builder_with_config(config, TokioRuntimeProvider::default())
        }
        None => Resolver::builder_tokio().map_err(|error| {
            Failure::new(format!("Could not read the system resolver: {error}"))
        })?,
    };

    builder.options_mut().timeout = timeout;
    builder.options_mut().attempts = 1;
    builder.options_mut().cache_size = 0;
    builder
        .build()
        .map_err(|error| Failure::new(format!("Could not start the resolver: {error}")))
}

fn to_answer(text: &str) -> String {
    text.trim_end_matches('.').to_lowercase()
}

fn to_shown_answer(answer: &str) -> &str {
    match answer.parse::<IpAddr>() {
        Ok(ip) if !is_reachable(ip) => "a private address",
        _ => answer,
    }
}

pub async fn probe(check: &UptimeCheck, timeout: Duration) -> Result<Passed, Failure> {
    let record = check.dns_record.as_deref().unwrap_or("A");
    let record_type: RecordType = record
        .parse()
        .map_err(|_| Failure::new(format!("{record} is not a record type")))?;
    let resolver = build_resolver(check.dns_resolver.as_deref(), timeout)?;

    let lookup =
        resolver
            .lookup(check.target.as_str(), record_type)
            .await
            .map_err(|error| {
                Failure::new(format!("No {record} record for {}: {error}", check.target))
            })?;
    let answers: Vec<String> = lookup
        .answers()
        .iter()
        .filter(|answer| answer.record_type() == record_type)
        .map(|answer| to_answer(&answer.data.to_string()))
        .collect();
    if answers.is_empty() {
        return Err(Failure::new(format!("No {record} record for {}", check.target)));
    }

    if let Some(expected) = &check.body_contains {
        let expected = to_answer(expected);
        if !answers.iter().any(|answer| answer.contains(&expected)) {
            let shown: Vec<&str> =
                answers.iter().map(|answer| to_shown_answer(answer)).collect();
            return Err(Failure::new(format!(
                "No {record} record contains \"{expected}\". Got {}",
                shorten(&shown.join(", "))
            )));
        }
    }
    Ok(Passed::default())
}
