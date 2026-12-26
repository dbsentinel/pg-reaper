use std::time::Duration;

use native_tls::TlsConnector;
use serde::Serialize;
use serde_json::{Map, Value};
use postgres_native_tls::MakeTlsConnector;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, Config as PgConfig, NoTls, Row as PgRow};

use crate::config::{DatabaseEntry, ServerConfig, SslMode};

pub type RowMap = Map<String, Value>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    pub unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl<T> Panel<T> {
    pub fn ok(data: T) -> Self {
        Self {
            data: Some(data),
            unavailable: false,
            reason: None,
        }
    }

    pub fn fail(reason: impl Into<String>) -> Self {
        Self {
            data: None,
            unavailable: true,
            reason: Some(reason.into()),
        }
    }
}

pub enum ConnKind {
    Ro,
    Kill,
    Drop,
    Write,
}

fn build_pg_config(
    db: &DatabaseEntry,
    srv: &ServerConfig,
    user: &str,
    password: &str,
    read_only: bool,
    timeout_ms: u64,
    app_name: &str,
) -> PgConfig {
    let mut pg = PgConfig::new();
    pg.host(&db.host);
    pg.port(db.port);
    pg.dbname(&db.database);
    pg.user(user);
    pg.password(password);
    pg.application_name(app_name);
    pg.connect_timeout(Duration::from_secs(srv.connect_timeout_s.max(2)));

    let mut opts = format!("-c statement_timeout={timeout_ms} -c lock_timeout=2000 -c idle_in_transaction_session_timeout=15000");
    if read_only {
        opts.push_str(" -c default_transaction_read_only=on");
    } else {
        // Garante escrita mesmo se a role tiver ALTER ROLE ... SET default_transaction_read_only = on
        opts.push_str(" -c default_transaction_read_only=off");
    }
    pg.options(&opts);
    pg
}

fn make_tls(trust_invalid: bool) -> Result<MakeTlsConnector, String> {
    let connector = TlsConnector::builder()
        .danger_accept_invalid_certs(trust_invalid)
        .danger_accept_invalid_hostnames(trust_invalid)
        .build()
        .map_err(|e| format!("erro ao iniciar TLS: {e}"))?;
    Ok(MakeTlsConnector::new(connector))
}

/// Abre conexao PostgreSQL nativa (zero DLLs, zero libpq) com SChannel no Windows.
pub async fn connect_raw(
    db: &DatabaseEntry,
    srv: &ServerConfig,
    user: &str,
    password: &str,
    read_only: bool,
    timeout_ms: u64,
    app_name: &str,
) -> Result<Client, String> {
    let pg = build_pg_config(db, srv, user, password, read_only, timeout_ms, app_name);
    match db.ssl_mode {
        SslMode::Disable => {
            let (client, conn) = pg
                .connect(NoTls)
                .await
                .map_err(|e| format_pg_err(&e))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(client)
        }
        SslMode::Require => {
            let tls = make_tls(db.trust_server_cert)?;
            let (client, conn) = pg
                .connect(tls)
                .await
                .map_err(|e| format_pg_err(&e))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(client)
        }
        SslMode::Prefer => {
            let tls = make_tls(db.trust_server_cert)?;
            match pg.connect(tls).await {
                Ok((client, conn)) => {
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                    Ok(client)
                }
                Err(tls_err) => {
                    let msg = tls_err.to_string().to_lowercase();
                    // Faz fallback para NoTls apenas se o servidor nao suportar SSL.
                    if msg.contains("tls") || msg.contains("ssl") || msg.contains("handshake") {
                        let (client, conn) = pg
                            .connect(NoTls)
                            .await
                            .map_err(|e| format_pg_err(&e))?;
                        tokio::spawn(async move {
                            let _ = conn.await;
                        });
                        Ok(client)
                    } else {
                        Err(format_pg_err(&tls_err))
                    }
                }
            }
        }
    }
}

pub async fn connect_for(
    db: &DatabaseEntry,
    srv: &ServerConfig,
    kind: ConnKind,
) -> Result<Client, String> {
    match kind {
        ConnKind::Ro => {
            let pw = db
                .ro_password()
                .ok_or_else(|| format!("senha read-only nao encontrada para '{}' no cofre DPAPI", db.label))?;
            connect_raw(
                db,
                srv,
                &db.ro_user,
                &pw,
                true,
                srv.snapshot_timeout_ms,
                &format!("pg_reaper/ro:{}", db.name),
            )
            .await
        }
        ConnKind::Kill => {
            if !db.kill_enabled {
                return Err(format!("'{}' esta em modo somente leitura (kill desabilitado).", db.label));
            }
            let user = db.effective_kill_user();
            let pw = db
                .kill_password()
                .ok_or_else(|| format!("senha de kill nao encontrada para '{}' no cofre DPAPI", db.label))?;
            connect_raw(
                db,
                srv,
                &user,
                &pw,
                false,
                srv.kill_timeout_ms,
                &format!("pg_reaper/kill:{}", db.name),
            )
            .await
        }
        ConnKind::Drop => {
            if !db.drop_enabled {
                return Err(format!("'{}' nao tem drop de slot habilitado.", db.label));
            }
            let user = db.effective_drop_user();
            let pw = db
                .drop_password()
                .ok_or_else(|| format!("senha de drop nao encontrada para '{}' no cofre DPAPI", db.label))?;
            connect_raw(
                db,
                srv,
                &user,
                &pw,
                false,
                srv.kill_timeout_ms,
                &format!("pg_reaper/drop:{}", db.name),
            )
            .await
        }
        ConnKind::Write => {
            let pw = db
                .ro_password()
                .ok_or_else(|| format!("senha do usuario aplicacional nao encontrada para '{}' no cofre DPAPI", db.label))?;
            connect_raw(
                db,
                srv,
                &db.ro_user,
                &pw,
                false,
                srv.kill_timeout_ms,
                &format!("pg_reaper/perf:{}", db.name),
            )
            .await
        }
    }
}

/// Conexao dedicada para jobs de manutencao (VACUUM, CREATE INDEX CONCURRENTLY, REINDEX).
/// `statement_timeout_ms = 0` desabilita timeout de query para nao abortar operacoes longas.
pub async fn connect_maint(
    db: &DatabaseEntry,
    srv: &ServerConfig,
    statement_timeout_ms: u64,
    lock_timeout_ms: u64,
    app_name: &str,
) -> Result<Client, String> {
    let pw = db
        .ro_password()
        .ok_or_else(|| format!("senha do usuario aplicacional nao encontrada para '{}' no cofre DPAPI", db.label))?;
    let mut pg = PgConfig::new();
    pg.host(&db.host);
    pg.port(db.port);
    pg.dbname(&db.database);
    pg.user(&db.ro_user);
    pg.password(&pw);
    pg.application_name(app_name);
    pg.connect_timeout(Duration::from_secs(srv.connect_timeout_s.max(2)));
    pg.options(&format!(
        "-c statement_timeout={statement_timeout_ms} -c lock_timeout={lock_timeout_ms} -c idle_in_transaction_session_timeout=0 -c default_transaction_read_only=off"
    ));

    match db.ssl_mode {
        SslMode::Disable => {
            let (client, conn) = pg.connect(NoTls).await.map_err(|e| format_pg_err(&e))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(client)
        }
        SslMode::Require => {
            let tls = make_tls(db.trust_server_cert)?;
            let (client, conn) = pg.connect(tls).await.map_err(|e| format_pg_err(&e))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Ok(client)
        }
        SslMode::Prefer => {
            let tls = make_tls(db.trust_server_cert)?;
            match pg.connect(tls).await {
                Ok((client, conn)) => {
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                    Ok(client)
                }
                Err(tls_err) => {
                    let msg = tls_err.to_string().to_lowercase();
                    if msg.contains("tls") || msg.contains("ssl") || msg.contains("handshake") {
                        let (client, conn) = pg.connect(NoTls).await.map_err(|e| format_pg_err(&e))?;
                        tokio::spawn(async move {
                            let _ = conn.await;
                        });
                        Ok(client)
                    } else {
                        Err(format_pg_err(&tls_err))
                    }
                }
            }
        }
    }
}

pub fn format_pg_err(err: &tokio_postgres::Error) -> String {
    if let Some(db_err) = err.as_db_error() {
        format!("{}: {}", db_err.code().code(), db_err.message())
    } else {
        err.to_string()
    }
}

pub fn hint_for_error(err: &str) -> Option<String> {
    let low = err.to_lowercase();
    if low.contains("no such host") || low.contains("failed to lookup") || low.contains("dns") {
        Some("DNS nao resolveu. Confirme se a VPN esta ativa e se o host esta correto.".into())
    } else if low.contains("refused") || low.contains("recusou") {
        Some("Conexao recusada: nada escuta nessa porta. Confira host/porta ou proxy.".into())
    } else if low.contains("timed out") || low.contains("timeout") {
        Some("Timeout TCP: confirme rota/VPN e firewall ate o host PostgreSQL.".into())
    } else if low.contains("28p01") || low.contains("password") || low.contains("authentication") {
        Some("Credencial recusada. Confira usuario e senha salvos no cofre DPAPI.".into())
    } else {
        None
    }
}

pub async fn query_maps(
    client: &Client,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Vec<RowMap>, String> {
    let rows = client.query(sql, params).await.map_err(|e| format_pg_err(&e))?;
    Ok(rows.iter().map(row_to_map).collect())
}

pub async fn query_one_map(
    client: &Client,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<Option<RowMap>, String> {
    let opt = client.query_opt(sql, params).await.map_err(|e| format_pg_err(&e))?;
    Ok(opt.as_ref().map(row_to_map))
}

fn row_to_map(row: &PgRow) -> RowMap {
    let mut map = RowMap::new();
    for (i, col) in row.columns().iter().enumerate() {
        let val = pg_val_to_json(row, i, col.type_());
        map.insert(col.name().to_string(), val);
    }
    map
}

fn pg_val_to_json(row: &PgRow, i: usize, ty: &Type) -> Value {
    match *ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(i)
            .ok()
            .flatten()
            .map(Value::Bool)
            .unwrap_or(Value::Null),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(i)
            .ok()
            .flatten()
            .map(|v| Value::from(v as i64))
            .unwrap_or(Value::Null),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(i)
            .ok()
            .flatten()
            .map(|v| Value::from(v as i64))
            .unwrap_or(Value::Null),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(i)
            .ok()
            .flatten()
            .map(Value::from)
            .unwrap_or(Value::Null),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(i)
            .ok()
            .flatten()
            .and_then(|v| serde_json::Number::from_f64(v as f64).map(Value::Number))
            .unwrap_or(Value::Null),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(i)
            .ok()
            .flatten()
            .and_then(|v| serde_json::Number::from_f64(v).map(Value::Number))
            .unwrap_or(Value::Null),
        Type::JSON | Type::JSONB => row
            .try_get::<_, Option<Value>>(i)
            .ok()
            .flatten()
            .unwrap_or(Value::Null),
        Type::TIMESTAMPTZ => row
            .try_get::<_, Option<chrono::DateTime<chrono::Utc>>>(i)
            .ok()
            .flatten()
            .map(|v| Value::String(v.to_rfc3339()))
            .unwrap_or(Value::Null),
        Type::UUID => row
            .try_get::<_, Option<uuid::Uuid>>(i)
            .ok()
            .flatten()
            .map(|v| Value::String(v.to_string()))
            .unwrap_or(Value::Null),
        Type::BYTEA => row
            .try_get::<_, Option<Vec<u8>>>(i)
            .ok()
            .flatten()
            .map(|b| Value::String(hex::encode_upper(b)))
            .unwrap_or(Value::Null),
        _ => row
            .try_get::<_, Option<String>>(i)
            .ok()
            .flatten()
            .map(Value::String)
            .unwrap_or(Value::Null),
    }
}

pub fn get_i64(row: &RowMap, col: &str) -> Option<i64> {
    row.get(col).and_then(|v| match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    })
}

pub fn get_bool(row: &RowMap, col: &str) -> Option<bool> {
    row.get(col).and_then(Value::as_bool)
}

pub fn get_str<'a>(row: &'a RowMap, col: &str) -> Option<&'a str> {
    row.get(col).and_then(Value::as_str)
}
