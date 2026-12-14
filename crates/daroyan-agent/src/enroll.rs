use std::env;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use anyhow::{Context, Result};
use daroyan_protocol::enroll::{EnrollRequest, EnrollResponse};
use daroyan_protocol::host::Host;
use serde::{Deserialize, Serialize};

use crate::config::{Api, Config};

#[derive(Serialize, Deserialize)]
pub struct ServerState {
    pub server_id: String,
    pub token: String,
}

pub async fn load_or_enroll(config: &Config, host: &Host) -> Result<ServerState> {
    let path = config.agent.state_path.join("server.json");
    match fs::read_to_string(&path) {
        Ok(text) => {
            return serde_json::from_str(&text)
                .with_context(|| format!("parse {}", path.display()));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("read {}", path.display()));
        }
    }

    let install_token = config
        .api
        .token
        .clone()
        .or_else(|| env::var("DAROYAN_TOKEN").ok())
        .context("no install token: set api.token in the config or DAROYAN_TOKEN")?;
    let response = enroll_server(&config.api, &install_token, host)
        .await
        .context("enroll this server")?;
    let state = ServerState {
        server_id: response.server_id,
        token: response.token,
    };

    fs::create_dir_all(&config.agent.state_path)
        .with_context(|| format!("create {}", config.agent.state_path.display()))?;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut file| file.write_all(&serde_json::to_vec(&state)?))
        .with_context(|| format!("write {}", path.display()))?;

    Ok(state)
}

async fn enroll_server(
    api: &Api,
    install_token: &str,
    host: &Host,
) -> Result<EnrollResponse> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("daroyan-agent/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut request = client.post(format!("{}/v1/agent/enroll", api.url));
    for (name, value) in api.headers.iter() {
        request = request.header(name, value);
    }

    Ok(request
        .bearer_auth(install_token)
        .json(&EnrollRequest { host: host.clone() })
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::collect::Collector;
    use crate::collect::host::collect_host;
    use crate::config::parse_config;

    #[tokio::test]
    async fn sends_the_api_headers_on_enroll() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let api = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !String::from_utf8_lossy(&request).contains("\r\n\r\n") {
                let read = tcp.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
            }

            let body = r#"{"server_id":"s1","token":"dy_server_x"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            tcp.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).to_lowercase()
        });

        let config = parse_config(&format!(
            "api:\n  url: {url}\n  headers:\n    CF-Access-Client-Id: id.access\n    CF-Access-Client-Secret: s3cret\n"
        ))
        .unwrap();
        let collector = Collector::new();
        let host = collect_host(&config.server, &collector.system, &collector.networks);
        let response = enroll_server(&config.api, "dy_agent_x", &host).await.unwrap();
        let request = api.await.unwrap();

        assert_eq!(response.server_id, "s1");
        assert!(request.starts_with("post /v1/agent/enroll "));
        assert!(request.contains("\r\nauthorization: bearer dy_agent_x\r\n"));
        assert!(request.contains("\r\ncf-access-client-id: id.access\r\n"));
        assert!(request.contains("\r\ncf-access-client-secret: s3cret\r\n"));
    }
}
