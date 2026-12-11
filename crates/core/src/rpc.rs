//! JSON-RPC 2.0 envelope used by Samsung IP Control.

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

pub const PAIR_METHOD: &str = "createAccessToken";

/// Builds a request. The token goes inside `params`; `createAccessToken` has no `params` at all.
/// Always produces a JSON object (a JSON array once crashed the service on an M7).
pub fn build_request(method: &str, token: Option<&str>, params: &Map<String, Value>) -> Vec<u8> {
    let mut req = Map::new();
    req.insert("jsonrpc".into(), json!("2.0"));
    req.insert("id".into(), json!(1));
    req.insert("method".into(), json!(method));
    if method != PAIR_METHOD {
        let mut p = Map::new();
        if let Some(t) = token {
            p.insert("AccessToken".into(), json!(t));
        }
        for (k, v) in params {
            if k != "AccessToken" {
                p.insert(k.clone(), v.clone());
            }
        }
        req.insert("params".into(), Value::Object(p));
    }
    serde_json::to_vec(&Value::Object(req)).expect("serialising a JSON object cannot fail")
}

/// Extracts `result` or maps the error.
///
/// Errors arrive either enveloped (`{"jsonrpc":..,"error":{code,message}}`) or, on 2024
/// firmware for a bad or missing token, as a bare `{"code":-32700,"message":"Parse error"}`.
pub fn parse_response(method: &str, body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).map_err(|e| {
        Error::Protocol(format!("{e}: {}", String::from_utf8_lossy(body).chars().take(200).collect::<String>()))
    })?;
    let obj = v.as_object().ok_or_else(|| Error::Protocol("response is not an object".into()))?;

    if let Some(result) = obj.get("result") {
        return Ok(result.clone());
    }
    let (err, flat) = match obj.get("error") {
        Some(e) => (e, false),
        None if obj.contains_key("code") => (&v, true),
        None => return Err(Error::Protocol("response has neither result nor error".into())),
    };
    let code = err.get("code").and_then(as_i64).unwrap_or(0);
    let message = err.get("message").and_then(Value::as_str).unwrap_or("").to_string();
    Err(map_error(method, code, message, flat))
}

fn map_error(method: &str, code: i64, message: String, flat: bool) -> Error {
    let method = method.to_string();
    match code {
        -32010 => Error::Unauthorized,
        -32700 if flat => Error::Unauthorized,
        -32601 | -32001 => Error::NotSupported { method, code },
        -32602 => Error::InvalidParams { method },
        -32002 | -32003 => {
            let hint = refusal_hint(&method);
            Error::Refused { method, code, message, hint }
        }
        _ => Error::Rpc { code, message },
    }
}

fn refusal_hint(method: &str) -> &'static str {
    match method {
        "backlightControl" => {
            " - value out of range, or Energy Saving Solution / HDR / the picture mode is locking brightness"
        }
        "contrastControl" | "sharpnessControl" | "colorControl" | "tintControl" | "brightnessControl" => {
            " - value out of range, or the current picture mode locks this setting"
        }
        "pictureModeControl" => " - this mode is not offered on the current input (or HDR is active)",
        "powerControl" => " - the monitor cannot do that in its current state",
        _ => " - value out of range or not allowed in the current mode",
    }
}

/// Values sometimes come back as numeric strings (`{"backlight":"50"}`).
pub fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn envelope_with_token() {
        let body = build_request("backlightControl", Some("T"), &params(&[("backlight", json!(30))]));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            v,
            json!({"jsonrpc":"2.0","id":1,"method":"backlightControl","params":{"AccessToken":"T","backlight":30}})
        );
    }

    #[test]
    fn getter_has_only_token() {
        let body = build_request("backlightControl", Some("T"), &Map::new());
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["params"], json!({"AccessToken":"T"}));
    }

    #[test]
    fn pairing_has_no_params() {
        let body = build_request(PAIR_METHOD, Some("ignored"), &params(&[("x", json!(1))]));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, json!({"jsonrpc":"2.0","id":1,"method":"createAccessToken"}));
    }

    #[test]
    fn caller_cannot_override_token() {
        let body = build_request("m", Some("real"), &params(&[("AccessToken", json!("fake"))]));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["params"]["AccessToken"], "real");
    }

    #[test]
    fn result_extracted() {
        let r = parse_response("backlightControl", br#"{"jsonrpc":"2.0","id":"1","result":{"backlight":50}}"#).unwrap();
        assert_eq!(r, json!({"backlight":50}));
    }

    #[test]
    fn flat_parse_error_means_bad_token() {
        let e = parse_response("backlightControl", br#"{"code": -32700, "message": "Parse error"}"#).unwrap_err();
        assert!(matches!(e, Error::Unauthorized));
    }

    #[test]
    fn enveloped_parse_error_is_not_auth() {
        let e =
            parse_response("m", br#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"Parse error"}}"#).unwrap_err();
        assert!(matches!(e, Error::Rpc { code: -32700, .. }));
    }

    #[test]
    fn refused_and_unsupported() {
        let e = parse_response(
            "backlightControl",
            br#"{"jsonrpc":"2.0","id":"1","error":{"code":-32002,"message":"Server error","data":"Failed"}}"#,
        )
        .unwrap_err();
        assert!(matches!(e, Error::Refused { code: -32002, .. }));
        let e = parse_response("x", br#"{"jsonrpc":"2.0","error":{"code":-32601,"message":"Method not found"}}"#)
            .unwrap_err();
        assert!(matches!(e, Error::NotSupported { .. }));
        let e = parse_response("x", br#"{"jsonrpc":"2.0","error":{"code":-32010,"message":"Unauthorized access"}}"#)
            .unwrap_err();
        assert!(matches!(e, Error::Unauthorized));
    }

    #[test]
    fn garbage_is_protocol_error() {
        assert!(matches!(parse_response("m", b"not json"), Err(Error::Protocol(_))));
        assert!(matches!(parse_response("m", b"[1,2]"), Err(Error::Protocol(_))));
    }

    #[test]
    fn numbers_as_strings() {
        assert_eq!(as_i64(&json!("50")), Some(50));
        assert_eq!(as_i64(&json!(" -5 ")), Some(-5));
        assert_eq!(as_i64(&json!(12)), Some(12));
        assert_eq!(as_i64(&json!("abc")), None);
    }
}
