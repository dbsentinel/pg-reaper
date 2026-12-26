use std::fs::{self, OpenOptions};
use std::io::Write;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::AppConfig;
use crate::db::{self, get_bool, get_i64, get_str, ConnKind};
use crate::secrets;
use crate::sql;
use crate::wal::fmt_bytes;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillRequest {
    pub database: String,
    pub pid: i32,
    pub mode: String,
    #[serde(default)]
    pub confirm: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KillTarget {
    pub usename: Option<String>,
    pub backend_type: Option<String>,
    pub application_name: Option<String>,
    pub state: Option<String>,
    pub query: Option<String>,
    pub slot: Option<String>,
    pub slot_database: Option<String>,
    pub slot_wal_status: Option<String>,
    pub slot_retained_bytes: Option<i64>,
    pub slot_reprocess_bytes: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KillResult {
    pub ok: bool,
    pub outcome: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<KillTarget>,
    pub http_status: u16,
}

fn refuse(status: u16, outcome: &str, message: impl Into<String>) -> KillResult {
    KillResult {
        ok: false,
        outcome: outcome.into(),
        message: message.into(),
        target: None,
        http_status: status,
    }
}

pub async fn kill_backend(cfg: &AppConfig, operator: &str, req: KillRequest) -> KillResult {
    let mode = req.mode.trim().to_lowercase();
    if mode != "cancel" && mode != "terminate" {
        return refuse(400, "error", format!("mode invalido '{}'. Use 'cancel' ou 'terminate'.", req.mode));
    }
    let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled) else {
        return refuse(404, "error", format!("banco '{}' desconhecido ou desabilitado.", req.database));
    };
    if !db_cfg.kill_enabled {
        return refuse(403, "refused", format!("banco '{}' esta em modo somente-leitura (kill desabilitado).", db_cfg.name));
    }
    if req.pid <= 0 {
        return refuse(400, "error", format!("pid invalido: {}.", req.pid));
    }

    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Kill).await {
        Ok(c) => c,
        Err(e) => {
            let r = refuse(500, "error", e);
            audit_kill(cfg, operator, &req, None, &r);
            return r;
        }
    };

    let who = match db::query_one_map(&client, sql::WHO_IS, &[&req.pid]).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let r = KillResult {
                ok: false,
                outcome: "not_found".into(),
                http_status: 404,
                target: None,
                message: format!("pid {} nao existe mais em {} (a sessao ja terminou).", req.pid, db_cfg.label),
            };
            audit_kill(cfg, operator, &req, None, &r);
            return r;
        }
        Err(e) => {
            let r = refuse(500, "error", e);
            audit_kill(cfg, operator, &req, None, &r);
            return r;
        }
    };

    let enriched = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(ro) => db::query_one_map(&ro, sql::WHO_IS, &[&req.pid]).await.ok().flatten(),
        Err(_) => None,
    };

    let pick = |col: &str| -> Option<String> {
        let p = get_str(&who, col);
        let f = enriched.as_ref().and_then(|e| get_str(e, col));
        match p {
            Some(s) if !s.is_empty() && !s.to_lowercase().contains("insufficient privilege") => Some(s.to_string()),
            _ => f.or(p).map(|s| s.to_string()),
        }
    };

    let mut target = KillTarget {
        usename: pick("usename"),
        backend_type: pick("backend_type"),
        application_name: pick("application_name"),
        state: pick("state"),
        query: pick("query"),
        slot: None,
        slot_database: None,
        slot_wal_status: None,
        slot_retained_bytes: None,
        slot_reprocess_bytes: None,
    };

    if let Some(ref u) = target.usename {
        if cfg.is_protected_user(u) {
            let r = KillResult {
                ok: false,
                outcome: "refused".into(),
                http_status: 403,
                message: format!("recusado: pid {} pertence a '{u}', que esta em protected_users.", req.pid),
                target: Some(target.clone()),
            };
            audit_kill(cfg, operator, &req, Some(&target), &r);
            return r;
        }
    }

    let is_repl = target
        .backend_type
        .as_deref()
        .map(|s| s.to_lowercase().contains("walsender"))
        .unwrap_or(false);

    if is_repl {
        if let Ok(ro) = db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
            let slot_sql = sql::for_role(sql::SLOT_BY_PID, false);
            if let Ok(Some(sr)) = db::query_one_map(&ro, &slot_sql, &[&req.pid]).await {
                target.slot = get_str(&sr, "slot_name").map(|s| s.to_string());
                target.slot_database = get_str(&sr, "database").map(|s| s.to_string());
                target.slot_wal_status = get_str(&sr, "wal_status").map(|s| s.to_string());
                target.slot_retained_bytes = get_i64(&sr, "retained_bytes");
                target.slot_reprocess_bytes = get_i64(&sr, "reprocess_bytes");
            }
        }
    }

    if is_repl && mode == "terminate" && !req.confirm {
        let slot_info = match &target.slot {
            Some(sn) => format!(
                "Ele serve o slot '{sn}' (database {}), que retem {} de WAL.",
                target.slot_database.as_deref().unwrap_or("?"),
                fmt_bytes(target.slot_retained_bytes.unwrap_or(0))
            ),
            None => "Nao foi possivel identificar o slot que ele serve.".into(),
        };
        let r = KillResult {
            ok: false,
            outcome: "refused".into(),
            http_status: 409,
            message: format!(
                "pid {} e um walsender ({}). {slot_info} Terminar derruba replicacao/CDC; o slot continua retendo WAL ate ser dropado. Reenvie com confirm=true se for essa a intencao.",
                req.pid,
                target.application_name.as_deref().unwrap_or("?")
            ),
            target: Some(target.clone()),
        };
        audit_kill(cfg, operator, &req, Some(&target), &r);
        return r;
    }

    let sql_cmd = if mode == "cancel" { sql::CANCEL_BACKEND } else { sql::TERMINATE_BACKEND };
    let res = match db::query_one_map(&client, sql_cmd, &[&req.pid]).await {
        Ok(row) => {
            let ok = row.as_ref().and_then(|r| get_bool(r, "ok")).unwrap_or(false);
            KillResult {
                ok,
                outcome: if ok { "signaled" } else { "error" }.into(),
                http_status: 200,
                message: if ok {
                    format!(
                        "{mode} enviado ao pid {} ({} / {}) em {}.",
                        req.pid,
                        target.usename.as_deref().unwrap_or("?"),
                        target.application_name.as_deref().unwrap_or("?"),
                        db_cfg.label
                    )
                } else {
                    format!("o Postgres recusou o sinal para o pid {} — provavelmente a sessao terminou antes.", req.pid)
                },
                target: Some(target.clone()),
            }
        }
        Err(e) => {
            let msg = if e.starts_with("42501") {
                format!("permissao negada pelo Postgres ({e}). A role de kill nao pode sinalizar esse backend.")
            } else {
                e
            };
            KillResult {
                ok: false,
                outcome: "error".into(),
                http_status: 500,
                message: msg,
                target: Some(target.clone()),
            }
        }
    };

    audit_kill(cfg, operator, &req, Some(&target), &res);
    res
}

fn audit_kill(cfg: &AppConfig, operator: &str, req: &KillRequest, target: Option<&KillTarget>, result: &KillResult) {
    if !cfg.server.audit_enabled {
        return;
    }
    let _ = fs::create_dir_all(secrets::data_dir());
    let os_user = format!(
        "{}@{}",
        std::env::var("USERNAME").unwrap_or_else(|_| "unknown".into()),
        std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into())
    );
    let entry = json!({
        "at": Utc::now().to_rfc3339(),
        "action": "kill_backend",
        "pg_user": operator,
        "os_user": os_user,
        "database": req.database,
        "pid": req.pid,
        "mode": req.mode,
        "confirm": req.confirm,
        "note": req.note,
        "target_user": target.and_then(|t| t.usename.as_deref()),
        "target_app": target.and_then(|t| t.application_name.as_deref()),
        "target_backend_type": target.and_then(|t| t.backend_type.as_deref()),
        "target_query": target.and_then(|t| t.query.as_deref()),
        "slot": target.and_then(|t| t.slot.as_deref()),
        "slot_database": target.and_then(|t| t.slot_database.as_deref()),
        "slot_wal_status": target.and_then(|t| t.slot_wal_status.as_deref()),
        "slot_retained_bytes": target.and_then(|t| t.slot_retained_bytes),
        "outcome": result.outcome,
        "ok": result.ok,
        "message": result.message,
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(secrets::audit_log_path()) {
        let _ = writeln!(f, "{entry}");
    }
}
