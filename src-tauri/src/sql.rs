//! Catalogo read-only de queries PostgreSQL do PG REAPER.
//! Portado fielmente de `src/PgReaper/Sql.cs`.

pub const CURRENT_LSN_PRIMARY: &str = "pg_current_wal_lsn()";
pub const CURRENT_LSN_STANDBY: &str = "pg_last_wal_receive_lsn()";

pub fn for_role(sql: &str, in_recovery: bool) -> String {
    sql.replace("{LSN}", if in_recovery { CURRENT_LSN_STANDBY } else { CURRENT_LSN_PRIMARY })
}

pub const CONN_SUMMARY: &str = r#"
SELECT
  (SELECT count(*) FROM pg_stat_activity
     WHERE backend_type = 'client backend')                                  AS total,
  (SELECT setting::int FROM pg_settings WHERE name = 'max_connections')       AS max_conn,
  (SELECT count(*) FROM pg_stat_activity
     WHERE backend_type = 'client backend' AND state = 'active'
       AND pid <> pg_backend_pid()
       AND coalesce(application_name, '') NOT LIKE 'pg\_reaper/%')            AS active,
  (SELECT count(*) FROM pg_stat_activity
     WHERE backend_type = 'client backend' AND state = 'idle in transaction') AS idle_in_tx,
  (SELECT count(*) FROM pg_stat_activity
     WHERE backend_type = 'client backend' AND state = 'idle')                AS idle,
  (SELECT count(*) FROM pg_stat_activity
     WHERE backend_type = 'walsender')                                        AS walsenders,
  current_setting('server_version')                                           AS server_version,
  pg_is_in_recovery()                                                         AS in_recovery,
  (SELECT extract(epoch FROM now() - pg_postmaster_start_time())::bigint)     AS uptime_s
"#;

pub const WAIT_SUMMARY: &str = r#"
SELECT
  coalesce(wait_event_type, 'CPU') AS wait_type,
  count(*)                         AS backends
FROM pg_stat_activity
WHERE state = 'active' AND backend_type = 'client backend'
GROUP BY 1
ORDER BY backends DESC
"#;

pub const ACTIVE_SESSIONS: &str = r#"
SELECT
  pid,
  usename,
  coalesce(nullif(application_name, ''), '(sem app_name)')          AS application_name,
  coalesce(substring(query from 'ddps=''([^'']+)'''),
           substring(query from 'dddbs=''([^'']+)'''))             AS dd_service,
  coalesce(host(client_addr), 'local')                             AS client,
  state,
  coalesce(wait_event_type, 'CPU')                                 AS wait_type,
  coalesce(wait_event, '')                                         AS wait_event,
  extract(epoch FROM now() - xact_start)::int                      AS xact_age_s,
  extract(epoch FROM now() - query_start)::int                     AS query_age_s,
  left(regexp_replace(regexp_replace(query, '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 240)                       AS query,
  query                                                            AS query_full,
  octet_length(query)                                              AS query_bytes,
  octet_length(query)
    >= pg_size_bytes(current_setting('track_activity_query_size')) - 4
                                                                   AS query_truncated,
  query_id::text                                                   AS query_id
FROM pg_stat_activity
WHERE state = 'active'
  AND backend_type = 'client backend'
  AND pid <> pg_backend_pid()
  AND coalesce(application_name, '') NOT LIKE 'pg\_reaper/%'
ORDER BY query_start ASC
LIMIT 50
"#;

pub const BLOCKING_CHAINS: &str = r#"
SELECT
  blocked.pid                                                       AS blocked_pid,
  blocked.usename                                                   AS blocked_user,
  coalesce(nullif(blocked.application_name,''),'(sem app_name)')    AS blocked_app,
  coalesce(substring(blocked.query from 'ddps=''([^'']+)'''),
           substring(blocked.query from 'dddbs=''([^'']+)'''))      AS blocked_service,
  coalesce(blocked.wait_event, '')                                  AS blocked_on,
  extract(epoch FROM now() - blocked.query_start)::int              AS blocked_age_s,
  left(regexp_replace(regexp_replace(blocked.query, '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 160)                        AS blocked_query,
  blocking.pid                                                      AS blocking_pid,
  blocking.usename                                                  AS blocking_user,
  coalesce(nullif(blocking.application_name,''),'(sem app_name)')   AS blocking_app,
  coalesce(substring(blocking.query from 'ddps=''([^'']+)'''),
           substring(blocking.query from 'dddbs=''([^'']+)'''))     AS blocking_service,
  blocking.state                                                    AS blocking_state,
  extract(epoch FROM now() - blocking.xact_start)::int              AS blocking_xact_age_s,
  left(regexp_replace(regexp_replace(blocking.query, '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 160)                        AS blocking_query
FROM pg_stat_activity AS blocked
CROSS JOIN LATERAL unnest(pg_blocking_pids(blocked.pid)) AS bp(blocking_pid)
JOIN pg_stat_activity AS blocking ON blocking.pid = bp.blocking_pid
ORDER BY blocked_age_s DESC
LIMIT 50
"#;

pub const IDLE_IN_TRANSACTION: &str = r#"
SELECT
  pid,
  usename,
  coalesce(nullif(application_name, ''), '(sem app_name)')          AS application_name,
  coalesce(substring(query from 'ddps=''([^'']+)'''),
           substring(query from 'dddbs=''([^'']+)'''))             AS dd_service,
  coalesce(host(client_addr), 'local')                             AS client,
  extract(epoch FROM now() - state_change)::int                    AS idle_for_s,
  extract(epoch FROM now() - xact_start)::int                      AS xact_age_s,
  left(regexp_replace(regexp_replace(query, '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 160)                       AS last_query
FROM pg_stat_activity
WHERE state = 'idle in transaction'
  AND backend_type = 'client backend'
ORDER BY xact_start ASC
LIMIT 50
"#;

pub const TOP_STATEMENTS: &str = r#"
SELECT
  s.queryid::text                                                  AS queryid,
  coalesce(d.datname, s.dbid::text)                                AS datname,
  coalesce(substring(s.query from 'ddps=''([^'']+)'''),
           substring(s.query from 'dddbs=''([^'']+)'''))           AS dd_service,
  s.calls,
  round(s.total_exec_time::numeric, 0)::bigint                     AS total_ms,
  round(s.mean_exec_time::numeric, 2)::float8                      AS mean_ms,
  s.rows,
  round(100.0 * s.shared_blks_hit
        / nullif(s.shared_blks_hit + s.shared_blks_read, 0), 1)::float8 AS hit_pct,
  left(s.clean, 200)                                               AS query,
  left(s.query, 100000)                                            AS query_full,
  octet_length(s.query)                                            AS query_bytes
FROM (
  SELECT
    t.queryid, t.dbid, t.calls, t.total_exec_time, t.mean_exec_time, t.rows,
    t.shared_blks_hit, t.shared_blks_read, t.query,
    regexp_replace(regexp_replace(t.query, '/\*.*?\*/', ' ', 'g'),
                   '\s+', ' ', 'g')                                AS clean
  FROM (
    SELECT queryid, dbid, calls, total_exec_time, mean_exec_time, rows,
           shared_blks_hit, shared_blks_read, query
    FROM pg_stat_statements
    ORDER BY total_exec_time DESC
    LIMIT 12
  ) t
) s
LEFT JOIN pg_database d ON d.oid = s.dbid
ORDER BY s.total_exec_time DESC
"#;

pub const QUERY_TEXT_BY_QUERY_ID: &str = r#"
SELECT
  s.queryid::text                    AS queryid,
  coalesce(d.datname, s.dbid::text)  AS datname,
  s.query                            AS query_full,
  octet_length(s.query)              AS query_bytes
FROM pg_stat_statements s
LEFT JOIN pg_database d ON d.oid = s.dbid
WHERE s.queryid = $1
ORDER BY octet_length(s.query) DESC
LIMIT 1
"#;

pub const WAL_MINI: &str = r#"
SELECT
  coalesce(max(pg_wal_lsn_diff({LSN}, restart_lsn))::bigint, 0)          AS max_retained_bytes,
  count(*)                                                               AS slots,
  count(*) FILTER (WHERE NOT active)                                     AS inactive_slots,
  count(*) FILTER (WHERE wal_status IN ('unreserved', 'lost'))           AS unhealthy_slots
FROM pg_replication_slots
"#;

pub const WAL_OVERVIEW: &str = r#"
SELECT
  {LSN}::text                                                            AS current_lsn,
  pg_is_in_recovery()                                                    AS in_recovery,
  current_setting('server_version')                                      AS server_version,
  (SELECT count(*) FROM pg_ls_waldir())                                  AS wal_files,
  (SELECT coalesce(sum(size),0)::bigint FROM pg_ls_waldir())             AS wal_bytes,
  (SELECT min(modification) FROM pg_ls_waldir())::text                   AS oldest_wal_mtime,
  (SELECT max(modification) FROM pg_ls_waldir())::text                   AS newest_wal_mtime
"#;

pub const WAL_OVERVIEW_NO_DIR: &str = r#"
SELECT
  {LSN}::text                       AS current_lsn,
  pg_is_in_recovery()               AS in_recovery,
  current_setting('server_version') AS server_version,
  NULL::bigint                      AS wal_files,
  NULL::bigint                      AS wal_bytes,
  NULL::text                        AS oldest_wal_mtime,
  NULL::text                        AS newest_wal_mtime
"#;

pub const REPLICATION_SLOTS: &str = r#"
SELECT
  s.slot_name,
  s.plugin,
  s.slot_type,
  s.database,
  s.temporary,
  s.active,
  s.active_pid,
  s.wal_status,
  s.safe_wal_size,
  s.restart_lsn::text                                                     AS restart_lsn,
  s.confirmed_flush_lsn::text                                             AS confirmed_flush_lsn,
  pg_wal_lsn_diff({LSN}, s.restart_lsn)::bigint                           AS retained_bytes,
  pg_wal_lsn_diff({LSN}, s.confirmed_flush_lsn)::bigint                   AS flush_lag_bytes,
  CASE WHEN s.catalog_xmin IS NOT NULL AND s.catalog_xmin::text <> '0'
       THEN age(s.catalog_xmin)::bigint END                               AS catalog_xmin_age,
  CASE WHEN s.xmin IS NOT NULL AND s.xmin::text <> '0'
       THEN age(s.xmin)::bigint END                                       AS xmin_age,
  CASE WHEN s.database IS NOT NULL AND EXISTS (
         SELECT 1 FROM pg_database d WHERE d.datname = s.database)
       THEN pg_database_size(s.database) END                              AS reprocess_bytes,
  a.usename                                                               AS consumer_user,
  CASE WHEN a.pid IS NOT NULL
       THEN coalesce(nullif(a.application_name, ''), '(sem app_name)') END AS consumer_app,
  coalesce(host(a.client_addr), '')                                       AS consumer_client,
  a.state                                                                 AS consumer_state,
  a.backend_start::text                                                   AS consumer_since
FROM pg_replication_slots s
LEFT JOIN pg_stat_activity a ON a.pid = s.active_pid
ORDER BY retained_bytes DESC NULLS LAST
"#;

pub const REPLICATION: &str = r#"
SELECT
  pid,
  usename,
  coalesce(nullif(application_name, ''), '(sem app_name)')                 AS application_name,
  coalesce(host(client_addr), 'local')                                     AS client,
  state,
  sync_state,
  sent_lsn::text                                                           AS sent_lsn,
  replay_lsn::text                                                         AS replay_lsn,
  pg_wal_lsn_diff({LSN}, sent_lsn)::bigint                                 AS send_lag_bytes,
  pg_wal_lsn_diff({LSN}, replay_lsn)::bigint                               AS total_lag_bytes,
  extract(epoch FROM write_lag)::float8                                    AS write_lag_s,
  extract(epoch FROM flush_lag)::float8                                    AS flush_lag_s,
  extract(epoch FROM replay_lag)::float8                                   AS replay_lag_s,
  extract(epoch FROM now() - backend_start)::bigint                        AS connected_for_s
FROM pg_stat_replication
ORDER BY total_lag_bytes DESC NULLS LAST
"#;

pub const WAL_STATS: &str = "SELECT to_jsonb(w)::text AS stats FROM pg_stat_wal w";

pub const ARCHIVER: &str = r#"
SELECT
  archived_count,
  last_archived_wal,
  last_archived_time::text                                 AS last_archived_time,
  failed_count,
  last_failed_wal,
  last_failed_time::text                                   AS last_failed_time,
  stats_reset::text                                        AS stats_reset,
  extract(epoch FROM now() - last_archived_time)::bigint   AS since_last_archive_s
FROM pg_stat_archiver
"#;

pub const WAL_SETTINGS: &str = r#"
SELECT name, setting, unit, source, boot_val
FROM pg_settings
WHERE name IN (
  'wal_level', 'max_wal_size', 'min_wal_size', 'wal_keep_size',
  'max_slot_wal_keep_size', 'checkpoint_timeout', 'checkpoint_completion_target',
  'archive_mode', 'archive_timeout', 'max_replication_slots', 'max_wal_senders',
  'wal_compression', 'synchronous_commit', 'wal_writer_delay',
  'idle_in_transaction_session_timeout', 'max_connections'
)
ORDER BY name
"#;

pub const PREPARED_XACTS: &str = r#"
SELECT
  gid,
  owner,
  database,
  prepared::text                                    AS prepared,
  extract(epoch FROM now() - prepared)::bigint      AS prepared_age_s,
  age(transaction)::bigint                          AS xid_age
FROM pg_prepared_xacts
ORDER BY prepared ASC
"#;

pub const XMIN_HOLDERS: &str = r#"
SELECT
  pid,
  usename,
  coalesce(nullif(application_name, ''), '(sem app_name)')  AS application_name,
  coalesce(substring(query from 'ddps=''([^'']+)'''),
           substring(query from 'dddbs=''([^'']+)'''))      AS dd_service,
  state,
  age(backend_xmin)::bigint                                 AS xmin_age,
  extract(epoch FROM now() - xact_start)::int               AS xact_age_s,
  extract(epoch FROM now() - state_change)::int             AS state_age_s,
  left(regexp_replace(regexp_replace(query, '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 160)                AS query
FROM pg_stat_activity
WHERE backend_xmin IS NOT NULL
  AND pid <> pg_backend_pid()
  AND coalesce(application_name, '') NOT LIKE 'pg\_reaper/%'
ORDER BY age(backend_xmin) DESC
LIMIT 10
"#;

pub const WAL_PROBE_SAMPLE: &str = r#"
SELECT
  s.slot_name,
  s.active,
  s.slot_type,
  s.restart_lsn::text                                             AS restart_lsn,
  s.confirmed_flush_lsn::text                                     AS confirmed_flush_lsn,
  pg_wal_lsn_diff({LSN}, s.restart_lsn)::bigint                   AS retained_bytes
FROM pg_replication_slots s
ORDER BY s.slot_name
"#;

pub const CURRENT_LSN: &str = "SELECT {LSN}::text AS current_lsn, pg_is_in_recovery() AS in_recovery";

pub const WHO_IS: &str = r#"
SELECT
  usename,
  backend_type,
  coalesce(nullif(application_name, ''),
           substring(query from 'ddps=''([^'']+)'''),
           substring(query from 'dddbs=''([^'']+)'''),
           '(sem app_name)')                              AS application_name,
  state,
  left(regexp_replace(regexp_replace(coalesce(query, ''), '/\*.*?\*/', ' ', 'g'),
                      '\s+', ' ', 'g'), 200)              AS query
FROM pg_stat_activity
WHERE pid = $1
"#;

pub const CANCEL_BACKEND: &str = "SELECT pg_cancel_backend($1) AS ok";
pub const TERMINATE_BACKEND: &str = "SELECT pg_terminate_backend($1) AS ok";

pub const SLOT_DETAIL: &str = r#"
SELECT
  s.slot_name,
  s.slot_type,
  s.plugin,
  s.database,
  s.active,
  s.active_pid,
  s.wal_status,
  s.restart_lsn::text                                       AS restart_lsn,
  s.confirmed_flush_lsn::text                               AS confirmed_flush_lsn,
  CASE WHEN s.database IS NOT NULL AND EXISTS (
         SELECT 1 FROM pg_database d WHERE d.datname = s.database)
       THEN pg_database_size(s.database) END                AS reprocess_bytes
FROM pg_replication_slots s
WHERE s.slot_name = $1
"#;

pub const SLOT_BY_PID: &str = r#"
SELECT
  s.slot_name,
  s.database,
  s.wal_status,
  pg_wal_lsn_diff({LSN}, s.restart_lsn)::bigint                    AS retained_bytes,
  CASE WHEN s.database IS NOT NULL AND EXISTS (
         SELECT 1 FROM pg_database d WHERE d.datname = s.database)
       THEN pg_database_size(s.database) END                       AS reprocess_bytes
FROM pg_replication_slots s
WHERE s.active_pid = $1
"#;

pub const DROP_SLOT: &str = "SELECT pg_drop_replication_slot($1)";
