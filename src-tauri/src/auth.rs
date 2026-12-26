use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::Serialize;

use crate::config::AppConfig;
use crate::db;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub user: String,
    pub auth_database: String,
    pub expires_at: String,
    #[serde(skip)]
    pub expires_utc: DateTime<Utc>,
    #[serde(skip)]
    pub last_seen_utc: DateTime<Utc>,
}

#[derive(Debug, Default)]
pub struct AuthStore {
    pub current: Option<Session>,
    pub lockouts: HashMap<String, (u32, DateTime<Utc>)>,
}

impl AuthStore {
    pub fn active_user(&mut self, cfg: &AppConfig) -> Option<Session> {
        if !cfg.auth.require_login {
            let os_user = std::env::var("USERNAME").unwrap_or_else(|_| "local".to_string());
            return Some(Session {
                user: os_user,
                auth_database: "local".to_string(),
                expires_at: (Utc::now() + Duration::hours(24)).to_rfc3339(),
                expires_utc: Utc::now() + Duration::hours(24),
                last_seen_utc: Utc::now(),
            });
        }
        let s = self.current.as_mut()?;
        let now = Utc::now();
        if now > s.expires_utc || now - s.last_seen_utc > Duration::minutes(cfg.auth.idle_minutes) {
            self.current = None;
            return None;
        }
        s.last_seen_utc = now;
        Some(s.clone())
    }

    pub fn logout(&mut self) {
        self.current = None;
    }

    pub fn check_lockout(&self, user: &str) -> Option<i64> {
        let key = user.to_lowercase();
        let (_, until) = self.lockouts.get(&key)?;
        if *until > Utc::now() {
            let mins = (*until - Utc::now()).num_minutes().max(1);
            Some(mins)
        } else {
            None
        }
    }

    pub fn record_fail(&mut self, user: &str, max_fails: u32, lockout_mins: i64) -> u32 {
        let key = user.to_lowercase();
        let entry = self.lockouts.entry(key).or_insert((0, Utc::now()));
        entry.0 += 1;
        if entry.0 >= max_fails {
            entry.1 = Utc::now() + Duration::minutes(lockout_mins);
        }
        entry.0
    }

    pub fn clear_lockout(&mut self, user: &str) {
        self.lockouts.remove(&user.to_lowercase());
    }
}

pub async fn verify_pg_login(
    cfg: &AppConfig,
    user: &str,
    password: &str,
) -> Result<(String, String), (u16, String)> {
    let target = cfg
        .find_db(&cfg.auth.database)
        .or_else(|| cfg.databases.iter().find(|d| d.enabled))
        .ok_or_else(|| (500, "nenhuma instancia configurada para login.".to_string()))?;

    let mut _nonce = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut _nonce);

    let client = db::connect_raw(
        target,
        &cfg.server,
        user,
        password,
        true,
        5000,
        "pg_reaper/login",
    )
    .await
    .map_err(|e| {
        if e.contains("28P01") || e.contains("28000") {
            (401, "Usuario ou senha invalidos.".to_string())
        } else if e.contains("3D000") {
            (403, format!("Database de autenticacao recusou acesso: {e}"))
        } else {
            (503, format!("Nao foi possivel conectar em {}: {e}", target.label))
        }
    })?;

    let row = client
        .query_one("SELECT current_user", &[])
        .await
        .map_err(|e| (500, db::format_pg_err(&e)))?;
    let actual: String = row.get(0);
    Ok((actual, target.label.clone()))
}
