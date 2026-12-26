use std::sync::Arc;
use std::time::Instant;

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;
use tokio::sync::RwLock;

use crate::auth::{self, AuthStore, Session};
use crate::config::{AppConfig, DatabaseEntry, SslMode};
use crate::db::{self, get_i64, get_str, ConnKind};
use crate::kill::{self, KillRequest};
use crate::perf::{self, CreateIndexRequest, DropIndexRequest, HypopgTestRequest, PerfJobManager, VacuumRequest};
use crate::secrets;
use crate::slot_drop::{self, DropSlotRequest};
use crate::snapshot;
use crate::sql;
use crate::wal::{self, ProbeManager, ProbeRequest};

pub struct AppState {
    pub config: RwLock<AppConfig>,
    pub auth: RwLock<AuthStore>,
    pub probes: Arc<ProbeManager>,
    pub perf_jobs: Arc<PerfJobManager>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            config: RwLock::new(AppConfig::load()),
            auth: RwLock::new(AuthStore::default()),
            probes: Arc::new(ProbeManager::default()),
            perf_jobs: Arc::new(PerfJobManager::default()),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CmdResponse {
    pub status: u16,
    pub body: Value,
}

impl CmdResponse {
    fn ok(body: impl Serialize) -> Self {
        Self {
            status: 200,
            body: serde_json::to_value(body).unwrap_or(Value::Null),
        }
    }
    fn status(status: u16, body: impl Serialize) -> Self {
        Self {
            status,
            body: serde_json::to_value(body).unwrap_or(Value::Null),
        }
    }
}

async fn require_session(state: &AppState) -> Result<Session, CmdResponse> {
    let cfg = state.config.read().await.clone();
    let mut auth = state.auth.write().await;
    auth.active_user(&cfg).ok_or_else(|| {
        CmdResponse::status(401, json!({ "error": "sessao ausente ou expirada", "login": true }))
    })
}

#[tauri::command]
pub async fn get_session(state: State<'_, AppState>) -> Result<CmdResponse, String> {
    let cfg = state.config.read().await.clone();
    let target_label = cfg
        .find_db(&cfg.auth.database)
        .map(|d| d.label.clone())
        .unwrap_or_else(|| cfg.auth.database.clone());
    let mut auth = state.auth.write().await;
    let sess = auth.active_user(&cfg);
    Ok(CmdResponse::ok(match sess {
        Some(s) => json!({
            "authenticated": true,
            "user": s.user,
            "expiresAt": s.expires_at,
            "authTarget": target_label,
            "requireLogin": cfg.auth.require_login,
            "hasDatabases": !cfg.databases.is_empty(),
        }),
        None => json!({
            "authenticated": false,
            "user": null,
            "expiresAt": null,
            "authTarget": target_label,
            "requireLogin": cfg.auth.require_login,
            "hasDatabases": !cfg.databases.is_empty(),
        }),
    }))
}

#[tauri::command]
pub async fn login(
    user: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let u = user.trim().to_string();
    if u.is_empty() || password.is_empty() {
        return Ok(CmdResponse::status(400, json!({ "message": "Informe usuario e senha." })));
    }
    let cfg = state.config.read().await.clone();
    if let Some(mins) = state.auth.read().await.check_lockout(&u) {
        return Ok(CmdResponse::status(
            429,
            json!({ "message": format!("Usuario bloqueado temporariamente. Tente em {mins} min.") }),
        ));
    }

    match auth::verify_pg_login(&cfg, &u, &password).await {
        Ok((actual, label)) => {
            let expires_utc = Utc::now() + Duration::hours(cfg.auth.session_hours.max(1));
            let s = Session {
                user: actual.clone(),
                auth_database: label,
                expires_at: expires_utc.to_rfc3339(),
                expires_utc,
                last_seen_utc: Utc::now(),
            };
            let mut auth_store = state.auth.write().await;
            auth_store.clear_lockout(&u);
            auth_store.current = Some(s.clone());
            Ok(CmdResponse::ok(json!({
                "user": actual,
                "expiresAt": s.expires_at,
                "message": format!("Autenticado como {}.", s.user),
            })))
        }
        Err((status, msg)) => {
            if status == 401 {
                let mut auth_store = state.auth.write().await;
                auth_store.record_fail(&u, cfg.auth.max_failed_attempts, cfg.auth.lockout_minutes);
            }
            Ok(CmdResponse::status(status, json!({ "message": msg })))
        }
    }
}

#[tauri::command]
pub async fn logout(state: State<'_, AppState>) -> Result<CmdResponse, String> {
    state.auth.write().await.logout();
    Ok(CmdResponse::ok(json!({ "message": "sessao encerrada" })))
}

#[tauri::command]
pub async fn get_config(state: State<'_, AppState>) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    let dbs: Vec<Value> = cfg
        .databases
        .iter()
        .filter(|d| d.enabled)
        .map(|d| {
            json!({
                "name": d.name,
                "label": d.label,
                "env": d.env,
                "killEnabled": d.kill_enabled,
                "dropEnabled": d.drop_enabled,
                "perfEnabled": d.perf_enabled,
                "airflowDags": [],
            })
        })
        .collect();

    Ok(CmdResponse::ok(json!({
        "databases": dbs,
        "thresholds": cfg.thresholds,
        "probe": cfg.probe,
        "airflowUrl": "",
        "gcpEnabled": false,
        "maintenancePattern": "",
        "protectedUsers": cfg.protected_users,
        "authTarget": cfg.find_db(&cfg.auth.database).map(|d| d.label.clone()).unwrap_or_default(),
        "user": sess.user,
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

#[tauri::command]
pub async fn get_health(state: State<'_, AppState>) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let targets: Vec<DatabaseEntry> = cfg.databases.into_iter().filter(|d| d.enabled).collect();
    let srv = cfg.server.clone();

    let mut handles = Vec::new();
    for d in targets {
        let srv_c = srv.clone();
        handles.push(tokio::spawn(async move {
            let sw = Instant::now();
            match db::connect_for(&d, &srv_c, ConnKind::Ro).await {
                Ok(client) => match client.query_one("SELECT 1", &[]).await {
                    Ok(_) => json!({
                        "name": d.name,
                        "label": d.label,
                        "ok": true,
                        "ms": sw.elapsed().as_millis() as u64,
                        "error": null,
                        "hint": null,
                    }),
                    Err(e) => {
                        let msg = db::format_pg_err(&e);
                        json!({
                            "name": d.name,
                            "label": d.label,
                            "ok": false,
                            "ms": sw.elapsed().as_millis() as u64,
                            "error": msg,
                            "hint": db::hint_for_error(&msg),
                        })
                    }
                },
                Err(msg) => json!({
                    "name": d.name,
                    "label": d.label,
                    "ok": false,
                    "ms": sw.elapsed().as_millis() as u64,
                    "error": msg,
                    "hint": db::hint_for_error(&msg),
                }),
            }
        }));
    }

    let mut checks = Vec::new();
    let mut all_ok = true;
    for h in handles {
        if let Ok(v) = h.await {
            if v.get("ok").and_then(Value::as_bool) != Some(true) {
                all_ok = false;
            }
            checks.push(v);
        }
    }

    Ok(CmdResponse::ok(json!({ "ok": all_ok, "databases": checks })))
}

#[tauri::command]
pub async fn get_snapshot(
    db: Option<String>,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let res = snapshot::run_snapshot(&cfg, db).await;
    Ok(CmdResponse::ok(res))
}

#[tauri::command]
pub async fn get_query_text(
    db: String,
    query_id: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let Some(db_cfg) = cfg.find_db(&db).filter(|d| d.enabled) else {
        return Ok(CmdResponse::status(404, json!({ "error": format!("banco '{db}' nao configurado.") })));
    };
    let Ok(qid) = query_id.parse::<i64>() else {
        return Ok(CmdResponse::status(400, json!({ "error": format!("query_id invalido: '{query_id}'.") })));
    };

    let client = match db::connect_for(db_cfg, &cfg.server, ConnKind::Ro).await {
        Ok(c) => c,
        Err(e) => return Ok(CmdResponse::status(500, json!({ "error": e }))),
    };

    match db::query_one_map(&client, sql::QUERY_TEXT_BY_QUERY_ID, &[&qid]).await {
        Ok(Some(row)) => {
            let text = get_str(&row, "query_full").unwrap_or("").to_string();
            if text.to_lowercase().starts_with("<insufficient privilege") {
                return Ok(CmdResponse::status(
                    403,
                    json!({ "error": "pg_stat_statements devolveu <insufficient privilege>: a role precisa de pg_read_all_stats." }),
                ));
            }
            Ok(CmdResponse::ok(json!({
                "queryId": get_str(&row, "queryid"),
                "datname": get_str(&row, "datname"),
                "queryFull": text,
                "queryBytes": get_i64(&row, "query_bytes"),
            })))
        }
        Ok(None) => Ok(CmdResponse::status(
            404,
            json!({ "error": "queryid nao esta no pg_stat_statements (ainda em execucao ou expulso)." }),
        )),
        Err(e) => {
            let status = if e.starts_with("42P01") { 501 } else { 500 };
            Ok(CmdResponse::status(status, json!({ "error": e })))
        }
    }
}

#[tauri::command]
pub async fn get_wal(
    db: Option<String>,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let res = wal::run_wal(&cfg, db).await;
    Ok(CmdResponse::ok(res))
}

#[tauri::command]
pub async fn start_wal_probe(
    req: ProbeRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    match state.probes.start(cfg, req).await {
        Ok(job) => Ok(CmdResponse::status(202, job)),
        Err(e) => Ok(CmdResponse::status(404, json!({ "error": e }))),
    }
}

#[tauri::command]
pub async fn get_wal_probe(
    id: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    match state.probes.get(&id).await {
        Some(job) => Ok(CmdResponse::ok(job)),
        None => Ok(CmdResponse::status(404, json!({ "error": format!("sonda '{id}' nao encontrada.") }))),
    }
}

#[tauri::command]
pub async fn kill_session(
    req: KillRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    let res = kill::kill_backend(&cfg, &sess.user, req).await;
    Ok(CmdResponse::status(res.http_status, res))
}

#[tauri::command]
pub async fn drop_replication_slot(
    req: DropSlotRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    let res = slot_drop::drop_slot(&cfg, &sess.user, req).await;
    Ok(CmdResponse::status(res.http_status, res))
}

// ───────────────────── Modulo Performance (Indices, Bloat, VACUUM, Extensoes) ─────────────────────

#[tauri::command]
pub async fn get_perf(
    db: Option<String>,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let res = perf::run_perf(&cfg, db).await;
    Ok(CmdResponse::ok(res))
}

#[tauri::command]
pub async fn install_extension(
    database: String,
    extension: String,
    admin_user: Option<String>,
    admin_password: Option<String>,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    let (status, body) = perf::install_extension(
        &cfg,
        &sess.user,
        &database,
        &extension,
        admin_user.as_deref(),
        admin_password.as_deref(),
    )
    .await;
    Ok(CmdResponse::status(status, body))
}

#[tauri::command]
pub async fn measure_table_bloat(
    database: String,
    schema: String,
    table: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let (status, body) = perf::measure_table_bloat(&cfg, &database, &schema, &table).await;
    Ok(CmdResponse::status(status, body))
}

#[tauri::command]
pub async fn measure_index_bloat(
    database: String,
    schema: String,
    index_name: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let (status, body) = perf::measure_index_bloat(&cfg, &database, &schema, &index_name).await;
    Ok(CmdResponse::status(status, body))
}

#[tauri::command]
pub async fn start_vacuum_job(
    req: VacuumRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    match state.perf_jobs.start_vacuum(cfg, sess.user, req).await {
        Ok(job) => Ok(CmdResponse::status(202, job)),
        Err((status, msg)) => Ok(CmdResponse::status(status, json!({ "ok": false, "error": msg }))),
    }
}

#[tauri::command]
pub async fn start_create_index_job(
    req: CreateIndexRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    match state.perf_jobs.start_create_index(cfg, sess.user, req).await {
        Ok(job) => Ok(CmdResponse::status(202, job)),
        Err((status, msg)) => Ok(CmdResponse::status(status, json!({ "ok": false, "error": msg }))),
    }
}

#[tauri::command]
pub async fn get_perf_job(
    id: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    match state.perf_jobs.get(&id).await {
        Some(job) => Ok(CmdResponse::ok(job)),
        None => Ok(CmdResponse::status(404, json!({ "error": "job nao encontrado." }))),
    }
}

#[tauri::command]
pub async fn list_perf_jobs(
    database: String,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let jobs = state.perf_jobs.list_for_db(&database).await;
    Ok(CmdResponse::ok(json!({ "jobs": jobs })))
}

#[tauri::command]
pub async fn drop_unused_index(
    req: DropIndexRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    let sess = match require_session(&state).await {
        Ok(s) => s,
        Err(r) => return Ok(r),
    };
    let cfg = state.config.read().await.clone();
    let (status, body) = perf::drop_unused_index(&cfg, &sess.user, req).await;
    Ok(CmdResponse::status(status, body))
}

#[tauri::command]
pub async fn test_hypopg_custom(
    req: HypopgTestRequest,
    state: State<'_, AppState>,
) -> Result<CmdResponse, String> {
    if let Err(r) = require_session(&state).await {
        return Ok(r);
    }
    let cfg = state.config.read().await.clone();
    let (status, body) = perf::test_hypopg_custom(&cfg, req).await;
    Ok(CmdResponse::status(status, body))
}

// ───────────────────── Configuracao visual (zero YAML, zero CMD) ─────────────────────

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceInput {
    pub name: String,
    pub label: String,
    pub env: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub ssl_mode: SslMode,
    pub trust_server_cert: bool,
    pub ro_user: String,
    pub ro_password: Option<String>,
    pub kill_enabled: bool,
    pub kill_user: Option<String>,
    pub kill_password: Option<String>,
    pub drop_enabled: bool,
    pub drop_user: Option<String>,
    pub drop_password: Option<String>,
    #[serde(default = "default_true_flag")]
    pub perf_enabled: bool,
}

fn default_true_flag() -> bool {
    true
}

#[tauri::command]
pub async fn get_settings_ui(state: State<'_, AppState>) -> Result<Value, String> {
    let cfg = state.config.read().await.clone();
    let items: Vec<Value> = cfg
        .databases
        .iter()
        .map(|d| {
            json!({
                "name": d.name,
                "label": d.label,
                "env": d.env,
                "enabled": d.enabled,
                "host": d.host,
                "port": d.port,
                "database": d.database,
                "sslMode": d.ssl_mode,
                "trustServerCert": d.trust_server_cert,
                "roUser": d.ro_user,
                "hasRoPassword": d.ro_password().is_some(),
                "killEnabled": d.kill_enabled,
                "killUser": d.kill_user,
                "hasKillPassword": !d.kill_secret_key.is_empty() && secrets::get(&d.kill_secret_key).is_some(),
                "dropEnabled": d.drop_enabled,
                "dropUser": d.drop_user,
                "hasDropPassword": !d.drop_secret_key.is_empty() && secrets::get(&d.drop_secret_key).is_some(),
                "perfEnabled": d.perf_enabled,
            })
        })
        .collect();
    Ok(json!({
        "requireLogin": cfg.auth.require_login,
        "authDatabase": cfg.auth.database,
        "dataDir": secrets::data_dir().to_string_lossy(),
        "auditLog": secrets::audit_log_path().to_string_lossy(),
        "instances": items,
    }))
}

#[tauri::command]
pub async fn save_instance(
    input: InstanceInput,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let slug = input
        .name
        .trim()
        .to_lowercase()
        .replace(' ', "-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect::<String>();
    if slug.is_empty() {
        return Err("Informe um identificador valido (letras, numeros, - ou _).".into());
    }
    if input.host.trim().is_empty() || input.ro_user.trim().is_empty() {
        return Err("Host e usuario read-only sao obrigatorios.".into());
    }

    let mut cfg = state.config.write().await;
    let existing = cfg.databases.iter().find(|d| d.name.eq_ignore_ascii_case(&slug)).cloned();

    let ro_key = format!("PGREAPER_RO_{}", slug.to_uppercase());
    if let Some(pw) = input.ro_password.as_deref().filter(|s| !s.is_empty()) {
        secrets::set(&ro_key, pw)?;
    } else if existing.as_ref().and_then(|d| d.ro_password()).is_none() {
        return Err("Informe a senha read-only (sera salva cifrada no cofre Windows DPAPI).".into());
    }

    let mut kill_key = existing.as_ref().map(|d| d.kill_secret_key.clone()).unwrap_or_default();
    if let Some(pw) = input.kill_password.as_deref().filter(|s| !s.is_empty()) {
        kill_key = format!("PGREAPER_KILL_{}", slug.to_uppercase());
        secrets::set(&kill_key, pw)?;
    }

    let mut drop_key = existing.as_ref().map(|d| d.drop_secret_key.clone()).unwrap_or_default();
    if let Some(pw) = input.drop_password.as_deref().filter(|s| !s.is_empty()) {
        drop_key = format!("PGREAPER_DROP_{}", slug.to_uppercase());
        secrets::set(&drop_key, pw)?;
    }

    let entry = DatabaseEntry {
        name: slug.clone(),
        label: if input.label.trim().is_empty() { slug.clone() } else { input.label.trim().to_string() },
        env: if input.env == "hml" { "hml".into() } else { "prod".into() },
        enabled: true,
        host: input.host.trim().to_string(),
        port: if input.port == 0 { 5432 } else { input.port },
        database: if input.database.trim().is_empty() { "postgres".into() } else { input.database.trim().to_string() },
        ssl_mode: input.ssl_mode,
        trust_server_cert: input.trust_server_cert,
        ro_user: input.ro_user.trim().to_string(),
        ro_secret_key: ro_key,
        kill_enabled: input.kill_enabled,
        kill_user: input.kill_user.unwrap_or_default().trim().to_string(),
        kill_secret_key: kill_key,
        drop_enabled: input.drop_enabled,
        drop_user: input.drop_user.unwrap_or_default().trim().to_string(),
        drop_secret_key: drop_key,
        perf_enabled: input.perf_enabled,
    };

    if let Some(pos) = cfg.databases.iter().position(|d| d.name.eq_ignore_ascii_case(&slug)) {
        cfg.databases[pos] = entry;
    } else {
        cfg.databases.push(entry);
    }
    if cfg.auth.database.is_empty() {
        cfg.auth.database = slug.clone();
    }
    cfg.save()?;

    Ok(json!({ "ok": true, "name": slug }))
}

#[tauri::command]
pub async fn delete_instance(name: String, state: State<'_, AppState>) -> Result<Value, String> {
    let mut cfg = state.config.write().await;
    if let Some(pos) = cfg.databases.iter().position(|d| d.name.eq_ignore_ascii_case(&name)) {
        let removed = cfg.databases.remove(pos);
        let _ = secrets::remove(&removed.effective_ro_secret_key());
        if !removed.kill_secret_key.is_empty() {
            let _ = secrets::remove(&removed.kill_secret_key);
        }
        if !removed.drop_secret_key.is_empty() {
            let _ = secrets::remove(&removed.drop_secret_key);
        }
        if cfg.auth.database.eq_ignore_ascii_case(&name) {
            cfg.auth.database = cfg.databases.first().map(|d| d.name.clone()).unwrap_or_default();
        }
        cfg.save()?;
    }
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn save_auth_settings(
    require_login: bool,
    auth_database: String,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let mut cfg = state.config.write().await;
    cfg.auth.require_login = require_login;
    cfg.auth.database = auth_database;
    cfg.save()?;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn test_instance_connection(
    input: InstanceInput,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let cfg = state.config.read().await.clone();
    let slug = input.name.trim().to_lowercase().replace(' ', "-");
    let pw = input
        .ro_password
        .filter(|s| !s.is_empty())
        .or_else(|| cfg.find_db(&slug).and_then(|d| d.ro_password()))
        .ok_or_else(|| "Informe a senha read-only para testar.".to_string())?;

    let temp = DatabaseEntry {
        name: slug,
        label: input.label,
        env: input.env,
        enabled: true,
        host: input.host.trim().to_string(),
        port: if input.port == 0 { 5432 } else { input.port },
        database: if input.database.trim().is_empty() { "postgres".into() } else { input.database.trim().to_string() },
        ssl_mode: input.ssl_mode,
        trust_server_cert: input.trust_server_cert,
        ro_user: input.ro_user.trim().to_string(),
        ro_secret_key: String::new(),
        kill_enabled: false,
        kill_user: String::new(),
        kill_secret_key: String::new(),
        drop_enabled: false,
        drop_user: String::new(),
        drop_secret_key: String::new(),
        perf_enabled: false,
    };

    let sw = Instant::now();
    let client = db::connect_raw(&temp, &cfg.server, &temp.ro_user, &pw, true, 5000, "pg_reaper/test")
        .await
        .map_err(|e| {
            let hint = db::hint_for_error(&e).map(|h| format!("\n{h}")).unwrap_or_default();
            format!("{e}{hint}")
        })?;
    let row = client
        .query_one("SELECT current_setting('server_version'), current_user", &[])
        .await
        .map_err(|e| db::format_pg_err(&e))?;
    let ver: String = row.get(0);
    let who: String = row.get(1);
    Ok(json!({
        "ok": true,
        "ms": sw.elapsed().as_millis() as u64,
        "version": ver,
        "user": who,
    }))
}
