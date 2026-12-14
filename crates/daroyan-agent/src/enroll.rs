use std::env;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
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
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("daroyan-agent/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .post(format!("{}/v1/agent/enroll", api.url))
        .headers(api.headers.clone())
        .bearer_auth(install_token)
        .json(&EnrollRequest { host: host.clone() })
        .send()
        .await?;
    if response.status().is_redirection() {
        bail!(
            "the API answered with a redirect ({}). Check api.url, and api.headers if the API is behind an access proxy",
            response.status()
        );
    }

    Ok(response.error_for_status()?.json().await?)
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::collect::Collector;
    use crate::collect::host::collect_host;

    async fn serve_once(response: String) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let api = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = tcp.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "the agent closed the connection early");
                request.extend_from_slice(&buffer[..read]);
            }

            tcp.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).to_lowercase()
        });

        (url, api)
    }

    async fn enroll(url: &str) -> Result<EnrollResponse> {
        let mut config = Config::default();
        config.api.url = url.to_string();
        let headers = &mut config.api.headers;
        headers.insert("cf-access-client-id", HeaderValue::from_static("id.access"));
        headers.insert("cf-access-client-secret", HeaderValue::from_static("s3cret"));
        let collector = Collector::new();
        let host = collect_host(&config.server, &collector.system, &collector.networks);

        enroll_server(&config.api, "dy_agent_x", &host).await
    }

    #[tokio::test]
    async fn sends_the_api_headers_on_enroll() {
        let body = r#"{"server_id":"s1","token":"dy_server_x"}"#;
        let (url, api) = serve_once(format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        ))
        .await;

        let response = enroll(&url).await.unwrap();
        let request = api.await.unwrap();

        assert_eq!(response.server_id, "s1");
        assert!(request.starts_with("post /v1/agent/enroll "));
        assert!(request.contains("\r\nauthorization: bearer dy_agent_x\r\n"));
        assert!(request.contains("\r\ncf-access-client-id: id.access\r\n"));
        assert!(request.contains("\r\ncf-access-client-secret: s3cret\r\n"));
    }

    #[tokio::test]
    async fn does_not_follow_redirects_on_enroll() {
        let (url, api) = serve_once(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:9/login\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                .to_string(),
        )
        .await;

        let error = format!("{:#}", enroll(&url).await.unwrap_err());
        api.await.unwrap();

        assert!(error.contains("redirect (302 Found)"), "{error}");
        assert!(!error.contains("s3cret"));
    }
}
