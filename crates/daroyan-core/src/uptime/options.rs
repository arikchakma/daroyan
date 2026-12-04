use std::fmt;
use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json_path::JsonPath;

use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::error::{Error, ErrorName, Result};
use crate::secrets::{open, seal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    Http,
    Tcp,
    Ping,
    Dns,
    Udp,
}

impl CheckKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tcp => "tcp",
            Self::Ping => "ping",
            Self::Dns => "dns",
            Self::Udp => "udp",
        }
    }
}

impl FromStr for CheckKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "http" => Ok(Self::Http),
            "tcp" => Ok(Self::Tcp),
            "ping" => Ok(Self::Ping),
            "dns" => Ok(Self::Dns),
            "udp" => Ok(Self::Udp),
            _ => Err("The kind must be http, tcp, ping, dns or udp".to_string()),
        }
    }
}

impl fmt::Display for CheckKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Auth {
    Basic { username: String, password: String },
    Bearer { token: String },
}

impl Auth {
    pub fn to_header_value(&self) -> String {
        match self {
            Self::Basic { username, password } => {
                format!("Basic {}", STANDARD.encode(format!("{username}:{password}")))
            }
            Self::Bearer { token } => format!("Bearer {token}"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckSecrets {
    #[serde(default)]
    pub headers: Vec<Header>,
    pub auth: Option<Auth>,
}

impl CheckSecrets {
    pub fn read(check: &UptimeCheck) -> Result<Self> {
        let Some(sealed) = &check.secrets else { return Ok(Self::default()) };
        serde_json::from_str(&open(sealed)?).map_err(|_| {
            Error::new(ErrorName::ValidationError, "Could not read the stored secrets")
        })
    }

    pub fn is_empty(&self) -> bool {
        self.headers.is_empty() && self.auth.is_none()
    }

    pub fn seal(&self) -> Result<Option<String>> {
        if self.is_empty() {
            return Ok(None);
        }
        let json = serde_json::to_string(self).expect("check secrets serialize to JSON");
        seal(&json).map(Some)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonOp {
    Equals,
    Contains,
    Below,
    Above,
}

impl JsonOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equals => "equals",
            Self::Contains => "contains",
            Self::Below => "below",
            Self::Above => "above",
        }
    }
}

impl FromStr for JsonOp {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "equals" => Ok(Self::Equals),
            "contains" => Ok(Self::Contains),
            "below" => Ok(Self::Below),
            "above" => Ok(Self::Above),
            _ => {
                Err("The JSON check must be equals, contains, below or above".to_string())
            }
        }
    }
}

impl fmt::Display for JsonOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn is_json_path(path: &str) -> bool {
    JsonPath::parse(path).is_ok()
}

const MAX_SHOWN_CHARS: usize = 120;

pub fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

fn to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn check_json(
    body: &str,
    path: &str,
    op: JsonOp,
    expected: &str,
) -> Result<(), String> {
    let json: Value =
        serde_json::from_str(body).map_err(|_| "The body is not JSON".to_string())?;
    let path_query =
        JsonPath::parse(path).map_err(|_| format!("{path} is not a valid JSONPath"))?;
    let found = path_query
        .query(&json)
        .first()
        .ok_or_else(|| format!("{path} was not found in the body"))?;

    let actual = to_text(found);
    let is_match = match op {
        JsonOp::Equals => actual == expected,
        JsonOp::Contains => match found {
            Value::Array(items) => items.iter().any(|item| to_text(item) == expected),
            _ => actual.contains(expected),
        },
        JsonOp::Below | JsonOp::Above => {
            match (found.as_f64(), expected.trim().parse::<f64>()) {
                (Some(number), Ok(limit)) if op == JsonOp::Below => number < limit,
                (Some(number), Ok(limit)) => number > limit,
                _ => {
                    return Err(format!(
                        "{path} is {}, which is not a number",
                        shorten(&actual)
                    ));
                }
            }
        }
    };

    if is_match {
        return Ok(());
    }

    let found = shorten(&found.to_string());
    Err(match op {
        JsonOp::Equals => format!("{path} is {found}, expected {expected}"),
        JsonOp::Contains => {
            format!("{path} is {found}, which does not contain {expected}")
        }
        JsonOp::Below | JsonOp::Above => {
            format!("{path} is {found}, not {op} {expected}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_json_values() {
        let body =
            r#"{"status":"ok","queue":{"depth":12},"regions":["eu","us"],"live":true}"#;

        assert!(check_json(body, "$.status", JsonOp::Equals, "ok").is_ok());
        assert!(check_json(body, "$.live", JsonOp::Equals, "true").is_ok());
        assert!(check_json(body, "$.regions", JsonOp::Contains, "eu").is_ok());
        assert!(check_json(body, "$.queue.depth", JsonOp::Below, "100").is_ok());
        assert!(check_json(body, "$.queue.depth", JsonOp::Above, "5").is_ok());

        assert_eq!(
            check_json(body, "$.status", JsonOp::Equals, "down").unwrap_err(),
            r#"$.status is "ok", expected down"#
        );
        assert_eq!(
            check_json(body, "$.queue.depth", JsonOp::Below, "10").unwrap_err(),
            "$.queue.depth is 12, not below 10"
        );
        assert_eq!(
            check_json(body, "$.missing", JsonOp::Equals, "x").unwrap_err(),
            "$.missing was not found in the body"
        );
        assert_eq!(
            check_json("<html>", "$.status", JsonOp::Equals, "ok").unwrap_err(),
            "The body is not JSON"
        );
    }

    #[test]
    fn builds_auth_headers() {
        let basic = Auth::Basic {
            username: "ops".to_string(),
            password: "pa:ss".to_string(),
        };
        assert_eq!(basic.to_header_value(), "Basic b3BzOnBhOnNz");

        let bearer = Auth::Bearer { token: "abc".to_string() };
        assert_eq!(bearer.to_header_value(), "Bearer abc");
    }
}
