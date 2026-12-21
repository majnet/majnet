//! `GET /api/backups` (platform-admin) — every node's restic snapshot list and
//! repository size, for the dashboard Backups tab.
//!
//! Credential isolation: the reconciler never holds the R2/restic credentials.
//! `majnet-backup` (bootstrap step 60) writes `snapshots.json` and `stats.json`
//! into `/var/lib/majnet-backup` after each nightly run, using the node's own
//! credentials; this reads those files through the same throwaway helper
//! container as the metrics host probe. The list is therefore as of the last
//! run, after retention pruned it.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Serialize;
use serde_json::Value;

use crate::AppState;

type ApiError = (StatusCode, String);

#[derive(Serialize)]
pub struct NodeBackups {
    pub node: String,
    pub reachable: bool,
    pub error: Option<String>,
    /// `restic snapshots --json`, verbatim (oldest first). Empty when the
    /// node never completed a backup.
    pub snapshots: Value,
    /// `restic stats --json --mode raw-data` (`total_size` = bytes stored in
    /// the repo after dedup + compression). `null` when not written yet.
    pub stats: Value,
}

const SCRIPT: &str = "cat /backup/snapshots.json 2>/dev/null; echo; echo ---; \
                      cat /backup/stats.json 2>/dev/null; true";

pub async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<NodeBackups>>, ApiError> {
    crate::authz::require_platform_admin(&state, &headers)
        .await
        .map_err(|e| (StatusCode::FORBIDDEN, format!("{e:#}")))?;
    let nodes = crate::metrics::platform_nodes(&state)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let out = futures_util::future::join_all(nodes.nodes.iter().map(|node| {
        let (state, nodes) = (&state, &nodes);
        async move {
            let read = async {
                let docker = state.nodes(nodes).client_for(node).await?;
                crate::metrics::run_helper(&docker, SCRIPT, "backups")
                    .await
                    .ok_or_else(|| anyhow::anyhow!("backup status helper did not run"))
            };
            let (snapshots, stats, error) =
                match tokio::time::timeout(Duration::from_secs(20), read).await {
                    Ok(Ok(s)) => {
                        let (a, b) = parse(&s);
                        (a, b, None)
                    }
                    Ok(Err(e)) => (Value::Array(vec![]), Value::Null, Some(format!("{e:#}"))),
                    Err(_) => (
                        Value::Array(vec![]),
                        Value::Null,
                        Some("timeout — node unreachable".into()),
                    ),
                };
            NodeBackups {
                node: node.name.clone(),
                reachable: error.is_none(),
                error,
                snapshots,
                stats,
            }
        }
    }))
    .await;
    Ok(Json(out))
}

/// Helper output → (snapshot array, stats object). A missing or torn file reads
/// as empty rather than failing the node.
fn parse(s: &str) -> (Value, Value) {
    let (snaps, stats) = s.split_once("\n---").unwrap_or((s, ""));
    let snapshots = serde_json::from_str::<Value>(snaps.trim())
        .ok()
        .filter(Value::is_array)
        .unwrap_or_else(|| Value::Array(vec![]));
    let stats = serde_json::from_str(stats.trim()).unwrap_or(Value::Null);
    (snapshots, stats)
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::json;

    #[test]
    fn parses_both_files() {
        let (s, st) = parse("[{\"short_id\":\"2f2c934f\"}]\n\n---\n{\"total_size\":136}\n");
        assert_eq!(s, json!([{"short_id": "2f2c934f"}]));
        assert_eq!(st["total_size"], 136);
    }

    #[test]
    fn a_node_that_never_backed_up_is_empty_not_an_error() {
        assert_eq!(parse("\n---\n"), (json!([]), json!(null)));
    }
}
