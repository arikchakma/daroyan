use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Client, Url};
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::uptime::Uptime;
use crate::uptime::probe::split_host_port;

const BOOTSTRAP_URL: &str = "https://data.iana.org/rdap/dns.json";
const TICK: Duration = Duration::from_secs(60 * 60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);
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

pub fn get_check_host(check: &UptimeCheck) -> Option<String> {
    let host = match check.kind.as_str() {
        "http" => Url::parse(&check.target).ok()?.host_str()?.to_string(),
        "tcp" | "udp" => split_host_port(&check.target).ok()?.0.to_string(),
        _ => check.target.clone(),
    };
    Some(host)
}

pub fn get_registered_domain(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.').to_lowercase();
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
        return None;
    }
    let domain = psl::domain_str(&host)?;
    let suffix = psl::suffix(domain.as_bytes())?;
    suffix.is_known().then(|| domain.to_string())
}

pub struct DomainLookup {
    client: Client,
    servers: Mutex<HashMap<String, String>>,
}

impl Default for DomainLookup {
    fn default() -> Self {
        Self {
            client: Client::builder()
                .timeout(LOOKUP_TIMEOUT)
                .user_agent(concat!("Daroyan/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("the RDAP client builds"),
            servers: Mutex::new(HashMap::new()),
        }
    }
}

impl DomainLookup {
    async fn find_server(&self, domain: &str) -> Option<String> {
        let tld = domain.rsplit('.').next()?.to_string();
        let mut servers = self.servers.lock().await;
        if servers.is_empty() {
            let bootstrap: Bootstrap =
                self.client.get(BOOTSTRAP_URL).send().await.ok()?.json().await.ok()?;
            for (tlds, urls) in bootstrap.services {
                let Some(url) =
                    urls.iter().find(|url| url.starts_with("https://")).or(urls.first())
                else {
                    continue;
                };
                for tld in tlds {
                    servers.insert(tld.to_lowercase(), url.clone());
                }
            }
        }
        servers.get(&tld).cloned()
    }

    pub async fn find_expiry(&self, domain: &str) -> Option<DateTime<Utc>> {
        let server = self.find_server(domain).await?;
        let url = format!("{}/domain/{domain}", server.trim_end_matches('/'));
        let registration: Registration = self
            .client
            .get(url)
            .header("accept", "application/rdap+json")
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;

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

pub async fn refresh_domains(
    uptime: &Uptime,
    lookup: &DomainLookup,
) -> crate::error::Result<()> {
    let now = Utc::now();
    let mut found: HashMap<String, Option<DateTime<Utc>>> = HashMap::new();

    for check in uptime.database.list_uptime_checks().await? {
        if check.paused || !is_stale(&check, now) {
            continue;
        }
        let domain = get_check_host(&check).and_then(|host| get_registered_domain(&host));
        let expires_at = match domain {
            Some(domain) => match found.get(&domain) {
                Some(expires_at) => *expires_at,
                None => {
                    let expires_at = lookup.find_expiry(&domain).await;
                    found.insert(domain, expires_at);
                    expires_at
                }
            },
            None => None,
        };
        let expires_at = expires_at.or(check.domain_expires_at);
        uptime.database.set_domain_expiry(&check.id, expires_at, now).await?;
    }
    Ok(())
}

pub fn spawn_domain_refresh(uptime: Uptime, check: UptimeCheck) {
    tokio::spawn(async move {
        let Some(domain) =
            get_check_host(&check).and_then(|host| get_registered_domain(&host))
        else {
            return;
        };
        let expires_at = DomainLookup::default().find_expiry(&domain).await;
        if let Err(error) = uptime
            .database
            .set_domain_expiry(&check.id, expires_at, Utc::now())
            .await
        {
            tracing::error!(check_id = %check.id, error = %error, "save a domain expiry date");
        }
    });
}

pub fn spawn_domain_runner(uptime: Uptime) -> JoinHandle<()> {
    tokio::spawn(async move {
        let lookup = DomainLookup::default();
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if let Err(error) = refresh_domains(&uptime, &lookup).await {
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
        assert_eq!(
            get_registered_domain("api.example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            get_registered_domain("www.example.co.uk.").as_deref(),
            Some("example.co.uk")
        );
        assert_eq!(get_registered_domain("Example.COM").as_deref(), Some("example.com"));
        assert_eq!(get_registered_domain("1.1.1.1"), None);
        assert_eq!(get_registered_domain("[::1]"), None);
        assert_eq!(get_registered_domain("localhost"), None);
        assert_eq!(get_registered_domain("db.internal"), None);
    }
}
