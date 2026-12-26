-- PG REAPER — roles de least privilege (variante de DUAS roles)
--
-- >>> Se voce vai usar a role unica `app_reaper`, use `role-app-reaper.sql` em vez
-- >>> deste arquivo. Este aqui e a variante com privilegio separado, mantida como
-- >>> referencia: dois logins, o do snapshot sem poder matar.
--
-- Rodar UMA VEZ por instancia, conectado como `postgres` (cloudsqlsuperuser).
-- Nao precisa rodar por database: ambos os privilegios sao de cluster.
--
-- Decisao central: duplo caminho de privilegio.
--   reaper_ro     le stats de todo mundo, NAO escreve e NAO mata.
--   reaper_killer SO sinaliza backend, nao le dado nenhum.
-- O snapshot nunca tem permissao de matar; o killer nunca le dado.

-- ─────────────────────────── snapshot ───────────────────────────
-- pg_monitor = pg_read_all_stats + pg_read_all_settings + pg_stat_scan_tables.
-- pg_read_all_stats e o que faz pg_stat_activity mostrar a query dos OUTROS usuarios
-- (sem ele, `query` vem em branco e o cockpit fica cego).
-- Tambem libera pg_ls_waldir(), que mede o pg_wal em disco na tela de WAL.

CREATE ROLE reaper_ro LOGIN PASSWORD 'TROCAR_ESTA_SENHA';
GRANT pg_monitor TO reaper_ro;

-- Cinto de seguranca no proprio servidor, independente do que o app faz:
ALTER ROLE reaper_ro SET default_transaction_read_only = on;
ALTER ROLE reaper_ro SET statement_timeout = '5s';
ALTER ROLE reaper_ro SET idle_in_transaction_session_timeout = '15s';


-- ──────────────────────────── killer ────────────────────────────
-- pg_signal_backend permite pg_cancel_backend/pg_terminate_backend em backends de
-- OUTROS usuarios. O proprio Postgres ja barra superuser e backends de replicacao
-- interna — nao ha como esta role derrubar o cloudsqladmin.

CREATE ROLE reaper_killer LOGIN PASSWORD 'TROCAR_ESTA_SENHA';
GRANT pg_signal_backend TO reaper_killer;

ALTER ROLE reaper_killer SET statement_timeout = '5s';
ALTER ROLE reaper_killer SET idle_in_transaction_session_timeout = '15s';


-- ─────────────────────── pg_stat_statements ───────────────────────
-- Opcional: sem a extensao o painel "Top statements" mostra o aviso e o resto do
-- snapshot continua funcionando.
--   1) flag da instancia: cloudsql.enable_pg_stat_statements = on
--   2) por database que voce quiser observar:
-- CREATE EXTENSION IF NOT EXISTS pg_stat_statements;


-- ───────────────────────── verificacao ─────────────────────────
-- Confirme que os grants pegaram:
--
-- SELECT r.rolname AS role, m.rolname AS herda_de
-- FROM pg_auth_members am
-- JOIN pg_roles r ON r.oid = am.member
-- JOIN pg_roles m ON m.oid = am.roleid
-- WHERE r.rolname IN ('reaper_ro', 'reaper_killer');
--
-- Esperado:
--   reaper_ro     | pg_monitor
--   reaper_killer | pg_signal_backend
--
-- E que o snapshot enxerga a query dos outros (conectado como reaper_ro):
-- SELECT count(*) FILTER (WHERE query <> '') AS queries_visiveis, count(*) AS backends
-- FROM pg_stat_activity WHERE backend_type = 'client backend';
