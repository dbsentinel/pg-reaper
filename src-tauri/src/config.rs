use std::fs;

use serde::{Deserialize, Serialize};

use crate::secrets;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub thresholds: Thresholds,
    #[serde(default)]
    pub probe: ProbeConfig,
    #[serde(default = "default_protected_users")]
    pub protected_users: Vec<String>,
    #[serde(default)]
    pub databases: Vec<DatabaseEntry>,
}

fn default_protected_users() -> Vec<String> {
    vec![
        "postgres".to_string(),
        "cloudsqladmin".to_string(),
        "cloudsqlsuperuser".to_string(),
        "rdsadmin".to_string(),
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            auth: AuthConfig::default(),
            thresholds: Thresholds::default(),
            probe: ProbeConfig::default(),
            protected_users: default_protected_users(),
            databases: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    #[serde(default = "default_connect_timeout_s")]
    pub connect_timeout_s: u64,
    #[serde(default = "default_snapshot_timeout_ms")]
    pub snapshot_timeout_ms: u64,
    #[serde(default = "default_kill_timeout_ms")]
    pub kill_timeout_ms: u64,
    #[serde(default = "default_audit_enabled")]
    pub audit_enabled: bool,
}

fn default_connect_timeout_s() -> u64 { 5 }
fn default_snapshot_timeout_ms() -> u64 { 5000 }
fn default_kill_timeout_ms() -> u64 { 5000 }
fn default_audit_enabled() -> bool { true }

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            connect_timeout_s: default_connect_timeout_s(),
            snapshot_timeout_ms: default_snapshot_timeout_ms(),
            kill_timeout_ms: default_kill_timeout_ms(),
            audit_enabled: default_audit_enabled(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfig {
    /// Nome da instancia usada para validar usuario/senha no login.
    /// Se vazio e houver instancias, exige apenas se `require_login` for true.
    #[serde(default)]
    pub require_login: bool,
    #[serde(default)]
    pub database: String,
    #[serde(default = "default_session_hours")]
    pub session_hours: i64,
    #[serde(default = "default_idle_minutes")]
    pub idle_minutes: i64,
    #[serde(default = "default_max_failed")]
    pub max_failed_attempts: u32,
    #[serde(default = "default_lockout_minutes")]
    pub lockout_minutes: i64,
}

fn default_session_hours() -> i64 { 8 }
fn default_idle_minutes() -> i64 { 120 }
fn default_max_failed() -> u32 { 5 }
fn default_lockout_minutes() -> i64 { 10 }

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            require_login: false,
            database: String::new(),
            session_hours: default_session_hours(),
            idle_minutes: default_idle_minutes(),
            max_failed_attempts: default_max_failed(),
            lockout_minutes: default_lockout_minutes(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thresholds {
    #[serde(default = "default_conn_sat")]
    pub conn_saturation_pct: f64,
    #[serde(default = "default_idle_tx")]
    pub idle_in_tx_seconds: i64,
    #[serde(default = "default_long_query")]
    pub long_query_seconds: i64,
    #[serde(default = "default_blocked")]
    pub blocked_seconds: i64,
    #[serde(default)]
    pub wal: WalThresholds,
}

fn default_conn_sat() -> f64 { 85.0 }
fn default_idle_tx() -> i64 { 300 }
fn default_long_query() -> i64 { 60 }
fn default_blocked() -> i64 { 5 }

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            conn_saturation_pct: default_conn_sat(),
            idle_in_tx_seconds: default_idle_tx(),
            long_query_seconds: default_long_query(),
            blocked_seconds: default_blocked(),
            wal: WalThresholds::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalThresholds {
    #[serde(default = "default_slot_warn")]
    pub slot_retained_warn_bytes: i64,
    #[serde(default = "default_slot_crit")]
    pub slot_retained_crit_bytes: i64,
    #[serde(default = "default_wal_warn")]
    pub wal_dir_warn_bytes: i64,
    #[serde(default = "default_wal_crit")]
    pub wal_dir_crit_bytes: i64,
    #[serde(default = "default_prepared_warn")]
    pub prepared_xact_warn_seconds: i64,
    #[serde(default = "default_xmin_warn")]
    pub xmin_age_warn: i64,
    #[serde(default = "default_repl_warn")]
    pub replication_lag_warn_bytes: i64,
    #[serde(default = "default_slot_drop_free")]
    pub slot_drop_free_bytes: i64,
}

const GIB: i64 = 1024 * 1024 * 1024;
fn default_slot_warn() -> i64 { 20 * GIB }
fn default_slot_crit() -> i64 { 50 * GIB }
fn default_wal_warn() -> i64 { 50 * GIB }
fn default_wal_crit() -> i64 { 100 * GIB }
fn default_prepared_warn() -> i64 { 3600 }
fn default_xmin_warn() -> i64 { 50_000_000 }
fn default_repl_warn() -> i64 { 10 * GIB }
fn default_slot_drop_free() -> i64 { 5 * GIB }

impl Default for WalThresholds {
    fn default() -> Self {
        Self {
            slot_retained_warn_bytes: default_slot_warn(),
            slot_retained_crit_bytes: default_slot_crit(),
            wal_dir_warn_bytes: default_wal_warn(),
            wal_dir_crit_bytes: default_wal_crit(),
            prepared_xact_warn_seconds: default_prepared_warn(),
            xmin_age_warn: default_xmin_warn(),
            replication_lag_warn_bytes: default_repl_warn(),
            slot_drop_free_bytes: default_slot_drop_free(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeConfig {
    #[serde(default = "default_probe_samples")]
    pub default_samples: usize,
    #[serde(default = "default_probe_interval")]
    pub default_interval_seconds: u64,
    #[serde(default = "default_probe_max_samples")]
    pub max_samples: usize,
    #[serde(default = "default_probe_max_interval")]
    pub max_interval_seconds: u64,
}

fn default_probe_samples() -> usize { 4 }
fn default_probe_interval() -> u64 { 5 }
fn default_probe_max_samples() -> usize { 30 }
fn default_probe_max_interval() -> u64 { 60 }

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            default_samples: default_probe_samples(),
            default_interval_seconds: default_probe_interval(),
            max_samples: default_probe_max_samples(),
            max_interval_seconds: default_probe_max_interval(),
        }
    }
}

/// Modo SSL suportado na UI de configuração.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
}

impl Default for SslMode {
    fn default() -> Self {
        SslMode::Prefer
    }
}

/// Configuração de uma instância PostgreSQL.
/// Senhas ficam SEMPRE no cofre DPAPI (`secrets.dat`), nunca em `config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseEntry {
    pub name: String,
    pub label: String,
    #[serde(default = "default_env")]
    pub env: String, // "prod" | "hml"
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_dbname")]
    pub database: String,
    #[serde(default)]
    pub ssl_mode: SslMode,
    #[serde(default = "default_true")]
    pub trust_server_cert: bool,

    // Credencial read-only (snapshot / WAL)
    pub ro_user: String,
    #[serde(default)]
    pub ro_secret_key: String,

    // Credencial opcional de kill (pg_signal_backend)
    #[serde(default)]
    pub kill_enabled: bool,
    #[serde(default)]
    pub kill_user: String,
    #[serde(default)]
    pub kill_secret_key: String,

    // Credencial opcional de drop de slot (REPLICATION)
    #[serde(default)]
    pub drop_enabled: bool,
    #[serde(default)]
    pub drop_user: String,
    #[serde(default)]
    pub drop_secret_key: String,

    // Modulo Performance (indices, VACUUM, extensoes) — usa o usuario aplicacional unico
    #[serde(default = "default_true")]
    pub perf_enabled: bool,
}

fn default_env() -> String { "prod".to_string() }
fn default_true() -> bool { true }
fn default_port() -> u16 { 5432 }
fn default_dbname() -> String { "postgres".to_string() }

impl DatabaseEntry {
    pub fn effective_ro_secret_key(&self) -> String {
        if self.ro_secret_key.is_empty() {
            format!("PGREAPER_RO_{}", self.name.to_uppercase())
        } else {
            self.ro_secret_key.clone()
        }
    }

    pub fn effective_kill_user(&self) -> String {
        if self.kill_user.is_empty() {
            self.ro_user.clone()
        } else {
            self.kill_user.clone()
        }
    }

    pub fn effective_kill_secret_key(&self) -> String {
        if self.kill_secret_key.is_empty() {
            self.effective_ro_secret_key()
        } else {
            self.kill_secret_key.clone()
        }
    }

    pub fn effective_drop_user(&self) -> String {
        if !self.drop_user.is_empty() {
            self.drop_user.clone()
        } else {
            self.effective_kill_user()
        }
    }

    pub fn effective_drop_secret_key(&self) -> String {
        if !self.drop_secret_key.is_empty() {
            self.drop_secret_key.clone()
        } else {
            self.effective_kill_secret_key()
        }
    }

    pub fn ro_password(&self) -> Option<String> {
        secrets::get(&self.effective_ro_secret_key())
    }

    pub fn kill_password(&self) -> Option<String> {
        secrets::get(&self.effective_kill_secret_key())
    }

    pub fn drop_password(&self) -> Option<String> {
        secrets::get(&self.effective_drop_secret_key())
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = secrets::config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        fs::create_dir_all(secrets::data_dir())
            .map_err(|e| format!("falha ao criar pasta de dados: {e}"))?;
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("falha ao serializar config: {e}"))?;
        fs::write(secrets::config_path(), json)
            .map_err(|e| format!("falha ao gravar config.json: {e}"))
    }

    pub fn find_db(&self, name: &str) -> Option<&DatabaseEntry> {
        self.databases
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(name))
    }

    pub fn is_protected_user(&self, user: &str) -> bool {
        self.protected_users
            .iter()
            .any(|p| p.eq_ignore_ascii_case(user))
    }
}
