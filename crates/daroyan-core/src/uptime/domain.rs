use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{Client, Response, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::net::{ReachableResolver, is_reachable};
use crate::uptime::Uptime;
use crate::uptime::probe::split_host_port;

const BOOTSTRAP_URL: &str = "https://data.iana.org/rdap/dns.json";
const TICK: Duration = Duration::from_secs(60 * 60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);
const BOOTSTRAP_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const BOOTSTRAP_RETRY: Duration = Duration::from_secs(10 * 60);
const MAX_REDIRECTS: usize = 3;
const MAX_REPLY_BYTES: usize = 1024 * 1024;
const STALE_AFTER: chrono::TimeDelta = chrono::TimeDelta::hours(24);

#[derive(Deserialize)]
struct Bootstrap {
    services: Vec<(Vec<String>, Vec<String>)>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "eventAction")]
    action: String,
    #[serde(rename = "eventDate")]
    date: DateTime<Utc>,
}

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    events: Vec<Event>,
}

pub fn check_host(check: &UptimeCheck) -> Option<String> {
    let host = match check.kind.as_str() {
        "http" => Url::parse(&check.target).ok()?.host_str()?.to_string(),
        "tcp" | "udp" => split_host_port(&check.target).ok()?.0.to_string(),
        _ => check.target.clone(),
    };
    Some(host)
}

pub fn registered_domain(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_lowercase();
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
        return None;
    }
    let domain = psl::domain_str(&host)?;
    let suffix = psl::suffix(domain.as_bytes())?;
    suffix.is_known().then(|| domain.to_string())
}

fn follow_redirect(attempt: Attempt<'_>) -> reqwest::redirect::Action {
    let is_blocked = match attempt.url().host_str() {
        Some(host) => host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| !is_reachable(ip)),
        None => true,
    };
    if is_blocked || attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.stop();
    }
    attempt.follow()
}

async fn read_json<T: DeserializeOwned>(response: Response) -> Option<T> {
    let mut response = response.error_for_status().ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_REPLY_BYTES {
            return None;
        }
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Default)]
struct Servers {
    by_tld: HashMap<String, String>,
    refresh_at: Option<Instant>,
}

pub struct DomainLookup {
    client: Client,
    servers: Mutex<Servers>,
}

impl Default for DomainLookup {
    fn default() -> Self {
        Self {
            client: Client::builder()
                .timeout(LOOKUP_TIMEOUT)
                .user_agent(concat!("Daroyan/", env!("CARGO_PKG_VERSION")))
                .https_only(true)
                .dns_resolver(Arc::new(ReachableResolver))
                .redirect(Policy::custom(follow_redirect))
                .build()
                .expect("the RDAP client builds"),
            servers: Mutex::new(Servers::default()),
        }
    }
}

impl DomainLookup {
    async fn fetch_bootstrap(&self) -> Option<HashMap<String, String>> {
        let response = self.client.get(BOOTSTRAP_URL).send().await.ok()?;
        let bootstrap: Bootstrap = read_json(response).await?;

        let mut by_tld = HashMap::new();
        for (tlds, urls) in bootstrap.services {
            let Some(url) = urls.into_iter().find(|url| url.starts_with("https://"))
            else {
                continue;
            };
            for tld in tlds {
                by_tld.insert(tld.to_lowercase(), url.clone());
            }
        }
        Some(by_tld)
    }

    async fn find_server(&self, domain: &str) -> Option<String> {
        let tld = domain.rsplit('.').next()?;
        let mut servers = self.servers.lock().await;

        let now = Instant::now();
        if servers.refresh_at.is_none_or(|at| now >= at) {
            match self.fetch_bootstrap().await {
                Some(by_tld) => {
                    servers.by_tld = by_tld;
                    servers.refresh_at = Some(now + BOOTSTRAP_TTL);
                }
                None => servers.refresh_at = Some(now + BOOTSTRAP_RETRY),
            }
        }

        servers.by_tld.get(tld).cloned()
    }

    pub async fn find_expiry(&self, domain: &str) -> Option<DateTime<Utc>> {
        let server = self.find_server(domain).await?;
        let url = format!("{}/domain/{domain}", server.trim_end_matches('/'));
        let response = self
            .client
            .get(url)
            .header("accept", "application/rdap+json")
            .send()
            .await
            .ok()?;
        let registration: Registration = read_json(response).await?;

        registration
            .events
            .into_iter()
            .find(|event| event.action == "expiration")
            .map(|event| event.date)
    }
}

fn is_stale(check: &UptimeCheck, now: DateTime<Utc>) -> bool {
    check.domain_checked_at.is_none_or(|at| now - at > STALE_AFTER)
}

pub async fn refresh_domains(uptime: &Uptime) -> crate::error::Result<()> {
    let now = Utc::now();
    let mut found: HashMap<String, Option<DateTime<Utc>>> = HashMap::new();
    let mut updates: HashMap<Option<DateTime<Utc>>, Vec<String>> = HashMap::new();

    for check in uptime.database.list_uptime_checks().await? {
        if check.paused || !is_stale(&check, now) {
            continue;
        }

        let domain = check_host(&check).and_then(|host| registered_domain(&host));
        let expires_at = match domain {
            Some(domain) => match found.get(&domain) {
                Some(expires_at) => *expires_at,
                None => {
                    let expires_at = uptime.domains.find_expiry(&domain).await;
                    found.insert(domain, expires_at);
                    expires_at
                }
            },
            None => None,
        };
        updates
            .entry(expires_at.or(check.domain_expires_at))
            .or_default()
            .push(check.id);
    }

    for (expires_at, ids) in updates {
        if let Err(error) = uptime.database.set_domain_expiry(ids, expires_at, now).await
        {
            tracing::error!(error = %error, "save domain expiry dates");
        }
    }
    Ok(())
}

pub fn spawn_domain_refresh(uptime: Uptime, check: UptimeCheck) {
    tokio::spawn(async move {
        let expires_at =
            match check_host(&check).and_then(|host| registered_domain(&host)) {
                Some(domain) => uptime.domains.find_expiry(&domain).await,
                None => None,
            };
        if let Err(error) = uptime
            .database
            .set_domain_expiry(vec![check.id.clone()], expires_at, Utc::now())
            .await
        {
            tracing::error!(check_id = %check.id, error = %error, "save a domain expiry date");
        }
    });
}

pub fn spawn_domain_runner(uptime: Uptime) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if let Err(error) = refresh_domains(&uptime).await {
                tracing::error!(error = %error, "refresh domain expiry dates");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_registered_domain() {
        assert_eq!(registered_domain("api.example.com").as_deref(), Some("example.com"));
        assert_eq!(
            registered_domain("www.example.co.uk.").as_deref(),
            Some("example.co.uk")
        );
        assert_eq!(registered_domain("Example.COM").as_deref(), Some("example.com"));
        assert_eq!(registered_domain("1.1.1.1"), None);
        assert_eq!(registered_domain("[::1]"), None);
        assert_eq!(registered_domain("localhost"), None);
        assert_eq!(registered_domain("db.internal"), None);
    }
}
