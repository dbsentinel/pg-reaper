use std::fs::{self, OpenOptions};
use std::io::Write;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::AppConfig;
use crate::db::{self, get_bool, get_i64, get_str, ConnKind, RowMap};
use crate::secrets;
use crate::sql;
use crate::wal::fmt_bytes;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropSlotRequest {
    pub database: String,
    pub slot: String,
    pub confirm: String,
    #[serde(default)]
    pub acknowledge_oversize: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DropSlotResult {
    pub ok: bool,
    pub outcome: String,
    pub message: String,
    pub http_status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprocess_bytes: Option<i64>,
    pub requires_ack: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot_database: Option<String>,
}

fn refuse(status: u16, outcome: &str, message: impl Into<String>) -> DropSlotResult {
    DropSlotResult {
        ok: false,
        outcome: outcome.into(),
        message: message.into(),
        http_status: status,
        reprocess_bytes: None,
        requires_ack: false,
        slot_database: None,
    }
}

pub async fn drop_slot(cfg: &AppConfig, operator: &str, req: DropSlotRequest) -> DropSlotResult {
    let slot = req.slot.trim();
    if slot.is_empty() {
        return refuse(400, "error", "informe o slot.");
    }
    let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled) else {
        return refuse(404, "error", format!("banco '{}' desconhecido ou desabilitado.", req.database));
    };
    if !db_cfg.drop_enabled {
        return refuse(
            403,
            "refused",
            format!("'{}' nao tem drop de slot habilitado. Habilite na Configuracao com uma role que possua REPLICATION.", db_cfg.label),
        );
    }
    if req.confirm.trim() != slot {
        return refuse(400, "refused", format!("confirmacao nao confere: digite exatamente '{slot}' para confirmar."));
    }

    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Drop).await {
        Ok(c) => c,
        Err(e) => {
            let r = refuse(500, "error", e);
            audit_drop(cfg, operator, &req, &db_cfg.label, &db_cfg.env, None, &r);
            return r;
        }
    };

    let detail = match db::query_one_map(&client, sql::SLOT_DETAIL, &[&slot]).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return DropSlotResult {
                ok: false,
                outcome: "not_found".into(),
                http_status: 404,
                reprocess_bytes: None,
                requires_ack: false,
                slot_database: None,
                message: format!("slot '{slot}' nao existe mais em {}.", db_cfg.label),
            };
        }
        Err(e) => {
            let r = refuse(500, "error", e);
            audit_drop(cfg, operator, &req, &db_cfg.label, &db_cfg.env, None, &r);
            return r;
        }
    };

    let active = get_bool(&detail, "active").unwrap_or(false);
    let active_pid = get_i64(&detail, "active_pid");
    let slot_db = get_str(&detail, "database").map(|s| s.to_string());
    let reprocess = get_i64(&detail, "reprocess_bytes");

    if active {
        let r = DropSlotResult {
            ok: false,
            outcome: "refused".into(),
            http_status: 409,
            slot_database: slot_db,
            reprocess_bytes: reprocess,
            requires_ack: false,
            message: format!(
                "slot '{slot}' esta ATIVO (pid {}). Dropar agora derrubaria uma replicacao viva. Rode a sonda de avanco primeiro.",
                active_pid.unwrap_or(0)
            ),
        };
        audit_drop(cfg, operator, &req, &db_cfg.label, &db_cfg.env, Some(&detail), &r);
        return r;
    }

    let limit = cfg.thresholds.wal.slot_drop_free_bytes;
    if let Some(bytes) = reprocess {
        if bytes > limit && !req.acknowledge_oversize {
            let r = DropSlotResult {
                ok: false,
                outcome: "refused".into(),
                http_status: 428,
                requires_ack: true,
                slot_database: slot_db.clone(),
                reprocess_bytes: reprocess,
                message: format!(
                    "o database '{}' tem {}, acima do teto de {}. Dropar obriga o consumidor a refazer snapshot inicial. Confirme que houve alinhamento previo.",
                    slot_db.as_deref().unwrap_or("?"),
                    fmt_bytes(bytes),
                    fmt_bytes(limit)
                ),
            };
            audit_drop(cfg, operator, &req, &db_cfg.label, &db_cfg.env, Some(&detail), &r);
            return r;
        }
    }

    let res = match client.execute(sql::DROP_SLOT, &[&slot]).await {
        Ok(_) => DropSlotResult {
            ok: true,
            outcome: "dropped".into(),
            http_status: 200,
            slot_database: slot_db.clone(),
            reprocess_bytes: reprocess,
            requires_ack: false,
            message: format!(
                "slot '{slot}' dropado em {}. O WAL retido sera liberado no proximo checkpoint.",
                db_cfg.label
            ),
        },
        Err(e) => {
            let msg = db::format_pg_err(&e);
            let friendly = if msg.starts_with("42501") {
                "permissao negada: a role de drop nao tem o atributo REPLICATION. Rode: ALTER ROLE <role> REPLICATION;".to_string()
            } else if msg.starts_with("55006") {
                format!("o Postgres recusou: {msg}. O slot ficou ativo entre a checagem e o drop.")
            } else {
                msg
            };
            DropSlotResult {
                ok: false,
                outcome: "error".into(),
                http_status: 500,
                slot_database: slot_db,
                reprocess_bytes: reprocess,
                requires_ack: false,
                message: friendly,
            }
        }
    };

    audit_drop(cfg, operator, &req, &db_cfg.label, &db_cfg.env, Some(&detail), &res);
    res
}

fn audit_drop(
    cfg: &AppConfig,
    operator: &str,
    req: &DropSlotRequest,
    label: &str,
    env: &str,
    detail: Option<&RowMap>,
    result: &DropSlotResult,
) {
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
        "action": "drop_replication_slot",
        "pg_user": operator,
        "os_user": os_user,
        "instance": req.database,
        "instance_label": label,
        "env": env,
        "slot": req.slot,
        "slot_database": detail.and_then(|d| get_str(d, "database")),
        "slot_plugin": detail.and_then(|d| get_str(d, "plugin")),
        "slot_type": detail.and_then(|d| get_str(d, "slot_type")),
        "was_active": detail.and_then(|d| get_bool(d, "active")),
        "wal_status": detail.and_then(|d| get_str(d, "wal_status")),
        "restart_lsn": detail.and_then(|d| get_str(d, "restart_lsn")),
        "reprocess_bytes": detail.and_then(|d| get_i64(d, "reprocess_bytes")),
        "acknowledged_oversize": req.acknowledge_oversize,
        "note": req.note,
        "outcome": result.outcome,
        "ok": result.ok,
        "message": result.message,
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(secrets::audit_log_path()) {
        let _ = writeln!(f, "{entry}");
    }
}
