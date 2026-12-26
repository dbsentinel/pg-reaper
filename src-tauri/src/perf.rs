use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::config::{AppConfig, DatabaseEntry};
use crate::db::{self, get_bool, get_i64, get_str, ConnKind, Panel, RowMap};
use crate::secrets;

const ALLOWED_EXTENSIONS: [&str; 3] = ["pg_stat_statements", "pgstattuple", "hypopg"];
const ALLOWED_INDEX_TYPES: [&str; 5] = ["btree", "gin", "brin", "hash", "gist"];

/// Versao minima suportada segundo https://endoflife.date/postgresql (em 2026-12: 15..19).
const MIN_SUPPORTED_PG_MAJOR: i32 = 15;

// ───────────────────────────── DTOs ─────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfResult {
    pub generated_at: String,
    pub scope: Option<String>,
    pub databases: Vec<DbPerf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbPerf {
    pub name: String,
    pub label: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub server_version: String,
    pub pg_major: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pg_eol_note: Option<String>,
    pub current_database: String,
    pub extensions: Panel<Vec<ExtStatus>>,
    pub tables: Panel<Vec<TableBloatRow>>,
    pub indexes: Panel<Vec<IndexHealthRow>>,
    pub index_suggestions: Panel<Vec<IndexSuggestion>>,
    pub active_progress: Panel<Vec<RowMap>>,
    pub totals: PerfTotals,
    pub verdict: PerfVerdict,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfTotals {
    pub bloated_tables: usize,
    pub analyze_needed: usize,
    pub unused_indexes: usize,
    pub duplicate_indexes: usize,
    pub index_suggestions: usize,
    pub extensions_missing: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfVerdict {
    pub level: String,
    pub headline: String,
    pub box_label: String,
}

impl Default for PerfVerdict {
    fn default() -> Self {
        Self {
            level: "ok".into(),
            headline: "Indices e bloat sem pendencias criticas".into(),
            box_label: "OK".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtStatus {
    pub name: String,
    pub installed: bool,
    pub available: bool,
    pub trusted: bool,
    pub requires_superuser: bool,
    pub current_user_is_super: bool,
    pub installed_version: Option<String>,
    pub default_version: Option<String>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableBloatRow {
    pub schema: String,
    pub table: String,
    pub qualified: String,
    pub n_live_tup: i64,
    pub n_dead_tup: i64,
    pub dead_pct: f64,
    pub table_bytes: i64,
    pub index_bytes: i64,
    pub total_bytes: i64,
    pub seq_scan: i64,
    pub seq_tup_read: i64,
    pub idx_scan: i64,
    pub last_vacuum: Option<String>,
    pub last_autovacuum: Option<String>,
    pub last_analyze: Option<String>,
    pub last_autoanalyze: Option<String>,
    pub vacuum_count: i64,
    pub autovacuum_count: i64,
    pub bloat_level: String,
    pub recommended_action: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexHealthRow {
    pub schema: String,
    pub table: String,
    pub index_name: String,
    pub amname: String,
    pub idx_scan: i64,
    pub size_bytes: i64,
    pub is_primary: bool,
    pub is_unique: bool,
    pub is_valid: bool,
    pub columns: Vec<String>,
    pub partial_pred: Option<String>,
    pub indexdef: String,
    pub unused: bool,
    pub duplicate_of: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexSuggestion {
    pub id: String,
    pub schema: String,
    pub table: String,
    pub suggested_name: String,
    pub columns: Vec<String>,
    pub index_type: String,
    pub ddl: String,
    pub queryid: String,
    pub query: String,
    pub query_full: String,
    pub query_calls: i64,
    pub query_total_ms: i64,
    pub query_mean_ms: f64,
    pub query_shared_blks_read: i64,
    pub table_seq_scans: i64,
    pub table_seq_tup_read: i64,
    pub table_size_bytes: i64,
    pub existing_indexes: Vec<String>,
    pub dedup_note: String,
    pub hypopg_available: bool,
    pub hypopg_tested: bool,
    pub hypopg_used: bool,
    pub cost_before: Option<f64>,
    pub cost_after: Option<f64>,
    pub cost_reduction_pct: Option<f64>,
    pub plan_before: Option<String>,
    pub plan_after: Option<String>,
    pub reason: String,
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfJob {
    pub id: String,
    pub database: String,
    pub kind: String,
    pub target: String,
    pub status: String, // "running" | "ok" | "error"
    pub phase: String,
    pub pct: Option<u32>,
    pub detail: String,
    pub ddl: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub elapsed_s: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VacuumRequest {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub mode: String, // analyze | vacuum | vacuum_analyze | vacuum_full | reindex_concurrently
    #[serde(default)]
    pub confirm_text: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIndexRequest {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub index_name: Option<String>,
    pub columns: Vec<String>,
    #[serde(default = "default_btree")]
    pub index_type: String,
    #[serde(default)]
    pub queryid: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
}

fn default_btree() -> String {
    "btree".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropIndexRequest {
    pub database: String,
    pub schema: String,
    pub index_name: String,
    pub confirm_text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HypopgTestRequest {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub columns: Vec<String>,
    #[serde(default = "default_btree")]
    pub index_type: String,
    pub query: String,
}

// ───────────────────────────── Job Manager ─────────────────────────────

#[derive(Default)]
pub struct PerfJobManager {
    jobs: RwLock<HashMap<String, (PerfJob, Instant)>>,
}

impl PerfJobManager {
    pub async fn get(&self, id: &str) -> Option<PerfJob> {
        let map = self.jobs.read().await;
        map.get(id).map(|(j, started)| {
            let mut copy = j.clone();
            if copy.status == "running" {
                copy.elapsed_s = started.elapsed().as_secs();
            }
            copy
        })
    }

    pub async fn list_for_db(&self, db_name: &str) -> Vec<PerfJob> {
        let map = self.jobs.read().await;
        let mut out: Vec<PerfJob> = map
            .values()
            .filter(|(j, _)| j.database.eq_ignore_ascii_case(db_name))
            .map(|(j, started)| {
                let mut copy = j.clone();
                if copy.status == "running" {
                    copy.elapsed_s = started.elapsed().as_secs();
                }
                copy
            })
            .collect();
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        out.truncate(15);
        out
    }

    async fn insert(&self, job: PerfJob) {
        let mut map = self.jobs.write().await;
        if map.len() > 60 {
            let oldest: Option<String> = map
                .iter()
                .filter(|(_, (j, _))| j.status != "running")
                .min_by_key(|(_, (_, st))| *st)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                map.remove(&k);
            }
        }
        map.insert(job.id.clone(), (job, Instant::now()));
    }

    async fn update<F>(&self, id: &str, f: F)
    where
        F: FnOnce(&mut PerfJob, Instant),
    {
        let mut map = self.jobs.write().await;
        if let Some((j, started)) = map.get_mut(id) {
            f(j, *started);
        }
    }

    pub async fn start_vacuum(
        self: &Arc<Self>,
        cfg: AppConfig,
        operator: String,
        req: VacuumRequest,
    ) -> Result<PerfJob, (u16, String)> {
        let mode = req.mode.trim().to_lowercase();
        let allowed = ["analyze", "vacuum", "vacuum_analyze", "vacuum_full", "reindex_concurrently"];
        if !allowed.contains(&mode.as_str()) {
            return Err((400, format!("modo invalido: '{mode}'.")));
        }
        let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled).cloned() else {
            return Err((404, format!("banco '{}' nao configurado.", req.database)));
        };
        if !db_cfg.perf_enabled {
            return Err((403, format!("modulo Performance desabilitado para '{}'.", db_cfg.label)));
        }

        if mode == "vacuum_full" {
            let typed = req.confirm_text.as_deref().unwrap_or("").trim();
            if typed != req.table.trim() {
                return Err((
                    400,
                    format!(
                        "confirmacao obrigatoria para VACUUM FULL: digite exatamente '{}' para confirmar o lock exclusivo.",
                        req.table
                    ),
                ));
            }
        }

        // Valida existencia real de schema.table (ou schema.index) antes de executar
        let check_client = db::connect_for(&db_cfg, &cfg.server, ConnKind::Ro)
            .await
            .map_err(|e| (500, e))?;
        let exists = if mode == "reindex_concurrently" {
            db::query_one_map(
                &check_client,
                "SELECT 1 FROM pg_indexes WHERE schemaname = $1 AND indexname = $2",
                &[&req.schema, &req.table],
            )
            .await
            .map_err(|e| (500, e))?
            .is_some()
        } else {
            db::query_one_map(
                &check_client,
                "SELECT 1 FROM pg_tables WHERE schemaname = $1 AND tablename = $2",
                &[&req.schema, &req.table],
            )
            .await
            .map_err(|e| (500, e))?
            .is_some()
        };
        if !exists {
            return Err((404, format!("objeto '{}.{}' nao encontrado.", req.schema, req.table)));
        }

        let target_ident = format!("{}.{}", quote_ident(&req.schema), quote_ident(&req.table));
        let ddl = match mode.as_str() {
            "analyze" => format!("ANALYZE {target_ident};"),
            "vacuum" => format!("VACUUM {target_ident};"),
            "vacuum_analyze" => format!("VACUUM (ANALYZE) {target_ident};"),
            "vacuum_full" => format!("VACUUM (FULL, ANALYZE) {target_ident};"),
            "reindex_concurrently" => format!("REINDEX INDEX CONCURRENTLY {target_ident};"),
            _ => unreachable!(),
        };

        let job_id = Uuid::new_v4().to_string();
        let qualified = format!("{}.{}", req.schema, req.table);
        let job = PerfJob {
            id: job_id.clone(),
            database: db_cfg.name.clone(),
            kind: mode.clone(),
            target: qualified.clone(),
            status: "running".into(),
            phase: "iniciando".into(),
            pct: None,
            detail: ddl.clone(),
            ddl: Some(ddl.clone()),
            started_at: Utc::now().to_rfc3339(),
            finished_at: None,
            elapsed_s: 0,
            error: None,
        };
        self.insert(job.clone()).await;

        let mgr = Arc::clone(self);
        let app_name = format!("pg_reaper/job:{}", &job_id[..8]);
        let ddl_c = ddl.clone();
        let mode_c = mode.clone();
        let qual_c = qualified.clone();
        let db_name = db_cfg.name.clone();
        let is_reindex = mode == "reindex_concurrently";

        tokio::spawn(async move {
            let lock_timeout_ms = if mode_c == "vacuum_full" { 5000 } else { 0 };
            let client = match db::connect_maint(&db_cfg, &cfg.server, 0, lock_timeout_ms, &app_name).await {
                Ok(c) => c,
                Err(e) => {
                    audit_perf(&cfg, &operator, &db_name, &mode_c, &qual_c, &ddl_c, None, None, false, &e);
                    mgr.update(&job_id, |j, st| {
                        j.status = "error".into();
                        j.phase = "falha".into();
                        j.error = Some(e);
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                    return;
                }
            };

            // Polling paralelo de progresso real (VACUUM ou REINDEX)
            let stop_poll = Arc::new(tokio::sync::Notify::new());
            let stop_c = Arc::clone(&stop_poll);
            let mgr_p = Arc::clone(&mgr);
            let job_p = job_id.clone();
            let app_p = app_name.clone();
            let db_p = db_cfg.clone();
            let srv_p = cfg.server.clone();

            let poller = tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_millis(1200));
                loop {
                    tokio::select! {
                        _ = stop_c.notified() => break,
                        _ = interval.tick() => {
                            if let Ok(rc) = db::connect_for(&db_p, &srv_p, ConnKind::Ro).await {
                                let q = if is_reindex {
                                    "SELECT p.phase, p.blocks_done AS done, p.blocks_total AS total
                                     FROM pg_stat_progress_create_index p
                                     JOIN pg_stat_activity a ON a.pid = p.pid
                                     WHERE a.application_name = $1 LIMIT 1"
                                } else {
                                    "SELECT p.phase, p.heap_blks_scanned AS done, p.heap_blks_total AS total
                                     FROM pg_stat_progress_vacuum p
                                     JOIN pg_stat_activity a ON a.pid = p.pid
                                     WHERE a.application_name = $1 LIMIT 1"
                                };
                                if let Ok(Some(row)) = db::query_one_map(&rc, q, &[&app_p]).await {
                                    let phase = get_str(&row, "phase").unwrap_or("executando").to_string();
                                    let done = get_i64(&row, "done").unwrap_or(0);
                                    let total = get_i64(&row, "total").unwrap_or(0);
                                    let pct = if total > 0 { Some(((done * 100) / total).clamp(0, 100) as u32) } else { None };
                                    mgr_p.update(&job_p, |j, st| {
                                        j.phase = phase;
                                        j.pct = pct;
                                        j.elapsed_s = st.elapsed().as_secs();
                                    }).await;
                                }
                            }
                        }
                    }
                }
            });

            // Executa fora de transacao (batch_execute envia query simples sem BEGIN)
            let res = client.batch_execute(&ddl_c).await;
            stop_poll.notify_one();
            let _ = poller.await;

            match res {
                Ok(_) => {
                    let msg = format!("{ddl_c} concluido com sucesso.");
                    audit_perf(&cfg, &operator, &db_name, &mode_c, &qual_c, &ddl_c, None, None, true, &msg);
                    mgr.update(&job_id, |j, st| {
                        j.status = "ok".into();
                        j.phase = "concluido".into();
                        j.pct = Some(100);
                        j.detail = msg;
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                }
                Err(e) => {
                    let err_msg = db::format_pg_err(&e);
                    audit_perf(&cfg, &operator, &db_name, &mode_c, &qual_c, &ddl_c, None, None, false, &err_msg);
                    mgr.update(&job_id, |j, st| {
                        j.status = "error".into();
                        j.phase = "falha".into();
                        j.error = Some(err_msg.clone());
                        j.detail = err_msg;
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                }
            }
        });

        Ok(job)
    }

    pub async fn start_create_index(
        self: &Arc<Self>,
        cfg: AppConfig,
        operator: String,
        req: CreateIndexRequest,
    ) -> Result<PerfJob, (u16, String)> {
        let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled).cloned() else {
            return Err((404, format!("banco '{}' nao configurado.", req.database)));
        };
        if !db_cfg.perf_enabled {
            return Err((403, format!("modulo Performance desabilitado para '{}'.", db_cfg.label)));
        }
        let idx_type = req.index_type.trim().to_lowercase();
        if !ALLOWED_INDEX_TYPES.contains(&idx_type.as_str()) {
            return Err((400, format!("tipo de indice invalido: '{idx_type}'.")));
        }
        let cols: Vec<String> = req
            .columns
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect();
        if cols.is_empty() || cols.len() > 5 {
            return Err((400, "informe de 1 a 5 colunas validas.".into()));
        }

        // Revalida tabela, colunas reais e duplicidade de indice antes de criar!
        let ro = db::connect_for(&db_cfg, &cfg.server, ConnKind::Ro)
            .await
            .map_err(|e| (500, e))?;
        let real_cols = fetch_table_columns(&ro, &req.schema, &req.table)
            .await
            .map_err(|e| (500, e))?;
        if real_cols.is_empty() {
            return Err((404, format!("tabela '{}.{}' nao encontrada.", req.schema, req.table)));
        }
        for c in &cols {
            if !real_cols.contains(c) {
                return Err((
                    400,
                    format!("coluna '{}' nao existe em '{}.{}'.", c, req.schema, req.table),
                ));
            }
        }

        let existing = fetch_indexes_for_table(&ro, &req.schema, &req.table)
            .await
            .map_err(|e| (500, e))?;
        if let Some(dup) = find_covering_index(&existing, &cols, &idx_type) {
            return Err((
                409,
                format!(
                    "ja existe indice similar/cobridor nesta tabela: '{}' ({}).",
                    dup.index_name, dup.indexdef
                ),
            ));
        }

        let idx_name = req
            .index_name
            .as_deref()
            .map(sanitize_index_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| make_index_name(&req.table, &cols, &idx_type));

        let ddl = build_create_index_ddl(&req.schema, &req.table, &idx_name, &cols, &idx_type);

        let job_id = Uuid::new_v4().to_string();
        let qualified = format!("{}.{}", req.schema, req.table);
        let job = PerfJob {
            id: job_id.clone(),
            database: db_cfg.name.clone(),
            kind: "create_index".into(),
            target: format!("{idx_name} ({qualified})"),
            status: "running".into(),
            phase: "iniciando".into(),
            pct: None,
            detail: ddl.clone(),
            ddl: Some(ddl.clone()),
            started_at: Utc::now().to_rfc3339(),
            finished_at: None,
            elapsed_s: 0,
            error: None,
        };
        self.insert(job.clone()).await;

        let mgr = Arc::clone(self);
        let app_name = format!("pg_reaper/idx:{}", &job_id[..8]);
        let ddl_c = ddl.clone();
        let qual_c = qualified.clone();
        let db_name = db_cfg.name.clone();
        let qid_c = req.queryid.clone();
        let query_c = req.query.clone();

        tokio::spawn(async move {
            let client = match db::connect_maint(&db_cfg, &cfg.server, 0, 0, &app_name).await {
                Ok(c) => c,
                Err(e) => {
                    audit_perf(&cfg, &operator, &db_name, "create_index", &qual_c, &ddl_c, qid_c.as_deref(), query_c.as_deref(), false, &e);
                    mgr.update(&job_id, |j, st| {
                        j.status = "error".into();
                        j.phase = "falha".into();
                        j.error = Some(e);
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                    return;
                }
            };

            let stop_poll = Arc::new(tokio::sync::Notify::new());
            let stop_c = Arc::clone(&stop_poll);
            let mgr_p = Arc::clone(&mgr);
            let job_p = job_id.clone();
            let app_p = app_name.clone();
            let db_p = db_cfg.clone();
            let srv_p = cfg.server.clone();

            let poller = tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_millis(1200));
                loop {
                    tokio::select! {
                        _ = stop_c.notified() => break,
                        _ = interval.tick() => {
                            if let Ok(rc) = db::connect_for(&db_p, &srv_p, ConnKind::Ro).await {
                                let q = "SELECT p.phase, p.blocks_done, p.blocks_total, p.tuples_done, p.tuples_total
                                         FROM pg_stat_progress_create_index p
                                         JOIN pg_stat_activity a ON a.pid = p.pid
                                         WHERE a.application_name = $1 LIMIT 1";
                                if let Ok(Some(row)) = db::query_one_map(&rc, q, &[&app_p]).await {
                                    let phase = get_str(&row, "phase").unwrap_or("building").to_string();
                                    let bd = get_i64(&row, "blocks_done").unwrap_or(0);
                                    let bt = get_i64(&row, "blocks_total").unwrap_or(0);
                                    let td = get_i64(&row, "tuples_done").unwrap_or(0);
                                    let tt = get_i64(&row, "tuples_total").unwrap_or(0);
                                    let pct = if bt > 0 {
                                        Some(((bd * 100) / bt).clamp(0, 100) as u32)
                                    } else if tt > 0 {
                                        Some(((td * 100) / tt).clamp(0, 100) as u32)
                                    } else {
                                        None
                                    };
                                    mgr_p.update(&job_p, |j, st| {
                                        j.phase = phase;
                                        j.pct = pct;
                                        j.elapsed_s = st.elapsed().as_secs();
                                    }).await;
                                }
                            }
                        }
                    }
                }
            });

            // CREATE INDEX CONCURRENTLY exige execucao fora de bloco de transacao
            let res = client.batch_execute(&ddl_c).await;
            stop_poll.notify_one();
            let _ = poller.await;

            match res {
                Ok(_) => {
                    let msg = format!("Indice '{idx_name}' criado com sucesso (CONCURRENTLY).");
                    audit_perf(&cfg, &operator, &db_name, "create_index", &qual_c, &ddl_c, qid_c.as_deref(), query_c.as_deref(), true, &msg);
                    mgr.update(&job_id, |j, st| {
                        j.status = "ok".into();
                        j.phase = "concluido".into();
                        j.pct = Some(100);
                        j.detail = msg;
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                }
                Err(e) => {
                    let err_msg = db::format_pg_err(&e);
                    audit_perf(&cfg, &operator, &db_name, "create_index", &qual_c, &ddl_c, qid_c.as_deref(), query_c.as_deref(), false, &err_msg);
                    mgr.update(&job_id, |j, st| {
                        j.status = "error".into();
                        j.phase = "falha".into();
                        j.error = Some(err_msg.clone());
                        j.detail = err_msg;
                        j.elapsed_s = st.elapsed().as_secs();
                        j.finished_at = Some(Utc::now().to_rfc3339());
                    })
                    .await;
                }
            }
        });

        Ok(job)
    }
}

// ───────────────────────────── Coleta principal ─────────────────────────────

pub async fn run_perf(cfg: &AppConfig, only: Option<String>) -> PerfResult {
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
        let cfg_c = cfg.clone();
        handles.push(tokio::spawn(async move { one(&cfg_c, &d).await }));
    }

    let mut databases = Vec::new();
    for h in handles {
        if let Ok(r) = h.await {
            databases.push(r);
        }
    }

    PerfResult {
        generated_at: Utc::now().to_rfc3339(),
        scope: only,
        databases,
    }
}

async fn one(cfg: &AppConfig, d: &DatabaseEntry) -> DbPerf {
    let sw = Instant::now();
    let mut out = DbPerf {
        name: d.name.clone(),
        label: d.label.clone(),
        duration_ms: 0,
        error: None,
        server_version: String::new(),
        pg_major: 0,
        pg_eol_note: None,
        current_database: d.database.clone(),
        extensions: Panel::fail("nao coletado"),
        tables: Panel::fail("nao coletado"),
        indexes: Panel::fail("nao coletado"),
        index_suggestions: Panel::fail("nao coletado"),
        active_progress: Panel::fail("nao coletado"),
        totals: PerfTotals::default(),
        verdict: PerfVerdict::default(),
    };

    let client = match db::connect_for(d, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => {
            out.error = Some(e.clone());
            out.verdict = PerfVerdict {
                level: "unknown".into(),
                headline: e,
                box_label: "ERRO".into(),
            };
            out.duration_ms = sw.elapsed().as_millis() as u64;
            return out;
        }
    };

    // Versao e database atual
    if let Ok(Some(row)) = db::query_one_map(
        &client,
        "SELECT current_setting('server_version') AS ver,
                current_setting('server_version_num')::int AS vnum,
                current_database() AS db",
        &[],
    )
    .await
    {
        out.server_version = get_str(&row, "ver").unwrap_or("").to_string();
        let vnum = get_i64(&row, "vnum").unwrap_or(0) as i32;
        out.pg_major = vnum / 10000;
        if let Some(dbn) = get_str(&row, "db") {
            out.current_database = dbn.to_string();
        }
        if out.pg_major > 0 && out.pg_major < MIN_SUPPORTED_PG_MAJOR {
            out.pg_eol_note = Some(format!(
                "PostgreSQL {} fora da janela de suporte oficial (suportados: 15–19 segundo endoflife.date/postgresql).",
                out.pg_major
            ));
        }
    }

    // Extensoes (pg_stat_statements, pgstattuple, hypopg)
    let exts = fetch_extensions(&client).await;
    let has_pgss = exts.iter().any(|e| e.name == "pg_stat_statements" && e.installed);
    let has_hypopg = exts.iter().any(|e| e.name == "hypopg" && e.installed);
    out.totals.extensions_missing = exts.iter().filter(|e| !e.installed).count();
    out.extensions = Panel::ok(exts);

    // Progresso ativo (VACUUM e CREATE INDEX)
    out.active_progress = fetch_active_progress(&client).await;

    // Tabelas / Bloat
    let table_res = fetch_table_bloat(&client).await;
    let table_map: HashMap<String, &TableBloatRow>;
    let tables_vec = match table_res {
        Ok(v) => v,
        Err(e) => {
            out.tables = Panel::fail(e);
            Vec::new()
        }
    };
    if !tables_vec.is_empty() || !out.tables.unavailable {
        out.totals.bloated_tables = tables_vec.iter().filter(|t| t.bloat_level != "ok").count();
        out.totals.analyze_needed = tables_vec
            .iter()
            .filter(|t| t.recommended_action == "analyze" || t.recommended_action == "vacuum_analyze")
            .count();
        table_map = tables_vec
            .iter()
            .map(|t| (t.qualified.to_lowercase(), t))
            .collect();
        out.tables = Panel::ok(tables_vec.clone());
    } else {
        table_map = HashMap::new();
    }

    // Indices + duplicados/nao utilizados
    let all_indexes = match fetch_all_indexes(&client).await {
        Ok(v) => {
            out.totals.unused_indexes = v.iter().filter(|i| i.unused).count();
            out.totals.duplicate_indexes = v.iter().filter(|i| i.duplicate_of.is_some()).count();
            out.indexes = Panel::ok(v.clone());
            v
        }
        Err(e) => {
            out.indexes = Panel::fail(e);
            Vec::new()
        }
    };

    // Catalogo de colunas reais para validacao das sugestoes
    let catalog = fetch_full_column_catalog(&client).await.unwrap_or_default();

    // Sugestoes de indices baseadas em pg_stat_statements + deduplicacao + hypopg
    if !has_pgss {
        out.index_suggestions = Panel::fail(
            "Extensao pg_stat_statements nao instalada neste database — clique em Instalar no painel Extensoes para habilitar sugestoes justificadas por query.",
        );
    } else {
        match build_index_suggestions(
            &client,
            out.pg_major,
            has_hypopg,
            &catalog,
            &table_map,
            &all_indexes,
        )
        .await
        {
            Ok(sug) => {
                out.totals.index_suggestions = sug.len();
                out.index_suggestions = Panel::ok(sug);
            }
            Err(e) => out.index_suggestions = Panel::fail(e),
        }
    }

    // Veredito geral da aba Performance
    let crit_bloat = out
        .tables
        .data
        .as_ref()
        .map(|ts| ts.iter().filter(|t| t.bloat_level == "crit").count())
        .unwrap_or(0);
    if crit_bloat > 0 {
        out.verdict = PerfVerdict {
            level: "crit".into(),
            headline: format!("{crit_bloat} tabela(s) com bloat elevado"),
            box_label: "Bloat".into(),
        };
    } else if out.totals.index_suggestions > 0 || out.totals.bloated_tables > 0 {
        out.verdict = PerfVerdict {
            level: "warn".into(),
            headline: format!(
                "{} sugestao(oes) de indice · {} tabela(s) para VACUUM/ANALYZE",
                out.totals.index_suggestions, out.totals.bloated_tables
            ),
            box_label: if out.totals.index_suggestions > 0 { "Indices".into() } else { "Bloat".into() },
        };
    } else if out.totals.duplicate_indexes > 0 || out.totals.unused_indexes > 0 {
        out.verdict = PerfVerdict {
            level: "info".into(),
            headline: format!(
                "{} indice(s) duplicado(s) · {} sem uso",
                out.totals.duplicate_indexes, out.totals.unused_indexes
            ),
            box_label: "Revisar".into(),
        };
    } else {
        out.verdict = PerfVerdict::default();
    }

    out.duration_ms = sw.elapsed().as_millis() as u64;
    out
}

async fn fetch_extensions(client: &tokio_postgres::Client) -> Vec<ExtStatus> {
    let is_super: bool = db::query_one_map(
        client,
        "SELECT rolsuper FROM pg_roles WHERE rolname = current_user",
        &[],
    )
    .await
    .ok()
    .flatten()
    .and_then(|r| get_bool(&r, "rolsuper"))
    .unwrap_or(false);

    let sql = r#"
SELECT
  a.name,
  a.default_version,
  e.extversion AS installed_version,
  coalesce(v.trusted, false) AS trusted,
  coalesce(a.comment, '') AS comment
FROM pg_available_extensions a
LEFT JOIN pg_extension e ON e.extname = a.name
LEFT JOIN pg_available_extension_versions v
       ON v.name = a.name AND v.version = a.default_version
WHERE a.name = ANY($1)
ORDER BY a.name
"#;
    let allowed: Vec<&str> = ALLOWED_EXTENSIONS.to_vec();
    let rows = db::query_maps(client, sql, &[&allowed]).await.unwrap_or_default();
    let by_name: HashMap<String, RowMap> = rows
        .into_iter()
        .filter_map(|r| Some((get_str(&r, "name")?.to_string(), r)))
        .collect();

    ALLOWED_EXTENSIONS
        .iter()
        .map(|name| {
            let desc = match *name {
                "pg_stat_statements" => "Historico de queries (obrigatoria para justificar indices)",
                "pgstattuple" => "Medicao real de bloat em tabelas e indices",
                "hypopg" => "Indices hipoteticos em memoria para provar ganho no EXPLAIN",
                _ => "",
            };
            if let Some(r) = by_name.get(*name) {
                let inst_ver = get_str(r, "installed_version").map(|s| s.to_string());
                let trusted = get_bool(r, "trusted").unwrap_or(false);
                ExtStatus {
                    name: (*name).into(),
                    installed: inst_ver.is_some(),
                    available: true,
                    trusted,
                    requires_superuser: !trusted && !is_super,
                    current_user_is_super: is_super,
                    installed_version: inst_ver,
                    default_version: get_str(r, "default_version").map(|s| s.to_string()),
                    description: desc.into(),
                }
            } else {
                ExtStatus {
                    name: (*name).into(),
                    installed: false,
                    available: false,
                    trusted: false,
                    requires_superuser: true,
                    current_user_is_super: is_super,
                    installed_version: None,
                    default_version: None,
                    description: format!("{desc} (pacote nao instalado no servidor)"),
                }
            }
        })
        .collect()
}

async fn fetch_active_progress(client: &tokio_postgres::Client) -> Panel<Vec<RowMap>> {
    // Colunas compativeis com PG 15, 16, 17, 18 e 19
    let sql = r#"
SELECT
  'VACUUM' AS kind,
  p.pid,
  p.datname,
  coalesce(p.relid::regclass::text, '—') AS target,
  p.phase,
  p.heap_blks_scanned AS done,
  p.heap_blks_total AS total,
  extract(epoch FROM now() - a.query_start)::int AS running_s,
  coalesce(a.application_name, '') AS application_name
FROM pg_stat_progress_vacuum p
LEFT JOIN pg_stat_activity a ON a.pid = p.pid
WHERE p.datname = current_database()
UNION ALL
SELECT
  'INDEX' AS kind,
  p.pid,
  p.datname,
  coalesce(p.relid::regclass::text, '—') AS target,
  p.phase,
  coalesce(nullif(p.blocks_done, 0), p.tuples_done) AS done,
  coalesce(nullif(p.blocks_total, 0), p.tuples_total) AS total,
  extract(epoch FROM now() - a.query_start)::int AS running_s,
  coalesce(a.application_name, '') AS application_name
FROM pg_stat_progress_create_index p
LEFT JOIN pg_stat_activity a ON a.pid = p.pid
WHERE p.datname = current_database()
"#;
    match db::query_maps(client, sql, &[]).await {
        Ok(rows) => Panel::ok(rows),
        Err(e) => Panel::fail(e),
    }
}

async fn fetch_table_bloat(client: &tokio_postgres::Client) -> Result<Vec<TableBloatRow>, String> {
    let sql = r#"
SELECT
  s.schemaname,
  s.relname,
  s.n_live_tup::bigint AS n_live_tup,
  s.n_dead_tup::bigint AS n_dead_tup,
  coalesce(round(100.0 * s.n_dead_tup / nullif(s.n_live_tup + s.n_dead_tup, 0), 2), 0)::float8 AS dead_pct,
  pg_table_size(s.relid)::bigint AS table_bytes,
  pg_indexes_size(s.relid)::bigint AS index_bytes,
  pg_total_relation_size(s.relid)::bigint AS total_bytes,
  coalesce(s.seq_scan, 0)::bigint AS seq_scan,
  coalesce(s.seq_tup_read, 0)::bigint AS seq_tup_read,
  coalesce(s.idx_scan, 0)::bigint AS idx_scan,
  s.last_vacuum,
  s.last_autovacuum,
  s.last_analyze,
  s.last_autoanalyze,
  coalesce(s.vacuum_count, 0)::bigint AS vacuum_count,
  coalesce(s.autovacuum_count, 0)::bigint AS autovacuum_count
FROM pg_stat_user_tables s
ORDER BY s.n_dead_tup DESC, pg_total_relation_size(s.relid) DESC
LIMIT 60
"#;
    let rows = db::query_maps(client, sql, &[]).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let schema = get_str(&r, "schemaname").unwrap_or("public").to_string();
            let table = get_str(&r, "relname").unwrap_or("").to_string();
            let dead = get_i64(&r, "n_dead_tup").unwrap_or(0);
            let live = get_i64(&r, "n_live_tup").unwrap_or(0);
            let dead_pct = r
                .get("dead_pct")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let last_an = get_str(&r, "last_analyze")
                .or_else(|| get_str(&r, "last_autoanalyze"))
                .map(|s| s.to_string());
            let (level, action) = if dead >= 50_000 && dead_pct >= 20.0 {
                ("crit", "vacuum_analyze")
            } else if dead >= 10_000 && dead_pct >= 10.0 {
                ("warn", "vacuum_analyze")
            } else if live >= 1_000 && last_an.is_none() {
                ("warn", "analyze")
            } else if dead >= 1_000 && dead_pct >= 5.0 {
                ("warn", "vacuum")
            } else {
                ("ok", "vacuum_analyze")
            };
            TableBloatRow {
                qualified: format!("{schema}.{table}"),
                schema,
                table,
                n_live_tup: live,
                n_dead_tup: dead,
                dead_pct,
                table_bytes: get_i64(&r, "table_bytes").unwrap_or(0),
                index_bytes: get_i64(&r, "index_bytes").unwrap_or(0),
                total_bytes: get_i64(&r, "total_bytes").unwrap_or(0),
                seq_scan: get_i64(&r, "seq_scan").unwrap_or(0),
                seq_tup_read: get_i64(&r, "seq_tup_read").unwrap_or(0),
                idx_scan: get_i64(&r, "idx_scan").unwrap_or(0),
                last_vacuum: get_str(&r, "last_vacuum").map(|s| s.to_string()),
                last_autovacuum: get_str(&r, "last_autovacuum").map(|s| s.to_string()),
                last_analyze: get_str(&r, "last_analyze").map(|s| s.to_string()),
                last_autoanalyze: get_str(&r, "last_autoanalyze").map(|s| s.to_string()),
                vacuum_count: get_i64(&r, "vacuum_count").unwrap_or(0),
                autovacuum_count: get_i64(&r, "autovacuum_count").unwrap_or(0),
                bloat_level: level.into(),
                recommended_action: action.into(),
            }
        })
        .collect())
}

async fn fetch_all_indexes(client: &tokio_postgres::Client) -> Result<Vec<IndexHealthRow>, String> {
    let sql = r#"
SELECT
  ns.nspname AS schemaname,
  tbl.relname AS tablename,
  idx.relname AS indexname,
  am.amname,
  coalesce(st.idx_scan, 0)::bigint AS idx_scan,
  pg_relation_size(idx.oid)::bigint AS size_bytes,
  i.indisprimary AS is_primary,
  i.indisunique AS is_unique,
  i.indisvalid AS is_valid,
  pg_get_indexdef(idx.oid) AS indexdef,
  pg_get_expr(i.indpred, i.indrelid) AS partial_pred,
  array_to_string(
    ARRAY(
      SELECT coalesce(a.attname, 'expr')
      FROM unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, ord)
      LEFT JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
      WHERE k.ord <= i.indnkeyatts
      ORDER BY k.ord
    ),
    ','
  ) AS key_cols
FROM pg_index i
JOIN pg_class idx ON idx.oid = i.indexrelid
JOIN pg_class tbl ON tbl.oid = i.indrelid
JOIN pg_namespace ns ON ns.oid = tbl.relnamespace
JOIN pg_am am ON am.oid = idx.relam
LEFT JOIN pg_stat_user_indexes st ON st.indexrelid = i.indexrelid
WHERE ns.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
  AND ns.nspname NOT LIKE 'pg_temp_%'
ORDER BY pg_relation_size(idx.oid) DESC
LIMIT 200
"#;
    let rows = db::query_maps(client, sql, &[]).await?;
    let mut items: Vec<IndexHealthRow> = rows
        .into_iter()
        .map(|r| {
            let cols: Vec<String> = get_str(&r, "key_cols")
                .unwrap_or("")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let is_primary = get_bool(&r, "is_primary").unwrap_or(false);
            let is_unique = get_bool(&r, "is_unique").unwrap_or(false);
            let idx_scan = get_i64(&r, "idx_scan").unwrap_or(0);
            let size_bytes = get_i64(&r, "size_bytes").unwrap_or(0);
            IndexHealthRow {
                schema: get_str(&r, "schemaname").unwrap_or("public").to_string(),
                table: get_str(&r, "tablename").unwrap_or("").to_string(),
                index_name: get_str(&r, "indexname").unwrap_or("").to_string(),
                amname: get_str(&r, "amname").unwrap_or("btree").to_string(),
                idx_scan,
                size_bytes,
                is_primary,
                is_unique,
                is_valid: get_bool(&r, "is_valid").unwrap_or(true),
                columns: cols,
                partial_pred: get_str(&r, "partial_pred").map(|s| s.to_string()),
                indexdef: get_str(&r, "indexdef").unwrap_or("").to_string(),
                unused: !is_primary && !is_unique && idx_scan == 0 && size_bytes >= 65_536,
                duplicate_of: None,
            }
        })
        .collect();

    // Detecta indices redundantes/prefixo coberto na mesma tabela
    let snapshot = items.clone();
    for item in &mut items {
        if item.is_primary || item.columns.is_empty() || item.columns.iter().any(|c| c == "expr") {
            continue;
        }
        for other in &snapshot {
            if other.schema == item.schema
                && other.table == item.table
                && other.index_name != item.index_name
                && other.amname == item.amname
                && other.partial_pred == item.partial_pred
                && other.is_valid
                && !other.columns.is_empty()
                && other.columns.len() >= item.columns.len()
                && other.columns[..item.columns.len()] == item.columns[..]
            {
                // Se forem exatamente iguais, prioriza manter PK/UNIQUE ou menor nome/maior scan
                if other.columns.len() == item.columns.len() {
                    if item.is_unique && !other.is_unique {
                        continue;
                    }
                    if item.is_unique == other.is_unique
                        && (item.idx_scan > other.idx_scan
                            || (item.idx_scan == other.idx_scan && item.index_name < other.index_name))
                    {
                        continue;
                    }
                }
                item.duplicate_of = Some(other.index_name.clone());
                break;
            }
        }
    }

    Ok(items)
}

async fn fetch_indexes_for_table(
    client: &tokio_postgres::Client,
    schema: &str,
    table: &str,
) -> Result<Vec<IndexHealthRow>, String> {
    let all = fetch_all_indexes(client).await?;
    Ok(all
        .into_iter()
        .filter(|i| i.schema == schema && i.table == table)
        .collect())
}

async fn fetch_table_columns(
    client: &tokio_postgres::Client,
    schema: &str,
    table: &str,
) -> Result<HashSet<String>, String> {
    let sql = r#"
SELECT a.attname
FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND c.relname = $2
  AND a.attnum > 0 AND NOT a.attisdropped
"#;
    let rows = db::query_maps(client, sql, &[&schema, &table]).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| get_str(&r, "attname").map(|s| s.to_string()))
        .collect())
}

async fn fetch_full_column_catalog(
    client: &tokio_postgres::Client,
) -> Result<HashMap<String, HashSet<String>>, String> {
    let sql = r#"
SELECT n.nspname AS schemaname, c.relname AS tablename, a.attname
FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p')
  AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
  AND n.nspname NOT LIKE 'pg_temp_%'
  AND a.attnum > 0 AND NOT a.attisdropped
"#;
    let rows = db::query_maps(client, sql, &[]).await?;
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for r in rows {
        if let (Some(sc), Some(tb), Some(col)) = (
            get_str(&r, "schemaname"),
            get_str(&r, "tablename"),
            get_str(&r, "attname"),
        ) {
            map.entry(format!("{}.{}", sc.to_lowercase(), tb.to_lowercase()))
                .or_default()
                .insert(col.to_string());
        }
    }
    Ok(map)
}

// ───────────────────── Sugestao de indices + Dedup + HypoPG ─────────────────────

#[derive(Debug, Clone)]
struct QueryRow {
    queryid: String,
    calls: i64,
    total_ms: i64,
    mean_ms: f64,
    shared_blks_read: i64,
    query_full: String,
    query_clean: String,
}

async fn build_index_suggestions(
    client: &tokio_postgres::Client,
    pg_major: i32,
    has_hypopg: bool,
    catalog: &HashMap<String, HashSet<String>>,
    table_map: &HashMap<String, &TableBloatRow>,
    all_indexes: &[IndexHealthRow],
) -> Result<Vec<IndexSuggestion>, String> {
    let sql = r#"
SELECT
  s.queryid::text AS queryid,
  s.calls::bigint AS calls,
  round(s.total_exec_time::numeric, 0)::bigint AS total_ms,
  round(s.mean_exec_time::numeric, 2)::float8 AS mean_ms,
  s.shared_blks_read::bigint AS shared_blks_read,
  left(s.query, 50000) AS query_full,
  left(regexp_replace(regexp_replace(s.query, '/\*.*?\*/', ' ', 'g'), '\s+', ' ', 'g'), 220) AS query_clean
FROM pg_stat_statements s
WHERE s.dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
  AND s.calls >= 1
  AND s.query ~* '^\s*(select|update|delete|with)\b'
  AND s.query !~* '\b(pg_catalog|pg_stat_|pg_class|pg_attribute|pg_index|information_schema|hypopg_|pgstattuple)\b'
ORDER BY s.total_exec_time DESC, s.shared_blks_read DESC
LIMIT 40
"#;
    let rows = db::query_maps(client, sql, &[]).await?;
    let queries: Vec<QueryRow> = rows
        .into_iter()
        .filter_map(|r| {
            Some(QueryRow {
                queryid: get_str(&r, "queryid")?.to_string(),
                calls: get_i64(&r, "calls").unwrap_or(0),
                total_ms: get_i64(&r, "total_ms").unwrap_or(0),
                mean_ms: r.get("mean_ms").and_then(Value::as_f64).unwrap_or(0.0),
                shared_blks_read: get_i64(&r, "shared_blks_read").unwrap_or(0),
                query_full: get_str(&r, "query_full")?.to_string(),
                query_clean: get_str(&r, "query_clean").unwrap_or("").to_string(),
            })
        })
        .collect();

    // Agrupa indices existentes por tabela
    let mut idx_by_table: HashMap<String, Vec<IndexHealthRow>> = HashMap::new();
    for idx in all_indexes {
        idx_by_table
            .entry(format!("{}.{}", idx.schema.to_lowercase(), idx.table.to_lowercase()))
            .or_default()
            .push(idx.clone());
    }

    // Deduplicacao entre queries: guarda melhor evidencia para cada (schema, table, cols)
    let mut seen_candidates: HashMap<String, (String, String, Vec<String>, QueryRow)> = HashMap::new();

    for q in &queries {
        let extracted = extract_candidates(&q.query_full, catalog);
        for (schema, table, cols) in extracted {
            if cols.is_empty() {
                continue;
            }
            let tbl_key = format!("{}.{}", schema.to_lowercase(), table.to_lowercase());
            let existing = idx_by_table.get(&tbl_key).map(Vec::as_slice).unwrap_or(&[]);
            // Nao sugere se ja existe indice similar/cobridor do prefixo!
            if find_covering_index(existing, &cols, "btree").is_some() {
                continue;
            }
            // Ignora tabelas minusculas sem atividade de seq_scan relevante
            if let Some(t) = table_map.get(&tbl_key) {
                if t.table_bytes < 65_536 && t.seq_tup_read < 10_000 {
                    continue;
                }
            }
            let cand_key = format!("{tbl_key}:{}", cols.join(","));
            let replace = match seen_candidates.get(&cand_key) {
                None => true,
                Some((_, _, _, prev)) => q.total_ms > prev.total_ms,
            };
            if replace {
                seen_candidates.insert(cand_key, (schema, table, cols, q.clone()));
            }
        }
    }

    let mut suggestions = Vec::new();
    let mut sorted_cands: Vec<_> = seen_candidates.into_values().collect();
    sorted_cands.sort_by(|a, b| b.3.total_ms.cmp(&a.3.total_ms));
    sorted_cands.truncate(20);

    for (schema, table, cols, q) in sorted_cands {
        let tbl_key = format!("{}.{}", schema.to_lowercase(), table.to_lowercase());
        let existing = idx_by_table.get(&tbl_key).map(Vec::as_slice).unwrap_or(&[]);
        let existing_defs: Vec<String> = existing.iter().map(|i| i.indexdef.clone()).collect();
        let t_info = table_map.get(&tbl_key).copied();
        let idx_name = make_index_name(&table, &cols, "btree");
        let ddl = build_create_index_ddl(&schema, &table, &idx_name, &cols, "btree");

        let mut hypopg_tested = false;
        let mut hypopg_used = false;
        let mut cost_before = None;
        let mut cost_after = None;
        let mut cost_reduction_pct = None;
        let mut plan_before = None;
        let mut plan_after = None;
        let mut reason = format!(
            "Query {} ({} calls, {} ms total) filtra/ordena por ({}) sem indice cobridor.",
            q.queryid,
            q.calls,
            q.total_ms,
            cols.join(", ")
        );
        let mut confidence = "media".to_string();

        if has_hypopg {
            let hypo_ddl = format!(
                "CREATE INDEX ON {}.{} USING btree ({})",
                quote_ident(&schema),
                quote_ident(&table),
                cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
            );
            if let Ok(res) = run_hypopg_check(client, pg_major, &hypo_ddl, &q.query_full).await {
                hypopg_tested = true;
                hypopg_used = res.used;
                cost_before = Some(res.cost_before);
                cost_after = Some(res.cost_after);
                plan_before = res.plan_before;
                plan_after = res.plan_after;
                if res.cost_before > 0.0 {
                    let red = ((res.cost_before - res.cost_after) / res.cost_before) * 100.0;
                    cost_reduction_pct = Some((red * 10.0).round() / 10.0);
                }
                if !hypopg_used || cost_reduction_pct.unwrap_or(0.0) < 5.0 {
                    // Regra anti-spam: hypopg provou que o planner NAO escolheu o indice
                    // ou o ganho e desprezivel — descarta!
                    continue;
                }
                confidence = if cost_reduction_pct.unwrap_or(0.0) >= 40.0 {
                    "alta".into()
                } else {
                    "media".into()
                };
                reason = format!(
                    "Provado com hypopg: custo caiu de {:.1} para {:.1} (-{:.1}%).",
                    res.cost_before,
                    res.cost_after,
                    cost_reduction_pct.unwrap_or(0.0)
                );
            }
        }

        let dedup_note = if existing.is_empty() {
            "Nenhum indice existente nesta tabela.".into()
        } else {
            format!(
                "Validado contra {} indice(s) existente(s): nenhum cobre o prefixo ({}).",
                existing.len(),
                cols.join(", ")
            )
        };

        suggestions.push(IndexSuggestion {
            id: format!("{schema}.{table}:{}", cols.join("_")),
            schema,
            table,
            suggested_name: idx_name,
            columns: cols,
            index_type: "btree".into(),
            ddl,
            queryid: q.queryid,
            query: q.query_clean,
            query_full: q.query_full,
            query_calls: q.calls,
            query_total_ms: q.total_ms,
            query_mean_ms: q.mean_ms,
            query_shared_blks_read: q.shared_blks_read,
            table_seq_scans: t_info.map(|t| t.seq_scan).unwrap_or(0),
            table_seq_tup_read: t_info.map(|t| t.seq_tup_read).unwrap_or(0),
            table_size_bytes: t_info.map(|t| t.table_bytes).unwrap_or(0),
            existing_indexes: existing_defs,
            dedup_note,
            hypopg_available: has_hypopg,
            hypopg_tested,
            hypopg_used,
            cost_before,
            cost_after,
            cost_reduction_pct,
            plan_before,
            plan_after,
            reason,
            confidence,
        });
    }

    suggestions.sort_by(|a, b| {
        b.hypopg_used
            .cmp(&a.hypopg_used)
            .then_with(|| b.query_total_ms.cmp(&a.query_total_ms))
    });
    suggestions.truncate(15);
    Ok(suggestions)
}

fn find_covering_index<'a>(
    existing: &'a [IndexHealthRow],
    cols: &[String],
    amname: &str,
) -> Option<&'a IndexHealthRow> {
    existing.iter().find(|idx| {
        idx.is_valid
            && idx.amname.eq_ignore_ascii_case(amname)
            && idx.partial_pred.is_none()
            && idx.columns.len() >= cols.len()
            && idx.columns[..cols.len()]
                .iter()
                .zip(cols.iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

/// Extrai candidatos `(schema, table, [col1, col2, ...])` validados contra o catalogo real.
fn extract_candidates(
    query: &str,
    catalog: &HashMap<String, HashSet<String>>,
) -> Vec<(String, String, Vec<String>)> {
    // Limpa comentarios SQL e strings literais para nao casar palavras falsas
    let clean = strip_comments_and_literals(query);
    let low = clean.to_lowercase();

    // 1. Mapeia tabelas e aliases em FROM / JOIN / UPDATE / DELETE FROM
    let mut tables: Vec<(String, String, Option<String>)> = Vec::new(); // (schema, table, alias)
    let tokens: Vec<&str> = low
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '"'))
        .filter(|t| !t.is_empty())
        .collect();

    let stop_words = [
        "where", "on", "set", "join", "inner", "left", "right", "full", "cross", "order",
        "group", "limit", "offset", "having", "union", "values", "select", "returning", "as",
        "using", "natural", "lateral", "only",
    ];

    let mut i = 0;
    while i < tokens.len() {
        let kw = tokens[i];
        if (kw == "from" || kw == "join" || kw == "update") && i + 1 < tokens.len() {
            let mut idx = i + 1;
            if tokens[idx] == "only" && idx + 1 < tokens.len() {
                idx += 1;
            }
            let raw_tbl = tokens[idx].trim_matches('"');
            let (schema, tbl) = if let Some((s, t)) = raw_tbl.split_once('.') {
                (s.trim_matches('"'), t.trim_matches('"'))
            } else {
                ("public", raw_tbl)
            };
            let key = format!("{schema}.{tbl}");
            if catalog.contains_key(&key) {
                let mut alias = None;
                if idx + 1 < tokens.len() {
                    let next = tokens[idx + 1].trim_matches('"');
                    if next == "as" && idx + 2 < tokens.len() {
                        let a = tokens[idx + 2].trim_matches('"');
                        if !stop_words.contains(&a) {
                            alias = Some(a.to_string());
                        }
                    } else if !stop_words.contains(&next) {
                        alias = Some(next.to_string());
                    }
                }
                if !tables.iter().any(|(s, t, a)| s == schema && t == tbl && a == &alias) {
                    tables.push((schema.to_string(), tbl.to_string(), alias));
                }
            }
        }
        i += 1;
    }

    if tables.is_empty() {
        return Vec::new();
    }

    // 2. Extrai colunas das clausulas WHERE / ON / ORDER BY
    let mut eq_cols: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rng_cols: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let clauses = extract_filter_clauses(&clean);
    for (kind, snippet) in clauses {
        let snip_low = snippet.to_lowercase();
        let parts = tokenize_comparisons(&snip_low);
        for (ident, is_eq) in parts {
            let resolved = resolve_col(&ident, &tables, catalog);
            if let Some((schema, table, col)) = resolved {
                let key = format!("{schema}.{table}");
                let target = if kind == "where" && is_eq {
                    eq_cols.entry(key).or_default()
                } else {
                    rng_cols.entry(key).or_default()
                };
                if !target.contains(&col) {
                    target.push(col);
                }
            }
        }
    }

    // 3. Monta candidatos: igualdade primeiro, depois faixa/order by (max 3 colunas)
    let mut result = Vec::new();
    for (schema, table, _) in &tables {
        let key = format!("{schema}.{table}");
        let mut cols = Vec::new();
        if let Some(eqs) = eq_cols.get(&key) {
            for c in eqs {
                if cols.len() < 3 && !cols.contains(c) {
                    cols.push(c.clone());
                }
            }
        }
        if let Some(rngs) = rng_cols.get(&key) {
            for c in rngs {
                if cols.len() < 3 && !cols.contains(c) {
                    cols.push(c.clone());
                }
            }
        }
        if !cols.is_empty() {
            result.push((schema.clone(), table.clone(), cols));
        }
    }
    result
}

fn strip_comments_and_literals(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            out.push(' ');
        } else if chars[i] == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(" '' ");
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn extract_filter_clauses(clean: &str) -> Vec<(&'static str, String)> {
    let low = clean.to_lowercase();
    let mut out = Vec::new();
    for (kw, kind) in [(" where ", "where"), (" order by ", "order"), (" on ", "where")] {
        let mut start = 0;
        while let Some(pos) = low[start..].find(kw) {
            let abs = start + pos + kw.len();
            let rest = &low[abs..];
            let mut end = rest.len();
            for terminator in [
                " group by ",
                " order by ",
                " having ",
                " limit ",
                " offset ",
                " union ",
                " returning ",
                " join ",
                " left ",
                " right ",
                " inner ",
                ";",
            ] {
                if kw == " order by " && terminator == " order by " {
                    continue;
                }
                if let Some(tpos) = rest.find(terminator) {
                    if tpos < end {
                        end = tpos;
                    }
                }
            }
            out.push((kind, clean[abs..abs + end].to_string()));
            start = abs;
        }
    }
    out
}

fn tokenize_comparisons(snippet: &str) -> Vec<(String, bool)> {
    let mut res = Vec::new();
    let padded = snippet
        .replace('(', " ")
        .replace(')', " ")
        .replace(',', " , ")
        .replace("<>", " <> ")
        .replace("!=", " != ")
        .replace(">=", " >= ")
        .replace("<=", " <= ")
        .replace('=', " = ")
        .replace('>', " > ")
        .replace('<', " < ");
    let toks: Vec<&str> = padded.split_whitespace().collect();
    for (i, t) in toks.iter().enumerate() {
        let next = toks.get(i + 1).copied().unwrap_or("");
        let cand = t.trim_matches('"');
        if cand.is_empty()
            || !cand
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            || cand.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(true)
        {
            continue;
        }
        if matches!(next, "=" | "in" | "is") {
            res.push((cand.to_string(), true));
        } else if matches!(next, ">" | "<" | ">=" | "<=" | "between" | "like" | "ilike" | "asc" | "desc" | "," | "") {
            res.push((cand.to_string(), false));
        }
    }
    res
}

fn resolve_col(
    ident: &str,
    tables: &[(String, String, Option<String>)],
    catalog: &HashMap<String, HashSet<String>>,
) -> Option<(String, String, String)> {
    if let Some((prefix, col)) = ident.split_once('.') {
        for (sc, tb, al) in tables {
            if al.as_deref() == Some(prefix) || tb == prefix {
                let key = format!("{sc}.{tb}");
                if catalog.get(&key).map(|cs| cs.contains(col)).unwrap_or(false) {
                    return Some((sc.clone(), tb.clone(), col.to_string()));
                }
            }
        }
        None
    } else {
        let mut matched: Option<(String, String, String)> = None;
        for (sc, tb, _) in tables {
            let key = format!("{sc}.{tb}");
            if catalog.get(&key).map(|cs| cs.contains(ident)).unwrap_or(false) {
                if matched.is_some() {
                    // Coluna ambigua entre duas tabelas sem alias
                    return None;
                }
                matched = Some((sc.clone(), tb.clone(), ident.to_string()));
            }
        }
        matched
    }
}

struct HypopgCheckResult {
    used: bool,
    cost_before: f64,
    cost_after: f64,
    plan_before: Option<String>,
    plan_after: Option<String>,
}

async fn run_hypopg_check(
    client: &tokio_postgres::Client,
    pg_major: i32,
    hypo_create_ddl: &str,
    raw_query: &str,
) -> Result<HypopgCheckResult, String> {
    // Limpa qualquer indice hipotetico residual antes de comecar
    let _ = client.execute("SELECT hypopg_reset()", &[]).await;

    let has_params = raw_query.contains("$1");
    let explain_sql = if has_params {
        if pg_major >= 16 {
            format!("EXPLAIN (FORMAT JSON, GENERIC_PLAN) {raw_query}")
        } else {
            return Err("EXPLAIN GENERIC_PLAN disponivel apenas no PostgreSQL 16+".into());
        }
    } else {
        format!("EXPLAIN (FORMAT JSON) {raw_query}")
    };

    let before_json = explain_json(client, &explain_sql).await?;
    let (cost_before, plan_before) = summarize_plan(&before_json);

    let row = client
        .query_one("SELECT indexname FROM hypopg_create_index($1)", &[&hypo_create_ddl])
        .await
        .map_err(|e| db::format_pg_err(&e))?;
    let hypo_name: String = row.get(0);

    let after_res = explain_json(client, &explain_sql).await;
    let _ = client.execute("SELECT hypopg_reset()", &[]).await;

    let after_json = after_res?;
    let (cost_after, plan_after) = summarize_plan(&after_json);
    let used = plan_uses_index(&after_json, &hypo_name);

    Ok(HypopgCheckResult {
        used,
        cost_before,
        cost_after,
        plan_before,
        plan_after,
    })
}

async fn explain_json(client: &tokio_postgres::Client, sql: &str) -> Result<Value, String> {
    let row = client
        .query_one(sql, &[])
        .await
        .map_err(|e| db::format_pg_err(&e))?;
    row.try_get::<_, Value>(0).map_err(|e| e.to_string())
}

fn summarize_plan(explain_val: &Value) -> (f64, Option<String>) {
    let plan = explain_val
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|o| o.get("Plan"));
    let Some(p) = plan else {
        return (0.0, None);
    };
    let cost = p.get("Total Cost").and_then(Value::as_f64).unwrap_or(0.0);
    let mut scans = Vec::new();
    collect_scan_nodes(p, &mut scans);
    let summary = if scans.is_empty() {
        p.get("Node Type").and_then(Value::as_str).map(|s| s.to_string())
    } else {
        Some(scans.into_iter().take(3).collect::<Vec<_>>().join(" · "))
    };
    (cost, summary)
}

fn collect_scan_nodes(node: &Value, out: &mut Vec<String>) {
    let ntype = node.get("Node Type").and_then(Value::as_str).unwrap_or("");
    if ntype.contains("Scan") {
        let rel = node.get("Relation Name").and_then(Value::as_str).unwrap_or("");
        let idx = node.get("Index Name").and_then(Value::as_str);
        if let Some(ix) = idx {
            out.push(format!("{ntype} ({ix})"));
        } else if !rel.is_empty() {
            out.push(format!("{ntype} ({rel})"));
        } else {
            out.push(ntype.to_string());
        }
    }
    if let Some(children) = node.get("Plans").and_then(Value::as_array) {
        for ch in children {
            collect_scan_nodes(ch, out);
        }
    }
}

fn plan_uses_index(node: &Value, target_idx: &str) -> bool {
    if let Some(arr) = node.as_array() {
        return arr.iter().any(|x| plan_uses_index(x, target_idx));
    }
    if let Some(obj) = node.as_object() {
        if let Some(ix) = obj.get("Index Name").and_then(Value::as_str) {
            if ix == target_idx {
                return true;
            }
        }
        if let Some(p) = obj.get("Plan") {
            if plan_uses_index(p, target_idx) {
                return true;
            }
        }
        if let Some(children) = obj.get("Plans") {
            if plan_uses_index(children, target_idx) {
                return true;
            }
        }
    }
    false
}

// ───────────────────── Acoes diretas (extensoes, bloat, drop, hypopg) ─────────────────────

pub async fn install_extension(
    cfg: &AppConfig,
    operator: &str,
    database: &str,
    extension: &str,
    admin_user: Option<&str>,
    admin_password: Option<&str>,
) -> (u16, Value) {
    let ext = extension.trim().to_lowercase();
    if !ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return (
            400,
            json!({ "ok": false, "error": format!("extensao '{extension}' fora da allowlist suportada.") }),
        );
    }
    let Some(db_cfg) = cfg.find_db(database).filter(|d| d.enabled) else {
        return (404, json!({ "ok": false, "error": format!("banco '{database}' nao configurado.") }));
    };

    // Permite credencial administrativa efemera (ex.: postgres) apenas para esta acao,
    // sem gravar senha em disco nem em log.
    let used_admin = admin_user.map(|u| !u.trim().is_empty()).unwrap_or(false)
        && admin_password.map(|p| !p.is_empty()).unwrap_or(false);

    let client = if used_admin {
        let au = admin_user.unwrap().trim();
        let ap = admin_password.unwrap();
        match db::connect_raw(
            db_cfg,
            &cfg.server,
            au,
            ap,
            false,
            15000,
            &format!("pg_reaper/ext_admin:{}", db_cfg.name),
        )
        .await
        {
            Ok(c) => c,
            Err(e) => {
                return (
                    401,
                    json!({
                        "ok": false,
                        "needsSuperuser": false,
                        "error": format!("Falha ao conectar como '{au}': {e}")
                    }),
                )
            }
        }
    } else {
        match db::connect_for(db_cfg, &cfg.server, ConnKind::Write).await {
            Ok(c) => c,
            Err(e) => return (500, json!({ "ok": false, "error": e })),
        }
    };

    let ddl = format!("CREATE EXTENSION IF NOT EXISTS {};", quote_ident(&ext));
    match client.batch_execute(&ddl).await {
        Ok(_) => {
            // Quando instalada como superuser, ja concede pg_stat_scan_tables para a role do app
            // conseguir executar pgstattuple_approx/pgstatindex sem precisar de superuser depois.
            let mut grant_note = String::new();
            if used_admin && ext == "pgstattuple" && !db_cfg.ro_user.is_empty() {
                let grant_sql = format!("GRANT pg_stat_scan_tables TO {};", quote_ident(&db_cfg.ro_user));
                if client.batch_execute(&grant_sql).await.is_ok() {
                    grant_note = format!(" Permissao pg_stat_scan_tables concedida para '{}'.", db_cfg.ro_user);
                }
            }
            let msg = format!("Extensao '{ext}' instalada/verificada em {}.{grant_note}", db_cfg.label);
            audit_perf(cfg, operator, &db_cfg.name, "install_extension", &ext, &ddl, None, None, true, &msg);
            (200, json!({ "ok": true, "extension": ext, "message": msg }))
        }
        Err(e) => {
            let err = db::format_pg_err(&e);
            let needs_super = err.contains("42501") || err.to_lowercase().contains("permission denied");
            let hint = if needs_super {
                format!(
                    " A extensao '{ext}' exige superuser para CREATE EXTENSION. Use 'Instalar como superuser' com a senha do postgres (nao sera salva)."
                )
            } else if err.contains("25006") || err.to_lowercase().contains("read-only") {
                " A sessao ainda esta read-only. Verifique default_transaction_read_only da role.".into()
            } else if err.contains("shared_preload_libraries") {
                " Configure shared_preload_libraries = 'pg_stat_statements' no postgresql.conf e reinicie o PostgreSQL.".into()
            } else if err.contains("0A000") || err.to_lowercase().contains("could not open extension") {
                " O pacote da extensao precisa estar instalado no sistema operacional do servidor PostgreSQL.".into()
            } else {
                String::new()
            };
            let full = format!("{err}{hint}");
            audit_perf(cfg, operator, &db_cfg.name, "install_extension", &ext, &ddl, None, None, false, &full);
            (
                if needs_super { 403 } else { 500 },
                json!({
                    "ok": false,
                    "needsSuperuser": needs_super && !used_admin,
                    "error": full,
                    "ddl": ddl,
                }),
            )
        }
    }
}

pub async fn measure_table_bloat(
    cfg: &AppConfig,
    database: &str,
    schema: &str,
    table: &str,
) -> (u16, Value) {
    let Some(db_cfg) = cfg.find_db(database).filter(|d| d.enabled) else {
        return (404, json!({ "ok": false, "error": format!("banco '{database}' nao configurado.") }));
    };
    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };

    let sql = "SELECT * FROM pgstattuple_approx(format('%I.%I', $1::text, $2::text)::regclass)";
    match db::query_one_map(&client, sql, &[&schema, &table]).await {
        Ok(Some(row)) => {
            let dead_bytes = get_i64(&row, "dead_tuple_len").unwrap_or(0);
            let free_bytes = get_i64(&row, "approx_free_space").unwrap_or(0);
            let table_len = get_i64(&row, "table_len").unwrap_or(0);
            let dead_pct = row.get("dead_tuple_percent").and_then(Value::as_f64).unwrap_or(0.0);
            let free_pct = row.get("approx_free_percent").and_then(Value::as_f64).unwrap_or(0.0);
            let scanned_pct = row.get("scanned_percent").and_then(Value::as_f64).unwrap_or(0.0);
            (
                200,
                json!({
                    "ok": true,
                    "schema": schema,
                    "table": table,
                    "tableLen": table_len,
                    "deadBytes": dead_bytes,
                    "freeBytes": free_bytes,
                    "reclaimableBytes": dead_bytes + free_bytes,
                    "deadPct": dead_pct,
                    "freePct": free_pct,
                    "scannedPct": scanned_pct,
                }),
            )
        }
        Ok(None) => (404, json!({ "ok": false, "error": "tabela nao encontrada." })),
        Err(e) => (500, json!({ "ok": false, "error": e })),
    }
}

pub async fn measure_index_bloat(
    cfg: &AppConfig,
    database: &str,
    schema: &str,
    index_name: &str,
) -> (u16, Value) {
    let Some(db_cfg) = cfg.find_db(database).filter(|d| d.enabled) else {
        return (404, json!({ "ok": false, "error": format!("banco '{database}' nao configurado.") }));
    };
    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };

    let sql = "SELECT * FROM pgstatindex(format('%I.%I', $1::text, $2::text)::regclass)";
    match db::query_one_map(&client, sql, &[&schema, &index_name]).await {
        Ok(Some(row)) => (
            200,
            json!({
                "ok": true,
                "schema": schema,
                "indexName": index_name,
                "indexSize": get_i64(&row, "index_size").unwrap_or(0),
                "leafPages": get_i64(&row, "leaf_pages").unwrap_or(0),
                "emptyPages": get_i64(&row, "empty_pages").unwrap_or(0),
                "deletedPages": get_i64(&row, "deleted_pages").unwrap_or(0),
                "avgLeafDensity": row.get("avg_leaf_density").and_then(Value::as_f64).unwrap_or(0.0),
                "leafFragmentation": row.get("leaf_fragmentation").and_then(Value::as_f64).unwrap_or(0.0),
            }),
        ),
        Ok(None) => (404, json!({ "ok": false, "error": "indice nao encontrado." })),
        Err(e) => (500, json!({ "ok": false, "error": e })),
    }
}

pub async fn drop_unused_index(
    cfg: &AppConfig,
    operator: &str,
    req: DropIndexRequest,
) -> (u16, Value) {
    let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled) else {
        return (404, json!({ "ok": false, "error": format!("banco '{}' nao configurado.", req.database) }));
    };
    if !db_cfg.perf_enabled {
        return (403, json!({ "ok": false, "error": "modulo Performance desabilitado." }));
    }
    if req.confirm_text.trim() != req.index_name.trim() {
        return (
            400,
            json!({
                "ok": false,
                "error": format!("digite exatamente '{}' para confirmar o DROP INDEX CONCURRENTLY.", req.index_name)
            }),
        );
    }

    let ro = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };
    let info = db::query_one_map(
        &ro,
        "SELECT i.indisprimary, i.indisunique
         FROM pg_index i
         JOIN pg_class idx ON idx.oid = i.indexrelid
         JOIN pg_namespace ns ON ns.oid = idx.relnamespace
         WHERE ns.nspname = $1 AND idx.relname = $2",
        &[&req.schema, &req.index_name],
    )
    .await;
    let Some(row) = info.ok().flatten() else {
        return (404, json!({ "ok": false, "error": "indice nao encontrado." }));
    };
    if get_bool(&row, "indisprimary").unwrap_or(false) || get_bool(&row, "indisunique").unwrap_or(false) {
        return (
            403,
            json!({ "ok": false, "error": "recusado: nao e permitido remover indice PRIMARY KEY ou UNIQUE por aqui." }),
        );
    }

    let client = match db::connect_maint(db_cfg, &cfg.server, 0, 5000, "pg_reaper/drop_idx").await {
        Ok(c) => c,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };
    let ddl = format!(
        "DROP INDEX CONCURRENTLY IF EXISTS {}.{};",
        quote_ident(&req.schema),
        quote_ident(&req.index_name)
    );
    let target = format!("{}.{}", req.schema, req.index_name);
    match client.batch_execute(&ddl).await {
        Ok(_) => {
            let msg = format!("Indice '{target}' removido com sucesso (CONCURRENTLY).");
            audit_perf(cfg, operator, &db_cfg.name, "drop_index", &target, &ddl, None, None, true, &msg);
            (200, json!({ "ok": true, "message": msg }))
        }
        Err(e) => {
            let err = db::format_pg_err(&e);
            audit_perf(cfg, operator, &db_cfg.name, "drop_index", &target, &ddl, None, None, false, &err);
            (500, json!({ "ok": false, "error": err }))
        }
    }
}

pub async fn test_hypopg_custom(cfg: &AppConfig, req: HypopgTestRequest) -> (u16, Value) {
    let Some(db_cfg) = cfg.find_db(&req.database).filter(|d| d.enabled) else {
        return (404, json!({ "ok": false, "error": "banco nao configurado." }));
    };
    let idx_type = req.index_type.trim().to_lowercase();
    if !ALLOWED_INDEX_TYPES.contains(&idx_type.as_str()) {
        return (400, json!({ "ok": false, "error": "tipo de indice invalido." }));
    }
    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => return (500, json!({ "ok": false, "error": e })),
    };
    let vnum: i32 = client
        .query_one("SELECT current_setting('server_version_num')::int", &[])
        .await
        .map(|r| r.get(0))
        .unwrap_or(160000);
    let real_cols = fetch_table_columns(&client, &req.schema, &req.table)
        .await
        .unwrap_or_default();
    if real_cols.is_empty() {
        return (404, json!({ "ok": false, "error": "tabela nao encontrada." }));
    }
    let cols: Vec<String> = req.columns.into_iter().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect();
    if cols.is_empty() || cols.iter().any(|c| !real_cols.contains(c)) {
        return (400, json!({ "ok": false, "error": "uma ou mais colunas nao existem na tabela." }));
    }
    let existing = fetch_indexes_for_table(&client, &req.schema, &req.table)
        .await
        .unwrap_or_default();
    let covered_by = find_covering_index(&existing, &cols, &idx_type).map(|i| i.index_name.clone());

    let hypo_ddl = format!(
        "CREATE INDEX ON {}.{} USING {} ({})",
        quote_ident(&req.schema),
        quote_ident(&req.table),
        idx_type,
        cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
    );
    match run_hypopg_check(&client, vnum / 10000, &hypo_ddl, &req.query).await {
        Ok(r) => {
            let red = if r.cost_before > 0.0 {
                (((r.cost_before - r.cost_after) / r.cost_before) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let idx_name = make_index_name(&req.table, &cols, &idx_type);
            let ddl = build_create_index_ddl(&req.schema, &req.table, &idx_name, &cols, &idx_type);
            (
                200,
                json!({
                    "ok": true,
                    "used": r.used,
                    "costBefore": r.cost_before,
                    "costAfter": r.cost_after,
                    "costReductionPct": red,
                    "planBefore": r.plan_before,
                    "planAfter": r.plan_after,
                    "coveredBy": covered_by,
                    "ddl": ddl,
                }),
            )
        }
        Err(e) => (500, json!({ "ok": false, "error": e })),
    }
}

// ───────────────────────────── Utilitarios ─────────────────────────────

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn sanitize_index_name(raw: &str) -> String {
    let mut s: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if s.len() > 63 {
        s.truncate(63);
    }
    s
}

fn make_index_name(table: &str, cols: &[String], am: &str) -> String {
    let suffix = if am == "btree" { "" } else { &format!("_{am}") };
    sanitize_index_name(&format!("idx_{table}_{}{suffix}", cols.join("_")))
}

fn build_create_index_ddl(
    schema: &str,
    table: &str,
    idx_name: &str,
    cols: &[String],
    am: &str,
) -> String {
    let cols_sql = cols
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS {} ON {}.{} USING {am} ({cols_sql});",
        quote_ident(idx_name),
        quote_ident(schema),
        quote_ident(table)
    )
}

fn audit_perf(
    cfg: &AppConfig,
    operator: &str,
    database: &str,
    action: &str,
    target: &str,
    ddl: &str,
    queryid: Option<&str>,
    query: Option<&str>,
    ok: bool,
    message: &str,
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
    let query_snippet = query.map(|q| {
        if q.len() > 500 {
            let end = q.char_indices().map(|(i, _)| i).take_while(|&i| i <= 500).last().unwrap_or(0);
            format!("{}...", &q[..end])
        } else {
            q.to_string()
        }
    });
    let entry = json!({
        "at": Utc::now().to_rfc3339(),
        "action": action,
        "pg_user": operator,
        "os_user": os_user,
        "database": database,
        "target": target,
        "ddl": ddl,
        "queryid": queryid,
        "query": query_snippet,
        "ok": ok,
        "message": message,
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(secrets::audit_log_path()) {
        let _ = writeln!(f, "{entry}");
    }
}
