//! Read-only observations from the currently connected ACP process.
use super::{Agent, Connection};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

#[derive(Clone, Default)]
pub(super) struct Usage {
    context: Option<(String, Context)>,
    meters: Vec<Meter>,
    revision: u64,
}

#[derive(Clone, Serialize)]
struct Context {
    used: u64,
    size: u64,
}

#[derive(Clone, Serialize)]
struct Meter {
    pool: String,
    label: String,
    used_percent: Option<f64>,
    resets_at: Option<String>,
    resets_at_unix_seconds: Option<u64>,
}

pub(super) fn supports_quota(connection: &Connection) -> bool {
    connection
        .initialize
        .lock()
        .ok()
        .is_some_and(|init| init["agentCapabilities"]["quota"].is_object())
}

pub(super) fn update_context(usage: &mut Usage, session: &str, update: &Value) {
    if update["sessionUpdate"] != "usage_update" {
        return;
    }
    if let (Some(used), Some(size)) = (update["used"].as_u64(), update["size"].as_u64())
        && size > 0
        && used < (1u64 << 53)
        && size < (1u64 << 53)
    {
        usage.context = Some((session.to_owned(), Context { used, size }));
    }
}

// Do not send arbitrary metadata, account identities, credit balances or error bodies to settings.
fn label(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    (!text.is_empty()
        && text.len() <= 80
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }))
    .then(|| text.to_owned())
}

fn reset(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    let b = s.as_bytes();
    (s.len() >= 20
        && s.len() <= 35
        && b[10] == b'T'
        && b.iter()
            .all(|byte| byte.is_ascii_digit() || b"-+T:.Z".contains(byte)))
    .then(|| s.to_owned())
}

impl Usage {
    pub(super) fn observe_quota(&mut self, snapshot: &Value) {
        let Some(pools) = snapshot["pools"].as_array() else {
            return;
        };
        self.revision = self.revision.wrapping_add(1);
        self.meters = pools
            .iter()
            .take(16)
            .flat_map(|pool| {
                let pool_label = label(&pool["label"]).or_else(|| label(&pool["poolId"]));
                pool["meters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(8)
                    .filter_map(move |m| {
                        let used_percent = m["usedPercent"]
                            .as_f64()
                            .filter(|n| (0.0..=10_000.0).contains(n));
                        let resets_at = reset(&m["resetsAt"]);
                        if used_percent.is_none() && resets_at.is_none() {
                            return None;
                        }
                        Some(Meter {
                            pool: pool_label.clone()?,
                            label: label(&m["label"])
                                .or_else(|| label(&m["window"]))
                                .or_else(|| label(&m["meterId"]))?,
                            used_percent,
                            resets_at,
                            resets_at_unix_seconds: None,
                        })
                    })
            })
            .take(24)
            .collect();
    }

    /// Claude 0.93 only pushes the current SDK window as vendor metadata, not a
    /// complete snapshot. Never infer 0%/100% from the status or query the SDK itself.
    pub(super) fn observe_legacy_claude(&mut self, update: &Value) {
        if update["sessionUpdate"] != "usage_update" {
            return;
        }
        let raw = &update["_meta"]["_claude/rateLimit"];
        let name = match raw["rateLimitType"].as_str() {
            Some("five_hour") => "PT5H",
            Some("seven_day") => "P7D",
            _ => return,
        };
        let used_percent = raw["utilization"]
            .as_f64()
            .filter(|n| (0.0..=1.0).contains(n))
            .map(|n| n * 100.0);
        let resets_at_unix_seconds = raw["resetsAt"]
            .as_u64()
            .filter(|n| (1_000_000_000..=9_999_999_999).contains(n));
        if used_percent.is_none() && resets_at_unix_seconds.is_none() {
            return;
        }
        self.meters.retain(|m| m.label != name);
        self.meters.push(Meter {
            pool: "Claude".into(),
            label: name.into(),
            used_percent,
            resets_at: None,
            resets_at_unix_seconds,
        });
    }

    pub(super) fn clear_for_auth(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.meters.clear();
        self.clear_context();
    }

    pub(super) fn clear_context(&mut self) {
        self.context = None;
    }
}

pub(super) fn eligible(connection: &Connection, agent: Agent) -> bool {
    connection.agent == agent
        && !connection.stop.is_cancelled()
        && !connection.auth_missing.load(Ordering::Acquire)
        && connection
            .session
            .lock()
            .ok()
            .is_some_and(|session| session.is_some())
}

pub(super) async fn report(
    connection: Option<Arc<Connection>>,
    agent: Agent,
    refresh: bool,
) -> Result<Value, String> {
    let Some(connection) = connection.filter(|c| eligible(c, agent)) else {
        return Ok(Value::Null);
    };
    let quota_supported = supports_quota(&connection);
    // A quota read is optional, does not open a new process/session, and does not run during a turn.
    // A separate guard deduplicates multiple Settings pages without marking the conversation busy.
    if refresh
        && quota_supported
        && let Ok(_read) = connection.quota_read.try_lock()
        && !connection.busy.load(Ordering::Acquire)
        && eligible(&connection, agent)
    {
        let revision = connection
            .usage
            .lock()
            .map_err(|_| "ACP usage unavailable")?
            .revision;
        if let Ok(snapshot) = connection.rpc("quota/status", json!({})).await
            && let Ok(mut usage) = connection.usage.lock()
            && usage.revision == revision
        {
            usage.observe_quota(&snapshot);
        }
    }
    if !eligible(&connection, agent) {
        return Ok(Value::Null);
    }
    let session = connection
        .session
        .lock()
        .map_err(|_| "ACP session state unavailable")?;
    let usage = connection
        .usage
        .lock()
        .map_err(|_| "ACP usage unavailable")?;
    let context = usage
        .context
        .as_ref()
        .filter(|(id, _)| Some(id) == session.as_ref())
        .map(|(_, context)| context);
    Ok(
        json!({"context":context,"quota_supported":quota_supported || !usage.meters.is_empty(),"quota_refresh_supported":quota_supported,"meters":usage.meters}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_claude_records_only_reported_fraction_and_reset() {
        let mut usage = Usage::default();
        usage.observe_legacy_claude(&json!({"sessionUpdate":"usage_update","_meta":{"_claude/rateLimit":{"rateLimitType":"five_hour","utilization":0.62,"resetsAt":4000000000_u64}}}));
        usage.observe_legacy_claude(&json!({"sessionUpdate":"usage_update","_meta":{"_claude/rateLimit":{"rateLimitType":"seven_day","status":"allowed","resetsAt":4000000001_u64}}}));
        assert_eq!(usage.meters.len(), 2);
        assert_eq!(usage.meters[0].used_percent, Some(62.0));
        assert_eq!(usage.meters[1].used_percent, None);
        assert_eq!(usage.meters[1].resets_at_unix_seconds, Some(4000000001));
    }

    #[test]
    fn quota_snapshot_replaces_windows_and_never_uses_context_as_a_contract_limit() {
        let mut usage = Usage::default();
        update_context(
            &mut usage,
            "s",
            &json!({"sessionUpdate":"usage_update","used":80,"size":100}),
        );
        assert!(usage.meters.is_empty());
        usage.observe_quota(&json!({"pools":[{"poolId":"plan","meters":[{"meterId":"week","usedPercent":0,"resetsAt":"2040-01-01T09:00:00Z"},{"meterId":"bad","usedPercent":-10,"resetsAt":"tomorrow"}]}]}));
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].used_percent, Some(0.0));
        assert_eq!(usage.context.as_ref().unwrap().1.used, 80);
        usage.observe_quota(&json!({"pools":[]}));
        assert!(usage.meters.is_empty());
        assert!(usage.context.is_some());
    }
}
