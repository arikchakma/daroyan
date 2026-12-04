use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, NaiveDateTime, Utc};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{
    AUTHORIZATION, CONTENT_TYPE, HOST, HeaderName, HeaderValue, LOCATION, USER_AGENT,
};
use hyper_util::rt::TokioIo;
use reqwest::Url;
use rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::uptime::options::{CheckSecrets, JsonOp, check_json};
use crate::uptime::probe::{
    Failure, Passed, Timings, TlsConfigs, add, connect, to_ms, trim_brackets,
};

const MAX_REDIRECTS: usize = 5;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const USER_AGENT_VALUE: &str = concat!("Daroyan-Uptime/", env!("CARGO_PKG_VERSION"));

fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn build_tls_config() -> Arc<ClientConfig> {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let mut config = ClientConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub fn build_insecure_tls_config() -> Arc<ClientConfig> {
    let provider = ring_provider();
    let mut config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

struct Reply {
    code: u16,
    reason: String,
    location: Option<String>,
    body: Option<String>,
}

struct Request<'a> {
    method: &'a hyper::Method,
    url: &'a Url,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Option<&'a str>,
    read_body: bool,
}

fn to_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), Failure> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| Failure::new(format!("{name} is not a valid header name")))?;
    let value = HeaderValue::from_str(value)
        .map_err(|_| Failure::new(format!("The {name} header value is not valid")))?;
    Ok((name, value))
}

fn list_headers(
    secrets: &CheckSecrets,
    body: Option<&str>,
) -> Result<Vec<(HeaderName, HeaderValue)>, Failure> {
    let mut headers = Vec::new();
    if let Some(auth) = &secrets.auth {
        headers.push(to_header(AUTHORIZATION.as_str(), &auth.to_header_value())?);
    }
    for header in &secrets.headers {
        headers.push(to_header(&header.name, &header.value)?);
    }

    let has_type = headers.iter().any(|(name, _)| name == CONTENT_TYPE);
    if let Some(body) = body.filter(|_| !has_type) {
        let kind = match serde_json::from_str::<serde_json::Value>(body) {
            Ok(_) => "application/json",
            Err(_) => "text/plain; charset=utf-8",
        };
        headers.push((CONTENT_TYPE, HeaderValue::from_static(kind)));
    }

    Ok(headers)
}

async fn send<S>(
    stream: S,
    request: &Request<'_>,
    timings: &mut Timings,
) -> Result<Reply, Failure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| Failure::new(format!("HTTP handshake failed: {error}")))?;
    tokio::spawn(connection);

    let url = request.url;
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_string(),
    };
    let path = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };

    let mut builder = hyper::Request::builder()
        .method(request.method)
        .uri(path)
        .header(HOST, host);
    if !request.headers.iter().any(|(name, _)| name == USER_AGENT) {
        builder = builder.header(USER_AGENT, USER_AGENT_VALUE);
    }
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let body =
        Full::new(Bytes::copy_from_slice(request.body.unwrap_or_default().as_bytes()));
    let hyper_request =
        builder.body(body).map_err(|error| Failure::new(error.to_string()))?;

    let started = Instant::now();
    let response = sender
        .send_request(hyper_request)
        .await
        .map_err(|error| Failure::new(format!("The request failed: {error}")))?;
    timings.ttfb_ms = add(timings.ttfb_ms, to_ms(started));

    let code = response.status().as_u16();
    let reason = response.status().canonical_reason().unwrap_or_default().to_string();
    let location = response
        .headers()
        .get(LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body = if request.read_body {
        let bytes = Limited::new(response.into_body(), MAX_BODY_BYTES)
            .collect()
            .await
            .map_err(|error| Failure::new(format!("Could not read the body: {error}")))?
            .to_bytes();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    };

    Ok(Reply { code, reason, location, body })
}

fn check_body(check: &UptimeCheck, body: &str) -> Result<(), String> {
    if let Some(text) = &check.body_contains
        && !body.contains(text.as_str())
    {
        return Err(format!("The body does not contain \"{text}\""));
    }
    if let Some(text) = &check.body_excludes
        && body.contains(text.as_str())
    {
        return Err(format!("The body contains \"{text}\""));
    }
    if let (Some(path), Some(op), Some(expected)) =
        (&check.json_path, &check.json_op, &check.json_value)
    {
        let op = op.parse().unwrap_or(JsonOp::Equals);
        check_json(body, path, op, expected)?;
    }
    Ok(())
}

fn is_get_redirect(code: u16, method: &hyper::Method) -> bool {
    match code {
        303 => *method != hyper::Method::HEAD,
        301 | 302 => *method == hyper::Method::POST,
        _ => false,
    }
}

pub async fn probe(
    tls: &TlsConfigs,
    check: &UptimeCheck,
    timings: &mut Timings,
) -> Result<Passed, Failure> {
    let secrets =
        CheckSecrets::read(check).map_err(|error| Failure::new(error.to_string()))?;
    let mut method =
        hyper::Method::from_bytes(check.method.as_bytes()).unwrap_or(hyper::Method::GET);
    let mut body = check.request_body.as_deref();
    let first_url =
        Url::parse(&check.target).map_err(|_| Failure::new("The URL is not valid"))?;
    let tls_config =
        if check.accept_invalid_certs { &tls.insecure } else { &tls.verified };
    let read_body = check.body_contains.is_some()
        || check.body_excludes.is_some()
        || check.json_path.is_some();

    let mut url = first_url.clone();
    let mut cert_expires_at = None;
    for _ in 0..=MAX_REDIRECTS {
        let host = url
            .host_str()
            .ok_or_else(|| Failure::new("The URL has no host"))?
            .to_string();
        let port = url.port_or_known_default().unwrap_or(80);
        let stream = connect(trim_brackets(&host), port, timings).await?;

        let is_same_origin = url.origin() == first_url.origin();
        let empty = CheckSecrets::default();
        let sent_body = body.filter(|_| is_same_origin);
        let request = Request {
            method: &method,
            url: &url,
            headers: list_headers(
                if is_same_origin { &secrets } else { &empty },
                sent_body,
            )?,
            body: sent_body,
            read_body,
        };

        let reply = if url.scheme() == "https" {
            let name = ServerName::try_from(trim_brackets(&host).to_string())
                .map_err(|_| Failure::new("The host name is not valid"))?;
            let started = Instant::now();
            let stream = TlsConnector::from(Arc::clone(tls_config))
                .connect(name, stream)
                .await
                .map_err(|error| Failure::new(format!("TLS failed: {error}")))?;
            timings.tls_ms = add(timings.tls_ms, to_ms(started));
            if cert_expires_at.is_none() {
                cert_expires_at = stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .and_then(|cert| read_cert_expiry(cert));
            }
            send(stream, &request, timings).await
        } else {
            send(stream, &request, timings).await
        }
        .map_err(|failure| Failure { cert_expires_at, ..failure })?;

        if check.follow_redirects
            && (300..400).contains(&reply.code)
            && let Some(next) =
                reply.location.as_deref().and_then(|location| url.join(location).ok())
        {
            if is_get_redirect(reply.code, &method) {
                method = hyper::Method::GET;
                body = None;
            }
            url = next;
            continue;
        }

        let fail = |error: String| Failure {
            error,
            code: Some(reply.code),
            cert_expires_at,
            packet_loss: None,
        };
        let is_expected = match check.expected_status {
            Some(expected) => i32::from(reply.code) == expected,
            None => (200..400).contains(&reply.code),
        };
        if !is_expected {
            return Err(fail(
                format!("{} {}", reply.code, reply.reason).trim().to_string(),
            ));
        }
        if let Some(body) = &reply.body {
            check_body(check, body).map_err(fail)?;
        }
        return Ok(Passed {
            code: Some(reply.code),
            cert_expires_at,
            ..Passed::default()
        });
    }

    Err(Failure::new(format!("More than {MAX_REDIRECTS} redirects")))
}

fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let len = rest[..count]
            .iter()
            .fold(0, |len, &byte| (len << 8) | usize::from(byte));
        (len, &rest[count..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

pub fn read_cert_expiry(der: &[u8]) -> Option<DateTime<Utc>> {
    let (_, cert, _) = read_tlv(der)?;
    let (_, mut tbs, _) = read_tlv(cert)?;
    if tbs.first() == Some(&0xa0) {
        tbs = read_tlv(tbs)?.2;
    }
    for _ in 0..3 {
        tbs = read_tlv(tbs)?.2;
    }
    let (_, validity, _) = read_tlv(tbs)?;
    let (_, _, rest) = read_tlv(validity)?;
    let (tag, time, _) = read_tlv(rest)?;
    let text = std::str::from_utf8(time).ok()?;
    let format = if tag == 0x17 { "%y%m%d%H%M%SZ" } else { "%Y%m%d%H%M%SZ" };
    NaiveDateTime::parse_from_str(text, format)
        .ok()
        .map(|time| time.and_utc())
}

#[cfg(test)]
mod tests {
    use super::read_cert_expiry;

    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 0x80 {
            out.push(u8::try_from(content.len()).unwrap());
        } else {
            out.push(0x82);
            out.extend(u16::try_from(content.len()).unwrap().to_be_bytes());
        }
        out.extend(content);
        out
    }

    #[test]
    fn reads_the_certificate_expiry() {
        let validity =
            [tlv(0x17, b"260101000000Z"), tlv(0x18, b"20261216120000Z")].concat();
        let tbs = [
            tlv(0xa0, &tlv(0x02, &[2])),
            tlv(0x02, &[1, 2, 3]),
            tlv(0x30, &[0; 10]),
            tlv(0x30, &[0; 200]),
            tlv(0x30, &validity),
            tlv(0x30, &[0; 5]),
        ]
        .concat();
        let cert = tlv(0x30, &[tlv(0x30, &tbs), tlv(0x30, &[0; 3])].concat());
        assert_eq!(
            read_cert_expiry(&cert).unwrap().to_rfc3339(),
            "2026-12-16T12:00:00+00:00"
        );
        assert!(read_cert_expiry(&cert[..20]).is_none());
    }
}
