use std::time::Instant;

use chrono::Utc;
use serde::Serialize;

use crate::config::{AppConfig, DatabaseEntry};
use crate::db::{self, get_bool, get_i64, get_str, ConnKind, Panel, RowMap};
use crate::sql;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResult {
    pub generated_at: String,
    pub scope: Option<String>,
    pub databases: Vec<DbSnapshot>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbSnapshot {
    pub name: String,
    pub label: String,
    pub kill_enabled: bool,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<ConnSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_sessions: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocking_chains: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_in_transaction: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_statements: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wal_mini: Option<Panel<WalMini>>,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnSummary {
    pub total: i64,
    pub max_conn: i64,
    pub active: i64,
    pub idle_in_tx: i64,
    pub idle: i64,
    pub walsenders: i64,
    pub conn_pct: f64,
    pub server_version: String,
    pub in_recovery: bool,
    pub uptime_s: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalMini {
    pub max_retained_bytes: i64,
    pub slots: i64,
    pub inactive_slots: i64,
    pub unhealthy_slots: i64,
    pub level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    #[serde(rename = "box")]
    pub box_name: String,
    pub level: String,
    pub reasons: Vec<String>,
}

impl Verdict {
    pub fn unknown(reason: String) -> Self {
        Self {
            box_name: "ERRO".to_string(),
            level: "unknown".to_string(),
            reasons: vec![reason],
        }
    }
}

pub async fn run_snapshot(cfg: &AppConfig, only: Option<String>) -> SnapshotResult {
    let targets: Vec<DatabaseEntry> = cfg
        .databases
        .iter()
        .filter(|d| {
            d.enabled
                && only
                    .as_deref()
                    .map(|o| d.name.eq_ignore_ascii_case(o))
                    .unwrap_or(true)
        })
        .cloned()
        .collect();

    let mut handles = Vec::with_capacity(targets.len());
    for d in targets {
        let cfg_clone = cfg.clone();
        handles.push(tokio::spawn(async move { one(&cfg_clone, &d).await }));
    }

    let mut results = Vec::new();
    for h in handles {
        if let Ok(r) = h.await {
            results.push(r);
        }
    }

    SnapshotResult {
        generated_at: Utc::now().to_rfc3339(),
        scope: only,
        databases: results,
    }
}

async fn one(cfg: &AppConfig, d: &DatabaseEntry) -> DbSnapshot {
    let sw = Instant::now();
    let mut snap = DbSnapshot {
        name: d.name.clone(),
        label: d.label.clone(),
        kill_enabled: d.kill_enabled,
        duration_ms: 0,
        error: None,
        summary: None,
        waits: None,
        active_sessions: None,
        blocking_chains: None,
        idle_in_transaction: None,
        top_statements: None,
        wal_mini: None,
        verdict: Verdict {
            box_name: "?".into(),
            level: "unknown".into(),
            reasons: vec![],
        },
    };

    let client = match db::connect_for(d, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => {
            snap.error = Some(e.clone());
            snap.verdict = Verdict::unknown(e);
            snap.duration_ms = sw.elapsed().as_millis() as u64;
            return snap;
        }
    };

    let summary_row = match db::query_one_map(&client, sql::CONN_SUMMARY, &[]).await {
        Ok(r) => r,
        Err(e) => {
            snap.error = Some(e.clone());
            snap.verdict = Verdict::unknown(e);
            snap.duration_ms = sw.elapsed().as_millis() as u64;
            return snap;
        }
    };

    let summary = summary_row.as_ref().map(build_summary);
    let in_recovery = summary.as_ref().map(|s| s.in_recovery).unwrap_or(false);
    snap.summary = summary;

    snap.waits = Some(match db::query_maps(&client, sql::WAIT_SUMMARY, &[]).await {
        Ok(rows) => Panel::ok(rows),
        Err(e) => Panel::fail(e),
    });
    snap.active_sessions = Some(match db::query_maps(&client, sql::ACTIVE_SESSIONS, &[]).await {
        Ok(rows) => Panel::ok(rows),
        Err(e) => Panel::fail(e),
    });
    snap.blocking_chains = Some(match db::query_maps(&client, sql::BLOCKING_CHAINS, &[]).await {
        Ok(rows) => Panel::ok(rows),
        Err(e) => Panel::fail(e),
    });
    snap.idle_in_transaction = Some(
        match db::query_maps(&client, sql::IDLE_IN_TRANSACTION, &[]).await {
            Ok(rows) => Panel::ok(rows),
            Err(e) => Panel::fail(e),
        },
    );
    snap.top_statements = Some(match db::query_maps(&client, sql::TOP_STATEMENTS, &[]).await {
        Ok(rows) => Panel::ok(rows),
        Err(e) => Panel::fail(e),
    });

    let wal_sql = sql::for_role(sql::WAL_MINI, in_recovery);
    snap.wal_mini = Some(match db::query_one_map(&client, &wal_sql, &[]).await {
        Ok(row) => Panel::ok(build_wal_mini(cfg, row.as_ref())),
        Err(e) => Panel::fail(e),
    });

    snap.verdict = classify(cfg, &snap);
    snap.duration_ms = sw.elapsed().as_millis() as u64;
    snap
}

fn build_summary(r: &RowMap) -> ConnSummary {
    let total = get_i64(r, "total").unwrap_or(0);
    let max_conn = get_i64(r, "max_conn").unwrap_or(0);
    let conn_pct = if max_conn > 0 {
        ((1000.0 * total as f64 / max_conn as f64).round()) / 10.0
    } else {
        0.0
    };
    ConnSummary {
        total,
        max_conn,
        active: get_i64(r, "active").unwrap_or(0),
        idle_in_tx: get_i64(r, "idle_in_tx").unwrap_or(0),
        idle: get_i64(r, "idle").unwrap_or(0),
        walsenders: get_i64(r, "walsenders").unwrap_or(0),
        conn_pct,
        server_version: get_str(r, "server_version").unwrap_or("").to_string(),
        in_recovery: get_bool(r, "in_recovery").unwrap_or(false),
        uptime_s: get_i64(r, "uptime_s").unwrap_or(0),
    }
}

fn build_wal_mini(cfg: &AppConfig, r: Option<&RowMap>) -> WalMini {
    let retained = r.and_then(|m| get_i64(m, "max_retained_bytes")).unwrap_or(0);
    let slots = r.and_then(|m| get_i64(m, "slots")).unwrap_or(0);
    let inactive = r.and_then(|m| get_i64(m, "inactive_slots")).unwrap_or(0);
    let unhealthy = r.and_then(|m| get_i64(m, "unhealthy_slots")).unwrap_or(0);
    let t = &cfg.thresholds.wal;

    let (level, note) = if unhealthy > 0 {
        ("crit", Some(format!("{unhealthy} slot(s) com wal_status unreserved/lost")))
    } else if retained >= t.slot_retained_crit_bytes {
        ("crit", Some("WAL retido acima do critico".to_string()))
    } else if retained >= t.slot_retained_warn_bytes {
        ("warn", Some("WAL retido acima do alerta".to_string()))
    } else if inactive > 0 && retained > 0 {
        ("warn", Some(format!("{inactive} slot(s) inativo(s) retendo WAL")))
    } else {
        ("ok", None)
    };

    WalMini {
        max_retained_bytes: retained,
        slots,
        inactive_slots: inactive,
        unhealthy_slots: unhealthy,
        level: level.to_string(),
        note,
    }
}

fn classify(cfg: &AppConfig, s: &DbSnapshot) -> Verdict {
    let t = &cfg.thresholds;

    // 1. Contencao
    if let Some(rows) = s.blocking_chains.as_ref().and_then(|p| p.data.as_ref()) {
        let blocked: Vec<_> = rows
            .iter()
            .filter(|r| get_i64(r, "blocked_age_s").unwrap_or(0) >= t.blocked_seconds)
            .collect();
        if !blocked.is_empty() {
            let worst = blocked
                .iter()
                .map(|r| get_i64(r, "blocked_age_s").unwrap_or(0))
                .max()
                .unwrap_or(0);
            return Verdict {
                box_name: "Contencao".into(),
                level: "crit".into(),
                reasons: vec![format!("{} sessao(oes) bloqueada(s), pior espera {worst}s", blocked.len())],
            };
        }
    }

    // 2. Saturacao de conexoes
    if let Some(sum) = &s.summary {
        if sum.max_conn > 0 && sum.conn_pct >= t.conn_saturation_pct {
            return Verdict {
                box_name: "Saturacao".into(),
                level: "crit".into(),
                reasons: vec![format!(
                    "conexoes {}/{} ({}%) >= {}%",
                    sum.total, sum.max_conn, sum.conn_pct, t.conn_saturation_pct
                )],
            };
        }
    }

    // 3. Idle in transaction
    if let Some(rows) = s.idle_in_transaction.as_ref().and_then(|p| p.data.as_ref()) {
        let idle: Vec<_> = rows
            .iter()
            .filter(|r| get_i64(r, "xact_age_s").unwrap_or(0) >= t.idle_in_tx_seconds)
            .collect();
        if !idle.is_empty() {
            let worst = idle
                .iter()
                .map(|r| get_i64(r, "xact_age_s").unwrap_or(0))
                .max()
                .unwrap_or(0);
            return Verdict {
                box_name: "Saturacao".into(),
                level: "warn".into(),
                reasons: vec![format!("{} idle-in-transaction, tx aberta ha {worst}s", idle.len())],
            };
        }
    }

    // 4. Query rogue
    if let Some(rows) = s.active_sessions.as_ref().and_then(|p| p.data.as_ref()) {
        let long_q: Vec<_> = rows
            .iter()
            .filter(|r| get_i64(r, "query_age_s").unwrap_or(0) >= t.long_query_seconds)
            .collect();
        if !long_q.is_empty() {
            let worst = long_q
                .iter()
                .max_by_key(|r| get_i64(r, "query_age_s").unwrap_or(0))
                .unwrap();
            let who = get_str(worst, "dd_service")
                .or_else(|| get_str(worst, "application_name"))
                .unwrap_or("?");
            let pid = get_i64(worst, "pid").unwrap_or(0);
            let age = get_i64(worst, "query_age_s").unwrap_or(0);
            return Verdict {
                box_name: "Query rogue".into(),
                level: "warn".into(),
                reasons: vec![format!(
                    "{} query(s) ativa(s) ha >= {}s (pior: pid {pid}, {age}s, {who})",
                    long_q.len(),
                    t.long_query_seconds
                )],
            };
        }
    }

    // 5. Volume
    let active = s.summary.as_ref().map(|x| x.active).unwrap_or(0);
    if active > 0 {
        return Verdict {
            box_name: "Volume".into(),
            level: "info".into(),
            reasons: vec![format!("{active} sessao(oes) ativa(s), nenhuma dominante — carga agregada")],
        };
    }

    Verdict {
        box_name: "OK".into(),
        level: "ok".into(),
        reasons: vec!["sem sinal de incidente".into()],
    }
}
