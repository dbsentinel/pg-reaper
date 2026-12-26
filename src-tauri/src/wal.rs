use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{RwLock, Semaphore};
use uuid::Uuid;

use crate::config::{AppConfig, DatabaseEntry};
use crate::db::{self, get_bool, get_i64, get_str, ConnKind, Panel, RowMap};
use crate::sql;

pub fn parse_lsn(lsn: Option<&str>) -> Option<u64> {
    let raw = lsn?.trim();
    let (hi_s, lo_s) = raw.split_once('/')?;
    let hi = u64::from_str_radix(hi_s, 16).ok()?;
    let lo = u64::from_str_radix(lo_s, 16).ok()?;
    Some((hi << 32) | lo)
}

pub fn diff_lsn(a: Option<&str>, b: Option<&str>) -> Option<i64> {
    let pa = parse_lsn(a)?;
    let pb = parse_lsn(b)?;
    Some(pb as i64 - pa as i64)
}

pub fn fmt_bytes(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes.unsigned_abs() as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let sign = if bytes < 0 { "-" } else { "" };
    if (v - v.round()).abs() < 0.005 {
        format!("{sign}{:.0} {}", v, UNITS[i])
    } else {
        format!("{sign}{:.2} {}", v, UNITS[i])
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalResult {
    pub generated_at: String,
    pub scope: Option<String>,
    pub databases: Vec<DbWal>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbWal {
    pub name: String,
    pub label: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<WalOverview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replication: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wal_stats: Option<Panel<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archiver: Option<Panel<RowMap>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepared_xacts: Option<Panel<Vec<RowMap>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xmin_holders: Option<Panel<Vec<RowMap>>>,
    pub totals: WalTotals,
    pub verdict: WalVerdict,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalOverview {
    pub current_lsn: Option<String>,
    pub in_recovery: bool,
    pub server_version: String,
    pub wal_files: Option<i64>,
    pub wal_bytes: Option<i64>,
    pub oldest_wal_mtime: Option<String>,
    pub newest_wal_mtime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wal_dir_note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalTotals {
    pub max_retained_bytes: i64,
    pub sum_retained_bytes: i64,
    pub worst_slot: Option<String>,
    pub slot_count: i64,
    pub inactive_slot_count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalFinding {
    pub level: String,
    pub title: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalVerdict {
    pub level: String,
    pub headline: String,
    pub findings: Vec<WalFinding>,
}

impl Default for WalVerdict {
    fn default() -> Self {
        Self {
            level: "ok".into(),
            headline: "WAL sem sinal de retencao anormal".into(),
            findings: vec![],
        }
    }
}

pub async fn run_wal(cfg: &AppConfig, only: Option<String>) -> WalResult {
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

    WalResult {
        generated_at: Utc::now().to_rfc3339(),
        scope: only,
        databases: results,
    }
}

async fn one(cfg: &AppConfig, d: &DatabaseEntry) -> DbWal {
    let sw = Instant::now();
    let mut wal = DbWal {
        name: d.name.clone(),
        label: d.label.clone(),
        duration_ms: 0,
        error: None,
        overview: None,
        slots: None,
        replication: None,
        wal_stats: None,
        archiver: None,
        settings: None,
        prepared_xacts: None,
        xmin_holders: None,
        totals: WalTotals::default(),
        verdict: WalVerdict::default(),
    };

    let client = match db::connect_for(d, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => {
            wal.error = Some(e.clone());
            wal.verdict = WalVerdict {
                level: "unknown".into(),
                headline: e,
                findings: vec![],
            };
            wal.duration_ms = sw.elapsed().as_millis() as u64;
            return wal;
        }
    };

    let lsn_probe_sql = sql::for_role(sql::CURRENT_LSN, false);
    let mut lsn_row = db::query_one_map(&client, &lsn_probe_sql, &[])
        .await
        .ok()
        .flatten();
    let in_recovery = lsn_row
        .as_ref()
        .and_then(|r| get_bool(r, "in_recovery"))
        .unwrap_or(false);
    if in_recovery {
        let standby_sql = sql::for_role(sql::CURRENT_LSN, true);
        if let Ok(r) = db::query_one_map(&client, &standby_sql, &[]).await {
            lsn_row = r;
        }
    }

    let mut wal_dir_note = None;
    let ov_sql = sql::for_role(sql::WAL_OVERVIEW, in_recovery);
    let ov = match db::query_one_map(&client, &ov_sql, &[]).await {
        Ok(r) => r,
        Err(e) => {
            wal_dir_note = Some(format!(
                "pg_ls_waldir() indisponivel ({e}) — tamanho de pg_wal em disco nao medido. Confira se a role tem pg_monitor."
            ));
            let fb_sql = sql::for_role(sql::WAL_OVERVIEW_NO_DIR, in_recovery);
            db::query_one_map(&client, &fb_sql, &[])
                .await
                .ok()
                .flatten()
        }
    };

    wal.overview = Some(WalOverview {
        current_lsn: ov
            .as_ref()
            .and_then(|r| get_str(r, "current_lsn"))
            .or_else(|| lsn_row.as_ref().and_then(|r| get_str(r, "current_lsn")))
            .map(|s| s.to_string()),
        in_recovery,
        server_version: ov
            .as_ref()
            .and_then(|r| get_str(r, "server_version"))
            .unwrap_or("")
            .to_string(),
        wal_files: ov.as_ref().and_then(|r| get_i64(r, "wal_files")),
        wal_bytes: ov.as_ref().and_then(|r| get_i64(r, "wal_bytes")),
        oldest_wal_mtime: ov
            .as_ref()
            .and_then(|r| get_str(r, "oldest_wal_mtime"))
            .map(|s| s.to_string()),
        newest_wal_mtime: ov
            .as_ref()
            .and_then(|r| get_str(r, "newest_wal_mtime"))
            .map(|s| s.to_string()),
        wal_dir_note,
    });

    let slots_sql = sql::for_role(sql::REPLICATION_SLOTS, in_recovery);
    wal.slots = Some(match db::query_maps(&client, &slots_sql, &[]).await {
        Ok(r) => Panel::ok(r),
        Err(e) => Panel::fail(e),
    });

    let repl_sql = sql::for_role(sql::REPLICATION, in_recovery);
    wal.replication = Some(match db::query_maps(&client, &repl_sql, &[]).await {
        Ok(r) => Panel::ok(r),
        Err(e) => Panel::fail(e),
    });

    wal.archiver = Some(match db::query_one_map(&client, sql::ARCHIVER, &[]).await {
        Ok(r) => Panel::ok(r.unwrap_or_default()),
        Err(e) => Panel::fail(e),
    });

    wal.settings = Some(match db::query_maps(&client, sql::WAL_SETTINGS, &[]).await {
        Ok(r) => Panel::ok(r),
        Err(e) => Panel::fail(e),
    });

    wal.prepared_xacts = Some(
        match db::query_maps(&client, sql::PREPARED_XACTS, &[]).await {
            Ok(r) => Panel::ok(r),
            Err(e) => Panel::fail(e),
        },
    );

    wal.xmin_holders = Some(match db::query_maps(&client, sql::XMIN_HOLDERS, &[]).await {
        Ok(r) => Panel::ok(r),
        Err(e) => Panel::fail(e),
    });

    wal.wal_stats = Some(match db::query_one_map(&client, sql::WAL_STATS, &[]).await {
        Ok(r) => {
            let parsed = r
                .as_ref()
                .and_then(|m| get_str(m, "stats"))
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            Panel::ok(parsed)
        }
        Err(e) => Panel::fail(e),
    });

    wal.totals = build_totals(wal.slots.as_ref().and_then(|p| p.data.as_deref()));
    wal.verdict = judge(cfg, &wal);
    wal.duration_ms = sw.elapsed().as_millis() as u64;
    wal
}

fn build_totals(slots: Option<&[RowMap]>) -> WalTotals {
    let mut t = WalTotals::default();
    let Some(slots) = slots else { return t };
    if slots.is_empty() {
        return t;
    }
    t.slot_count = slots.len() as i64;
    t.inactive_slot_count = slots
        .iter()
        .filter(|r| get_bool(r, "active") == Some(false))
        .count() as i64;
    t.sum_retained_bytes = slots
        .iter()
        .map(|r| get_i64(r, "retained_bytes").unwrap_or(0))
        .sum();
    if let Some(worst) = slots
        .iter()
        .max_by_key(|r| get_i64(r, "retained_bytes").unwrap_or(0))
    {
        t.max_retained_bytes = get_i64(worst, "retained_bytes").unwrap_or(0);
        t.worst_slot = get_str(worst, "slot_name").map(|s| s.to_string());
    }
    t
}

fn judge(cfg: &AppConfig, w: &DbWal) -> WalVerdict {
    let t = &cfg.thresholds.wal;
    let mut f = Vec::new();
    let empty_rows: Vec<RowMap> = Vec::new();
    let slots = w
        .slots
        .as_ref()
        .and_then(|p| p.data.as_ref())
        .unwrap_or(&empty_rows);

    for s in slots {
        let name = get_str(s, "slot_name").unwrap_or("?");
        let active = get_bool(s, "active").unwrap_or(false);
        let retained = get_i64(s, "retained_bytes").unwrap_or(0);
        let status = get_str(s, "wal_status").unwrap_or("");
        let app = get_str(s, "consumer_app");
        let drop_sql = format!(
            "-- confirme com o time dono do consumidor ANTES de dropar\nSELECT pg_drop_replication_slot('{name}');"
        );

        if status.eq_ignore_ascii_case("lost") {
            f.push(WalFinding {
                level: "crit".into(),
                title: format!("slot '{name}': wal_status = lost"),
                detail: "O WAL que este slot precisava ja foi descartado. O slot esta inutilizavel — o consumidor vai precisar de um novo snapshot inicial.".into(),
                fix: Some(drop_sql.clone()),
            });
        } else if status.eq_ignore_ascii_case("unreserved") {
            f.push(WalFinding {
                level: "crit".into(),
                title: format!("slot '{name}': wal_status = unreserved"),
                detail: format!(
                    "Passou de max_slot_wal_keep_size e esta a um checkpoint de virar 'lost'. Retendo {}. Consumidor: {}.",
                    fmt_bytes(retained),
                    app.unwrap_or("(nenhum)")
                ),
                fix: Some(format!("-- fazer o consumidor drenar AGORA, ou aceitar a perda e dropar o slot:\n{drop_sql}")),
            });
        }

        if !active && retained > 0 {
            f.push(WalFinding {
                level: if retained >= t.slot_retained_warn_bytes { "crit" } else { "warn" }.into(),
                title: format!("slot '{name}' INATIVO retendo {}", fmt_bytes(retained)),
                detail: "Nenhum consumidor conectado, mas o slot continua segurando WAL e bloqueando VACUUM via catalog_xmin.".into(),
                fix: Some(format!("-- reativar o consumidor e o caminho preferido; se o slot for orfao:\n{drop_sql}")),
            });
        } else if active && retained >= t.slot_retained_crit_bytes {
            f.push(WalFinding {
                level: "crit".into(),
                title: format!("slot '{name}' ativo retendo {}", fmt_bytes(retained)),
                detail: format!("Consumidor: {}. Slot conectado nao prova avanco — rode a sonda para medir confirmed_flush_lsn.", app.unwrap_or("?")),
                fix: None,
            });
        } else if active && retained >= t.slot_retained_warn_bytes {
            f.push(WalFinding {
                level: "warn".into(),
                title: format!("slot '{name}' ativo retendo {}", fmt_bytes(retained)),
                detail: format!("Consumidor: {}. Rode a sonda para confirmar se esta drenando.", app.unwrap_or("?")),
                fix: None,
            });
        }

        if let Some(catalog_age) = get_i64(s, "catalog_xmin_age") {
            if catalog_age >= t.xmin_age_warn {
                f.push(WalFinding {
                    level: "warn".into(),
                    title: format!("slot '{name}' segura catalog_xmin ha {catalog_age} transacoes"),
                    detail: "Enquanto esse xmin nao avanca, o VACUUM nao consegue limpar tuplas mortas na instancia.".into(),
                    fix: None,
                });
            }
        }
    }

    let settings = w
        .settings
        .as_ref()
        .and_then(|p| p.data.as_ref())
        .unwrap_or(&empty_rows);
    let keep_max = settings
        .iter()
        .find(|r| get_str(r, "name") == Some("max_slot_wal_keep_size"))
        .and_then(|r| get_str(r, "setting"));
    if !slots.is_empty() && keep_max == Some("-1") {
        f.push(WalFinding {
            level: "warn".into(),
            title: "max_slot_wal_keep_size = -1 (sem teto)".into(),
            detail: format!(
                "Existem {} slot(s) e nenhum limite de WAL retido por slot. Um consumidor travado pode encher o disco.",
                slots.len()
            ),
            fix: Some("-- exemplo: definir limite de 100 GiB\nALTER SYSTEM SET max_slot_wal_keep_size = '100GB';\nSELECT pg_reload_conf();".into()),
        });
    }

    if let Some(arch) = w.archiver.as_ref().and_then(|p| p.data.as_ref()) {
        let failed = get_i64(arch, "failed_count").unwrap_or(0);
        let last_fail = get_str(arch, "last_failed_time");
        let last_ok = get_str(arch, "last_archived_time");
        if failed > 0 && last_fail.is_some() && (last_ok.is_none() || last_fail > last_ok) {
            f.push(WalFinding {
                level: "crit".into(),
                title: format!("archiver falhando ({failed} falhas, ultima em {})", last_fail.unwrap_or("?")),
                detail: format!("O PG nao recicla segmentos antes de arquivar. Ultimo arquivamento OK: {}.", last_ok.unwrap_or("nunca")),
                fix: Some("SELECT * FROM pg_stat_archiver;".into()),
            });
        }
    }

    if let Some(xacts) = w.prepared_xacts.as_ref().and_then(|p| p.data.as_ref()) {
        for p in xacts {
            let age = get_i64(p, "prepared_age_s").unwrap_or(0);
            if age < t.prepared_xact_warn_seconds {
                continue;
            }
            let gid = get_str(p, "gid").unwrap_or("?");
            f.push(WalFinding {
                level: "warn".into(),
                title: format!("transacao preparada '{gid}' aberta ha {}h", age / 3600),
                detail: format!(
                    "Banco {}, dono {}, idade de xid {}.",
                    get_str(p, "database").unwrap_or("?"),
                    get_str(p, "owner").unwrap_or("?"),
                    get_i64(p, "xid_age").unwrap_or(0)
                ),
                fix: Some(format!("ROLLBACK PREPARED '{gid}';  -- confirme com o dono da aplicacao")),
            });
        }
    }

    if let Some(top_xmin) = w
        .xmin_holders
        .as_ref()
        .and_then(|p| p.data.as_ref())
        .and_then(|v| v.first())
    {
        let age = get_i64(top_xmin, "xmin_age").unwrap_or(0);
        if age >= t.xmin_age_warn {
            let pid = get_i64(top_xmin, "pid").unwrap_or(0);
            f.push(WalFinding {
                level: "warn".into(),
                title: format!("pid {pid} segura xmin ha {age} transacoes"),
                detail: format!(
                    "{} / {}, estado {}, tx aberta ha {}s.",
                    get_str(top_xmin, "application_name").unwrap_or("?"),
                    get_str(top_xmin, "usename").unwrap_or("?"),
                    get_str(top_xmin, "state").unwrap_or("?"),
                    get_i64(top_xmin, "xact_age_s").unwrap_or(0)
                ),
                fix: Some(format!("SELECT pg_terminate_backend({pid});  -- ou matar pela aba Triagem")),
            });
        }
    }

    if let Some(reps) = w.replication.as_ref().and_then(|p| p.data.as_ref()) {
        for r in reps {
            let lag = get_i64(r, "total_lag_bytes").unwrap_or(0);
            if lag < t.replication_lag_warn_bytes {
                continue;
            }
            f.push(WalFinding {
                level: "warn".into(),
                title: format!(
                    "replicacao '{}' com {} de atraso",
                    get_str(r, "application_name").unwrap_or("?"),
                    fmt_bytes(lag)
                ),
                detail: format!(
                    "pid {}, estado {}, cliente {}.",
                    get_i64(r, "pid").unwrap_or(0),
                    get_str(r, "state").unwrap_or("?"),
                    get_str(r, "client").unwrap_or("?")
                ),
                fix: None,
            });
        }
    }

    let wal_bytes = w.overview.as_ref().and_then(|o| o.wal_bytes).unwrap_or(0);
    let wal_files = w.overview.as_ref().and_then(|o| o.wal_files).unwrap_or(0);
    if wal_bytes >= t.wal_dir_crit_bytes {
        f.push(WalFinding {
            level: "crit".into(),
            title: format!("pg_wal com {} em disco", fmt_bytes(wal_bytes)),
            detail: format!("{wal_files} segmentos. Acima do critico ({}).", fmt_bytes(t.wal_dir_crit_bytes)),
            fix: None,
        });
    } else if wal_bytes >= t.wal_dir_warn_bytes {
        f.push(WalFinding {
            level: "warn".into(),
            title: format!("pg_wal com {} em disco", fmt_bytes(wal_bytes)),
            detail: format!("{wal_files} segmentos. Acima do alerta ({}).", fmt_bytes(t.wal_dir_warn_bytes)),
            fix: None,
        });
    }

    let level = if f.iter().any(|x| x.level == "crit") {
        "crit"
    } else if f.iter().any(|x| x.level == "warn") {
        "warn"
    } else {
        "ok"
    };

    let headline = match level {
        "crit" => f.iter().find(|x| x.level == "crit").unwrap().title.clone(),
        "warn" => f.iter().find(|x| x.level == "warn").unwrap().title.clone(),
        _ => {
            if slots.is_empty() {
                "sem replication slots — WAL so depende de checkpoint e archiver".to_string()
            } else {
                format!(
                    "{} slot(s) saudavel(is), pior retencao {}",
                    slots.len(),
                    fmt_bytes(w.totals.max_retained_bytes)
                )
            }
        }
    };

    WalVerdict {
        level: level.into(),
        headline,
        findings: f,
    }
}

// ───────────────────────── sonda de slot ─────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRequest {
    pub database: String,
    pub samples: Option<usize>,
    pub interval_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSample {
    pub at: String,
    pub current_lsn: Option<String>,
    pub restart_lsn: Option<String>,
    pub confirmed_flush_lsn: Option<String>,
    pub retained_bytes: Option<i64>,
    pub active: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSlotResult {
    pub slot_name: String,
    pub slot_type: String,
    pub active_at_start: bool,
    pub active_at_end: bool,
    pub samples: Vec<ProbeSample>,
    pub flush_advanced_bytes: Option<i64>,
    pub restart_advanced_bytes: Option<i64>,
    pub retained_delta_bytes: Option<i64>,
    pub verdict: String,
    pub explain: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeJob {
    pub id: String,
    pub database: String,
    pub samples: usize,
    pub interval_seconds: u64,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub progress: usize,
    pub error: Option<String>,
    pub slots: Vec<ProbeSlotResult>,
    pub wal_generated_bytes: Option<i64>,
    pub wal_rate_bytes_per_sec: Option<f64>,
    pub elapsed_seconds: Option<f64>,
    pub headline: Option<String>,
    pub insight: Option<String>,
}

pub struct ProbeManager {
    pub jobs: RwLock<HashMap<String, ProbeJob>>,
    slots: Arc<Semaphore>,
}

impl Default for ProbeManager {
    fn default() -> Self {
        Self {
            jobs: RwLock::new(HashMap::new()),
            slots: Arc::new(Semaphore::new(4)),
        }
    }
}

impl ProbeManager {
    pub async fn start(
        self: &Arc<Self>,
        cfg: AppConfig,
        req: ProbeRequest,
    ) -> Result<ProbeJob, String> {
        let db_cfg = cfg
            .find_db(&req.database)
            .filter(|d| d.enabled)
            .cloned()
            .ok_or_else(|| format!("banco '{}' desconhecido ou desabilitado.", req.database))?;

        let samples = req
            .samples
            .unwrap_or(cfg.probe.default_samples)
            .clamp(2, cfg.probe.max_samples);
        let interval = req
            .interval_seconds
            .unwrap_or(cfg.probe.default_interval_seconds)
            .clamp(1, cfg.probe.max_interval_seconds);

        let id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let job = ProbeJob {
            id: id.clone(),
            database: db_cfg.name.clone(),
            samples,
            interval_seconds: interval,
            status: "running".into(),
            started_at: Utc::now().to_rfc3339(),
            finished_at: None,
            progress: 0,
            error: None,
            slots: vec![],
            wal_generated_bytes: None,
            wal_rate_bytes_per_sec: None,
            elapsed_seconds: None,
            headline: None,
            insight: None,
        };

        self.jobs.write().await.insert(id.clone(), job.clone());

        let mgr = Arc::clone(self);
        let sem = Arc::clone(&self.slots);
        tokio::spawn(async move {
            let _permit = sem.acquire_owned().await;
            mgr.run_job(id, cfg, db_cfg, samples, interval).await;
        });

        Ok(job)
    }

    pub async fn get(&self, id: &str) -> Option<ProbeJob> {
        self.jobs.read().await.get(id).cloned()
    }

    async fn run_job(
        &self,
        id: String,
        cfg: AppConfig,
        db_cfg: DatabaseEntry,
        samples: usize,
        interval: u64,
    ) {
        let sw = Instant::now();
        let mut series: BTreeMap<String, (String, Vec<ProbeSample>)> = BTreeMap::new();
        let mut lsn_series: Vec<(DateTime<Utc>, Option<String>)> = Vec::new();

        for i in 0..samples {
            let client = match db::connect_for(&db_cfg, &cfg.server, ConnKind::Ro).await {
                Ok(c) => c,
                Err(e) => {
                    self.mark_error(&id, e).await;
                    return;
                }
            };

            let lsn_sql = sql::for_role(sql::CURRENT_LSN, false);
            let mut lsn_row = db::query_one_map(&client, &lsn_sql, &[])
                .await
                .ok()
                .flatten();
            let in_recovery = lsn_row
                .as_ref()
                .and_then(|r| get_bool(r, "in_recovery"))
                .unwrap_or(false);
            if in_recovery {
                let s_sql = sql::for_role(sql::CURRENT_LSN, true);
                lsn_row = db::query_one_map(&client, &s_sql, &[]).await.ok().flatten();
            }

            let now = Utc::now();
            let cur_lsn = lsn_row
                .as_ref()
                .and_then(|r| get_str(r, "current_lsn"))
                .map(|s| s.to_string());
            lsn_series.push((now, cur_lsn.clone()));

            let sample_sql = sql::for_role(sql::WAL_PROBE_SAMPLE, in_recovery);
            let rows = match db::query_maps(&client, &sample_sql, &[]).await {
                Ok(r) => r,
                Err(e) => {
                    self.mark_error(&id, e).await;
                    return;
                }
            };

            for r in rows {
                let slot_name = get_str(&r, "slot_name").unwrap_or("?").to_string();
                let slot_type = get_str(&r, "slot_type").unwrap_or("").to_string();
                let entry = series.entry(slot_name).or_insert((slot_type, Vec::new()));
                entry.1.push(ProbeSample {
                    at: now.to_rfc3339(),
                    current_lsn: cur_lsn.clone(),
                    restart_lsn: get_str(&r, "restart_lsn").map(|s| s.to_string()),
                    confirmed_flush_lsn: get_str(&r, "confirmed_flush_lsn").map(|s| s.to_string()),
                    retained_bytes: get_i64(&r, "retained_bytes"),
                    active: get_bool(&r, "active"),
                });
            }

            let partial_slots = summarize(&series, sw.elapsed().as_secs_f64());
            if let Some(j) = self.jobs.write().await.get_mut(&id) {
                j.progress = i + 1;
                j.slots = partial_slots;
            }

            if i < samples - 1 {
                tokio::time::sleep(Duration::from_secs(interval)).await;
            }
        }

        let elapsed = sw.elapsed().as_secs_f64();
        let final_slots = summarize(&series, elapsed);
        let mut wal_gen = None;
        let mut wal_rate = None;
        if lsn_series.len() >= 2 {
            let (t0, l0) = lsn_series.first().unwrap();
            let (t1, l1) = lsn_series.last().unwrap();
            wal_gen = diff_lsn(l0.as_deref(), l1.as_deref());
            let secs = (*t1 - *t0).num_milliseconds() as f64 / 1000.0;
            if secs > 0.0 {
                if let Some(g) = wal_gen {
                    wal_rate = Some((g as f64 / secs * 10.0).round() / 10.0);
                }
            }
        }

        let headline = build_headline(&final_slots, wal_rate);
        let insight = build_insight(&final_slots, wal_gen);

        if let Some(j) = self.jobs.write().await.get_mut(&id) {
            j.slots = final_slots;
            j.elapsed_seconds = Some((elapsed * 10.0).round() / 10.0);
            j.wal_generated_bytes = wal_gen;
            j.wal_rate_bytes_per_sec = wal_rate;
            j.headline = Some(headline);
            j.insight = insight;
            j.status = "done".into();
            j.finished_at = Some(Utc::now().to_rfc3339());
        }
    }

    async fn mark_error(&self, id: &str, err: String) {
        if let Some(j) = self.jobs.write().await.get_mut(id) {
            j.status = "error".into();
            j.error = Some(err);
            j.finished_at = Some(Utc::now().to_rfc3339());
        }
    }
}

fn summarize(series: &BTreeMap<String, (String, Vec<ProbeSample>)>, window_s: f64) -> Vec<ProbeSlotResult> {
    let mut out = Vec::new();
    for (name, (slot_type, list)) in series {
        let Some(first) = list.first() else { continue };
        let Some(last) = list.last() else { continue };
        let flush_adv = diff_lsn(first.confirmed_flush_lsn.as_deref(), last.confirmed_flush_lsn.as_deref());
        let restart_adv = diff_lsn(first.restart_lsn.as_deref(), last.restart_lsn.as_deref());
        let retained_delta = match (first.retained_bytes, last.retained_bytes) {
            (Some(a), Some(b)) => Some(b - a),
            _ => None,
        };
        let advance = flush_adv.or(restart_adv);
        let restart = restart_adv.unwrap_or(0);
        let active_end = last.active.unwrap_or(false);

        let (verdict, explain) = if list.len() < 2 {
            ("measuring", format!("medindo — {} de 2 amostras minimas.", list.len()))
        } else if !active_end {
            ("inactive", "Slot sem consumidor conectado durante a janela. O WAL retido so cresce.".into())
        } else if advance.unwrap_or(0) == 0 && restart == 0 {
            ("stuck", format!("Conectado, mas 0 byte de avanco em {} amostras (janela de {window_s:.0}s). Pode estar ancorado por falta de escrita no database ou travado.", list.len()))
        } else if restart == 0 {
            ("partial", format!("Confirmou {} de flush, mas restart_lsn nao andou — WAL antigo continua retido.", fmt_bytes(advance.unwrap_or(0))))
        } else {
            ("advancing", format!("Avancou {} de restart_lsn na janela. Slot drenando normalmente.", fmt_bytes(restart)))
        };

        out.push(ProbeSlotResult {
            slot_name: name.clone(),
            slot_type: slot_type.clone(),
            active_at_start: first.active.unwrap_or(false),
            active_at_end: active_end,
            samples: list.clone(),
            flush_advanced_bytes: flush_adv,
            restart_advanced_bytes: restart_adv,
            retained_delta_bytes: retained_delta,
            verdict: verdict.into(),
            explain,
        });
    }
    out
}

fn build_headline(slots: &[ProbeSlotResult], wal_rate: Option<f64>) -> String {
    let rate = wal_rate
        .filter(|r| *r > 0.0)
        .map(|r| format!(" · WAL gerado {}/s", fmt_bytes(r as i64)))
        .unwrap_or_default();

    let mut bad: Vec<&ProbeSlotResult> = slots
        .iter()
        .filter(|s| matches!(s.verdict.as_str(), "stuck" | "inactive" | "partial"))
        .collect();
    bad.sort_by_key(|s| std::cmp::Reverse(s.samples.last().and_then(|x| x.retained_bytes).unwrap_or(0)));

    if bad.is_empty() {
        return if slots.is_empty() {
            format!("nenhum replication slot na instancia{rate}")
        } else {
            format!("todos os {} slot(s) avancaram na janela{rate}", slots.len())
        };
    }

    let named = bad
        .iter()
        .take(3)
        .map(|s| s.slot_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let rest = if bad.len() > 3 {
        format!(" +{}", bad.len() - 3)
    } else {
        String::new()
    };
    format!("{} de {} slot(s) sem avanco — piores: {named}{rest}{rate}", bad.len(), slots.len())
}

fn build_insight(slots: &[ProbeSlotResult], wal_gen: Option<i64>) -> Option<String> {
    let stuck: Vec<&ProbeSlotResult> = slots.iter().filter(|s| s.verdict == "stuck").collect();
    let generated = wal_gen.filter(|g| *g > 0)?;
    if stuck.len() < 2 {
        return None;
    }
    let tolerance = ((generated as f64) * 0.15).max(1024.0 * 1024.0);
    let parked = stuck
        .iter()
        .filter(|s| s.retained_delta_bytes.map(|d| (d - generated).abs() as f64 <= tolerance).unwrap_or(false))
        .count();
    if parked < stuck.len() {
        return None;
    }
    Some(format!(
        "Os {} slots sem avanco tiveram o WAL retido crescendo exatamente o que a instancia gerou ({}). Assinatura de slot ANCORADO: considere habilitar heartbeat.interval.ms no connector.",
        stuck.len(),
        fmt_bytes(generated)
    ))
}
