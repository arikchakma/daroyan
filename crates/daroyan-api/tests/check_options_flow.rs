mod common;

use std::net::SocketAddr;

use axum::http::{HeaderMap, StatusCode as AxumStatus};
use axum::routing::{get, post};
use axum::{Json, Router};
use daroyan_api::app::{build_app, open_state};
use daroyan_core::config::Config;
use daroyan_core::db::entities::{integrations, uptime_checks};
use reqwest::{Client, StatusCode};
use sea_orm::EntityTrait;
use serde_json::{Value, json};
use tokio::net::{TcpListener, UdpSocket};

async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
    });
    format!("http://{address}")
}

async fn run(http: &Client, base: &str, check_id: &str) -> Value {
    http.post(format!("{base}/v1/uptime-checks/{check_id}/run"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn save(http: &Client, base: &str, check_id: Option<&str>, body: Value) -> Value {
    let request = match check_id {
        Some(id) => http.put(format!("{base}/v1/uptime-checks/{id}")),
        None => http.post(format!("{base}/v1/uptime-checks")),
    };
    request.json(&body).send().await.unwrap().json().await.unwrap()
}

fn is_authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .is_some_and(|value| value == "Bearer s3cret-token")
        && headers.get("x-api-key").is_some_and(|value| value == "key-123")
}

#[tokio::test]
async fn sends_secrets_and_reads_json_udp_and_redirects() {
    let dir =
        std::env::temp_dir().join(format!("daroyan-options-{}", std::process::id()));
    let state = open_state(Config {
        host: "127.0.0.1".parse().unwrap(),
        port: 0,
        database_url: format!("sqlite://{}?mode=rwc", dir.join("daroyan.db").display()),
        duckdb_path: dir.join("daroyan.duckdb"),
        retention_days: 30,
        log_retention_days: 7,
        otlp_log_budget: 1024 * 1024,
        metrics: daroyan_core::config::MetricSettings::default(),
        duckdb_max_bytes: None,
        duckdb_max_memory_bytes: 512 * 1024 * 1024,
        archive: None,
        trusted_proxies: Vec::new(),
        client_ip_header: "cf-connecting-ip".to_string(),
        app_url: Some("https://daroyan.example".to_string()),
        google_client_id: None,
        google_client_secret: None,
        allowed_emails: Vec::new(),
        slack_api_url: "https://slack.com".to_string(),
        slack_client_id: None,
        slack_client_secret: None,
        discord_client_id: None,
        discord_client_secret: None,
        telegram_bot_token: None,
        allow_private_targets: true,
        secret_key: Some("a test secret key that is long enough".to_string()),
    })
    .await
    .unwrap();
    let http = common::sign_in(&state.database).await;
    let database = state.database.clone();
    let base = serve(build_app(state)).await;

    let site = serve(
        Router::new()
            .route(
                "/status",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    if !is_authorized(&headers) || body["ping"] != true {
                        return (
                            AxumStatus::UNAUTHORIZED,
                            Json(json!({ "status": "denied" })),
                        );
                    }
                    (
                        AxumStatus::OK,
                        Json(json!({ "status": "ok", "queue": { "depth": 12 } })),
                    )
                }),
            )
            .route(
                "/moved",
                get(|| async { (AxumStatus::FOUND, [("location", "/gone")]) }),
            ),
    )
    .await;

    let check = save(
        &http,
        &base,
        None,
        json!({
            "name": "Status API",
            "kind": "http",
            "target": format!("{site}/status"),
            "method": "POST",
            "request_body": "{\"ping\": true}",
            "headers": [{ "name": "X-Api-Key", "value": "key-123" }],
            "auth": { "kind": "bearer", "token": "s3cret-token" },
            "json_path": "$.status",
            "json_op": "equals",
            "json_value": "ok",
            "timeout_secs": 5,
            "interval_secs": 30
        }),
    )
    .await;
    let check_id = check["id"].as_str().unwrap().to_string();
    assert_eq!(check["headers"], json!([{ "name": "X-Api-Key" }]));
    assert_eq!(check["auth"], json!({ "kind": "bearer" }));
    assert!(!check.to_string().contains("s3cret-token"));
    assert_eq!(run(&http, &base, &check_id).await["status"], "up");

    let stored = uptime_checks::Entity::find_by_id(check_id.as_str())
        .one(&database.conn)
        .await
        .unwrap()
        .unwrap();
    let sealed = stored.secrets.unwrap();
    assert!(sealed.starts_with("v1:"));
    assert!(!sealed.contains("s3cret-token") && !sealed.contains("key-123"));

    let mut edit = json!({
        "name": "Status API",
        "kind": "http",
        "target": format!("{site}/status"),
        "method": "POST",
        "request_body": "{\"ping\": true}",
        "headers": [{ "name": "X-Api-Key", "value": null }],
        "auth": { "kind": "bearer", "token": null },
        "json_path": "$.queue.depth",
        "json_op": "below",
        "json_value": "10",
        "timeout_secs": 5,
        "interval_secs": 30
    });
    save(&http, &base, Some(&check_id), edit.clone()).await;
    let result = run(&http, &base, &check_id).await;
    assert_eq!(result["status"], "confirming");
    assert_eq!(result["error"], "$.queue.depth is 12, not below 10");

    edit["json_value"] = json!("100");
    save(&http, &base, Some(&check_id), edit.clone()).await;
    assert_eq!(run(&http, &base, &check_id).await["status"], "up");

    edit["headers"] = json!([{ "name": "X-Other", "value": null }]);
    let missing = http
        .put(format!("{base}/v1/uptime-checks/{check_id}"))
        .json(&edit)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

    edit["headers"] = json!([{ "name": "X-Api-Key", "value": null }]);
    edit["target"] = json!("http://other.example.com/status");
    let moved = http
        .put(format!("{base}/v1/uptime-checks/{check_id}"))
        .json(&edit)
        .send()
        .await
        .unwrap();
    assert_eq!(moved.status(), StatusCode::BAD_REQUEST);

    edit["target"] = json!(format!("{site}/status"));
    edit["headers"] = json!([{ "name": "Authorization", "value": "Basic eA==" }]);
    let twice = http
        .put(format!("{base}/v1/uptime-checks/{check_id}"))
        .json(&edit)
        .send()
        .await
        .unwrap();
    assert_eq!(twice.status(), StatusCode::BAD_REQUEST);

    let redirect = save(
        &http,
        &base,
        None,
        json!({
            "name": "Moved",
            "kind": "http",
            "target": format!("{site}/moved"),
            "expected_status": 302,
            "follow_redirects": false,
            "timeout_secs": 5,
            "interval_secs": 30
        }),
    )
    .await;
    let redirect_id = redirect["id"].as_str().unwrap();
    assert_eq!(run(&http, &base, redirect_id).await["code"], 302);

    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let echo_address = echo.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buffer = [0; 512];
        while let Ok((size, from)) = echo.recv_from(&mut buffer).await {
            let reply = format!("pong {}", String::from_utf8_lossy(&buffer[..size]));
            echo.send_to(reply.as_bytes(), from).await.ok();
        }
    });
    let udp = save(
        &http,
        &base,
        None,
        json!({
            "name": "Game server",
            "kind": "udp",
            "target": echo_address.to_string(),
            "request_body": "hello",
            "body_contains": "pong hello",
            "headers": [{ "name": "X-Ignored", "value": "dropped" }],
            "timeout_secs": 2,
            "interval_secs": 30
        }),
    )
    .await;
    assert_eq!(udp["headers"], json!([]));
    assert_eq!(run(&http, &base, udp["id"].as_str().unwrap()).await["status"], "up");

    let bad_dns = http
        .post(format!("{base}/v1/uptime-checks"))
        .json(&json!({ "name": "DNS", "kind": "dns", "target": "1.1.1.1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_dns.status(), StatusCode::BAD_REQUEST);

    http.post(format!("{base}/v1/integrations"))
        .json(&json!({
            "name": "Ops hook",
            "config": { "kind": "webhook", "url": "https://hooks.example.com/secret-path" }
        }))
        .send()
        .await
        .unwrap();
    let stored = integrations::Entity::find().all(&database.conn).await.unwrap();
    assert!(stored[0].config["sealed"].as_str().unwrap().starts_with("v1:"));
    let listed: Value = http
        .get(format!("{base}/v1/integrations"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed[0]["name"], "Ops hook");
    assert_eq!(listed[0]["target"], "hooks.example.com/…path");

    std::fs::remove_dir_all(dir).ok();
}
