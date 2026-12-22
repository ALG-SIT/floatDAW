use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpErrorKind {
    RateLimit,
    Auth,
    Transient,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpError {
    pub kind: AcpErrorKind,
    pub message: String,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitState {
    pub session_id: String,
    pub reached: bool,
    pub resets_at: Option<u64>,
}

/// Safely extract a numeric reset timestamp from structured error/update payload.
/// Rejects non-numeric strings to prevent leaking tokens, file paths, or private text.
pub fn extract_numeric_reset_time(val: &Value) -> Option<u64> {
    if !val.is_object() {
        return None;
    }
    let obj = val.as_object()?;

    // Direct keys to check
    let keys = ["resets_at", "resetsAt", "reset_at", "resetAt"];

    for key in keys {
        if let Some(v) = obj.get(key) {
            if let Some(n) = v.as_u64() {
                return Some(n);
            }
            if let Some(n) = v.as_i64().filter(|&i| i >= 0) {
                return Some(n as u64);
            }
            if let Some(n) = v.as_f64().filter(|&f| f.is_finite() && f >= 0.0) {
                return Some(n as u64);
            }
            // Allow string ONLY if it strictly consists of decimal digits
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty()
                    && trimmed.chars().all(|c| c.is_ascii_digit())
                    && let Ok(parsed) = trimmed.parse::<u64>()
                {
                    return Some(parsed);
                }
            }
        }
    }

    // Check nested structured objects
    for nested_key in [
        "error",
        "rateLimit",
        "rate_limit",
        "usageLimit",
        "usage_limit",
        "data",
    ] {
        if let Some(nested) = obj.get(nested_key)
            && let Some(n) = extract_numeric_reset_time(nested)
        {
            return Some(n);
        }
    }

    // Check array if present (e.g. rateLimits: [...])
    if let Some(arr) = obj.get("rateLimits").and_then(Value::as_array) {
        for item in arr {
            if let Some(n) = extract_numeric_reset_time(item) {
                return Some(n);
            }
        }
    }

    None
}

/// Check if a string value indicates rate limiting
fn is_rate_limit_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "usage_limit_reached"
            | "rate_limit_error"
            | "rate_limit"
            | "rate_limited"
            | "over_quota"
            | "quota_exceeded"
    )
}

/// Check if a structured value represents a rate limit / 429
fn has_rate_limit_indicators(val: &Value) -> bool {
    if !val.is_object() {
        return false;
    }
    let obj = match val.as_object() {
        Some(o) => o,
        None => return false,
    };

    // Status codes
    for status_key in [
        "status",
        "statusCode",
        "status_code",
        "http_status",
        "httpStatus",
    ] {
        if let Some(code) = obj.get(status_key).and_then(Value::as_i64)
            && code == 429
        {
            return true;
        }
    }

    // String tokens
    for token_key in ["type", "code", "status", "reason", "error_code"] {
        if let Some(s) = obj.get(token_key).and_then(Value::as_str)
            && is_rate_limit_token(s)
        {
            return true;
        }
    }

    // Nested objects
    for nested_key in [
        "error",
        "rateLimit",
        "rate_limit",
        "usageLimit",
        "usage_limit",
    ] {
        if let Some(nested) = obj.get(nested_key)
            && has_rate_limit_indicators(nested)
        {
            return true;
        }
    }

    // Array of rate limits
    if let Some(arr) = obj.get("rateLimits").and_then(Value::as_array) {
        for item in arr {
            if has_rate_limit_indicators(item) {
                return true;
            }
        }
    }

    false
}

/// Check if a structured value represents an auth failure (401 / 403 / auth)
fn has_auth_indicators(val: &Value) -> bool {
    if !val.is_object() {
        return false;
    }
    let obj = match val.as_object() {
        Some(o) => o,
        None => return false,
    };

    for status_key in [
        "status",
        "statusCode",
        "status_code",
        "http_status",
        "httpStatus",
        "code",
    ] {
        if let Some(code) = obj.get(status_key).and_then(Value::as_i64)
            && (code == 401 || code == 403)
        {
            return true;
        }
    }

    for token_key in ["type", "code", "reason"] {
        if let Some(s) = obj.get(token_key).and_then(Value::as_str) {
            let lower = s.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "authentication_error" | "unauthorized" | "forbidden" | "auth_failed"
            ) {
                return true;
            }
        }
    }

    for nested_key in ["error", "data"] {
        if let Some(nested) = obj.get(nested_key)
            && has_auth_indicators(nested)
        {
            return true;
        }
    }

    false
}

/// Check if a structured value represents a transient network/timeout failure
fn has_transient_indicators(val: &Value) -> bool {
    if !val.is_object() {
        return false;
    }
    let obj = match val.as_object() {
        Some(o) => o,
        None => return false,
    };

    for status_key in [
        "status",
        "statusCode",
        "status_code",
        "http_status",
        "httpStatus",
        "code",
    ] {
        if let Some(code) = obj.get(status_key).and_then(Value::as_i64)
            && matches!(code, 408 | 502 | 503 | 504)
        {
            return true;
        }
    }

    for token_key in ["type", "code", "reason"] {
        if let Some(s) = obj.get(token_key).and_then(Value::as_str) {
            let lower = s.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "timeout" | "network_error" | "connection_error" | "service_unavailable"
            ) {
                return true;
            }
        }
    }

    for nested_key in ["error", "data"] {
        if let Some(nested) = obj.get(nested_key)
            && has_transient_indicators(nested)
        {
            return true;
        }
    }

    false
}

/// Classify an ACP JSON-RPC error safely without disclosing arbitrary error strings,
/// paths, tokens, or credentials. Rate limit (429) takes precedence over all other codes.
pub fn classify_error(error: &Value, rate_limit_state: Option<&RateLimitState>) -> AcpError {
    // 1. Rate Limit Check (Precedence: 429 / Rate Limit > Auth > Transient > Other)
    let is_code_429 = error
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|c| c == 429 || c == -32029);
    let data_rate_limited = error.get("data").is_some_and(has_rate_limit_indicators);
    let top_level_rate_limited = has_rate_limit_indicators(error);
    let code = error.get("code").and_then(Value::as_i64);
    let explicit_auth = code == Some(-32000) || has_auth_indicators(error);
    let explicit_transient = code == Some(-32001) || has_transient_indicators(error);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs());
    // Session updates are fallback evidence, never stronger than this request's
    // explicit error, and an expired reset must not poison the whole session.
    let active_state = rate_limit_state.filter(|state| {
        state.reached
            && state
                .resets_at
                .is_none_or(|reset| now.is_some_and(|now| reset > now))
    });
    let session_rate_limited = active_state.is_some() && !explicit_auth && !explicit_transient;

    if is_code_429 || data_rate_limited || top_level_rate_limited || session_rate_limited {
        let resets_at =
            extract_numeric_reset_time(error).or_else(|| active_state.and_then(|s| s.resets_at));
        let message = match resets_at {
            Some(ts) => format!(
                "Agent usage limit reached (resets at {}). Please try again later.",
                ts
            ),
            None => "Agent usage limit reached. Please try again later.".into(),
        };
        return AcpError {
            kind: AcpErrorKind::RateLimit,
            message,
            resets_at,
        };
    }

    // 2. Auth Check (-32000 or HTTP 401/403/unauthorized)
    let is_code_32000 = error
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|c| c == -32000);
    let data_auth = has_auth_indicators(error);

    if is_code_32000 || data_auth {
        return AcpError {
            kind: AcpErrorKind::Auth,
            message: "Authentication required. Choose an agent login method.".into(),
            resets_at: None,
        };
    }

    // 3. Transient Check (-32001 or HTTP 502/503/504/408/timeout)
    let is_code_timeout = error
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|c| c == -32001);
    let data_transient = has_transient_indicators(error);

    if is_code_timeout || data_transient {
        return AcpError {
            kind: AcpErrorKind::Transient,
            message: "Connection to agent timed out or was interrupted. Please try again.".into(),
            resets_at: None,
        };
    }

    // 4. Other / Unknown Error
    // Do NOT assert this is an authentication issue. Return a neutral, non-disclosing error.
    AcpError {
        kind: AcpErrorKind::Other,
        message: "Agent request failed. An unexpected error occurred.".into(),
        resets_at: None,
    }
}

/// Format the user-facing RPC error message safely.
pub fn format_rpc_error(error: &Value, rate_limit: Option<&RateLimitState>) -> String {
    classify_error(error, rate_limit).message
}

/// Extract rate limit state from an incoming session update event.
pub fn extract_rate_limit_from_update(session_id: &str, update: &Value) -> Option<RateLimitState> {
    if !update.is_object() {
        return None;
    }
    let update_type = update.get("sessionUpdate").and_then(Value::as_str);

    let is_usage_update = update_type == Some("usage_limit");
    let has_limit = has_rate_limit_indicators(update);

    if is_usage_update || has_limit {
        let resets_at = extract_numeric_reset_time(update);
        Some(RateLimitState {
            session_id: session_id.to_string(),
            reached: true,
            resets_at,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expired_or_contradicted_session_limits_cannot_hide_the_actual_error() {
        let expired = RateLimitState {
            session_id: "s".into(),
            reached: true,
            resets_at: Some(1),
        };
        assert_eq!(
            classify_error(&json!({"code":-32603}), Some(&expired)).kind,
            AcpErrorKind::Other
        );
        let active = RateLimitState {
            session_id: "s".into(),
            reached: true,
            resets_at: None,
        };
        assert_eq!(
            classify_error(&json!({"code":401}), Some(&active)).kind,
            AcpErrorKind::Auth
        );
        assert_eq!(
            classify_error(&json!({"code":503}), Some(&active)).kind,
            AcpErrorKind::Transient
        );
    }

    #[test]
    fn top_level_http_statuses_classify_auth_and_transient_errors() {
        for status in [401, 403] {
            assert_eq!(
                classify_error(&json!({"status":status}), None).kind,
                AcpErrorKind::Auth
            );
            assert_eq!(
                classify_error(&json!({"code":status}), None).kind,
                AcpErrorKind::Auth
            );
        }
        for status in [408, 502, 503, 504] {
            assert_eq!(
                classify_error(&json!({"httpStatus":status}), None).kind,
                AcpErrorKind::Transient
            );
            assert_eq!(
                classify_error(&json!({"code":status}), None).kind,
                AcpErrorKind::Transient
            );
        }
    }

    #[test]
    fn relative_retry_delay_is_not_presented_as_an_epoch_reset_time() {
        let error = json!({"code":429,"data":{"retry_after":60,"retryAfter":60}});
        let result = classify_error(&error, None);
        assert_eq!(result.kind, AcpErrorKind::RateLimit);
        assert_eq!(result.resets_at, None);
        assert!(!result.message.contains("resets at 60"));
    }

    #[test]
    fn ordinary_usage_and_window_labels_do_not_mean_limit_reached() {
        assert!(
            extract_rate_limit_from_update(
                "s",
                &json!({"sessionUpdate":"usage_update","used":100,"size":100000})
            )
            .is_none()
        );
        assert!(extract_rate_limit_from_update("s", &json!({"sessionUpdate":"usage_update","rateLimits":[{"type":"five_hour","status":"available"}]})).is_none());
    }

    #[test]
    fn claude_429_usage_limit_is_classified_as_rate_limit_and_never_suggests_login() {
        // Claude agent usage limit reached HTTP 429 five_hour
        let err = json!({
            "code": -32603,
            "message": "Internal error: Request failed with status 429: secret /home/user/.token",
            "data": {
                "status": 429,
                "error": {
                    "type": "usage_limit_reached",
                    "message": "five_hour limit reached",
                    "resets_at": 1729684800
                }
            }
        });
        let classified = classify_error(&err, None);
        assert_eq!(classified.kind, AcpErrorKind::RateLimit);
        assert_eq!(classified.resets_at, Some(1729684800));
        assert!(!classified.message.to_lowercase().contains("login"));
        assert!(!classified.message.to_lowercase().contains("auth"));
        assert!(!classified.message.contains("secret"));
        assert!(!classified.message.contains("/home/user"));
    }

    #[test]
    fn numeric_reset_time_is_safely_extracted_and_non_numeric_is_rejected() {
        // Numeric resets_at
        let err_num = json!({
            "data": {
                "type": "usage_limit_reached",
                "resets_at": 1729684800
            }
        });
        let res_num = classify_error(&err_num, None);
        assert_eq!(res_num.kind, AcpErrorKind::RateLimit);
        assert_eq!(res_num.resets_at, Some(1729684800));
        assert!(res_num.message.contains("1729684800"));

        // Free-form string should be rejected to avoid leaking sensitive data
        let err_str = json!({
            "data": {
                "type": "usage_limit_reached",
                "resets_at": "invalid_or_secret_token_123"
            }
        });
        let res_str = classify_error(&err_str, None);
        assert_eq!(res_str.kind, AcpErrorKind::RateLimit);
        assert_eq!(res_str.resets_at, None);
        assert!(!res_str.message.contains("secret"));
    }

    #[test]
    fn rate_limit_takes_priority_over_auth_code_32000() {
        // Even if code is -32000, 429 / usage_limit_reached structured info takes priority
        let err = json!({
            "code": -32000,
            "data": {
                "status": 429,
                "type": "usage_limit_reached"
            }
        });
        let res = classify_error(&err, None);
        assert_eq!(res.kind, AcpErrorKind::RateLimit);
        assert!(!res.message.to_lowercase().contains("login"));
    }

    #[test]
    fn unknown_error_is_classified_as_other_without_asserting_auth() {
        let err = json!({
            "code": -32603,
            "message": "some internal runtime error"
        });
        let res = classify_error(&err, None);
        assert_eq!(res.kind, AcpErrorKind::Other);
        assert!(!res.message.to_lowercase().contains("login"));
        assert!(!res.message.to_lowercase().contains("auth"));
    }

    #[test]
    fn transient_connection_errors_are_classified_as_transient() {
        let err = json!({
            "data": {
                "status": 503,
                "type": "service_unavailable"
            }
        });
        let res = classify_error(&err, None);
        assert_eq!(res.kind, AcpErrorKind::Transient);
        assert!(!res.message.to_lowercase().contains("login"));
    }

    #[test]
    fn robust_against_malformed_inputs_without_leaking_secrets() {
        let inputs = vec![
            Value::Null,
            Value::String("unexpected raw string with secret token".into()),
            Value::Array(vec![json!(1), json!(2)]),
            json!({}),
            json!({"code": "not_a_number", "data": "unexpected string with /etc/passwd"}),
        ];
        for input in inputs {
            let res = classify_error(&input, None);
            assert_eq!(res.kind, AcpErrorKind::Other);
            assert!(!res.message.contains("secret"));
            assert!(!res.message.contains("/etc/passwd"));
        }
    }

    #[test]
    fn stale_rate_limit_from_previous_session_is_not_applied() {
        let prev_session_rate_limit = RateLimitState {
            session_id: "session-1".into(),
            reached: true,
            resets_at: Some(4000000000),
        };

        let err = json!({
            "code": -32603,
            "message": "generic failure"
        });

        // Current session is "session-2"
        let current_session_id = "session-2";
        let active_state = if prev_session_rate_limit.session_id == current_session_id {
            Some(&prev_session_rate_limit)
        } else {
            None
        };

        let res = classify_error(&err, active_state);
        assert_eq!(res.kind, AcpErrorKind::Other);
        assert_eq!(res.resets_at, None);

        // Matching session gets RateLimit
        let matching_session_id = "session-1";
        let matching_state = if prev_session_rate_limit.session_id == matching_session_id {
            Some(&prev_session_rate_limit)
        } else {
            None
        };
        let res_matching = classify_error(&err, matching_state);
        assert_eq!(res_matching.kind, AcpErrorKind::RateLimit);
        assert_eq!(res_matching.resets_at, Some(4000000000));
    }

    #[test]
    fn extract_rate_limit_from_usage_update_event() {
        let update = json!({
            "sessionUpdate": "usage_update",
            "rateLimits": [
                {
                    "type": "five_hour",
                    "status": "usage_limit_reached",
                    "resetsAt": 1729684800
                }
            ]
        });
        let state = extract_rate_limit_from_update("s1", &update);
        assert!(state.is_some());
        let s = state.unwrap();
        assert_eq!(s.session_id, "s1");
        assert!(s.reached);
        assert_eq!(s.resets_at, Some(1729684800));
    }
}
