-- PG REAPER — Role aplicacional unica (PostgreSQL 15, 16, 17, 18, 19 LTS)
-- Referencia de suporte: https://endoflife.date/postgresql
--
-- Rodar UMA VEZ por instancia/cluster conectado como superuser (ex.: postgres).
-- Para CREATE EXTENSION de extensoes que exigem privilegio de superuser
-- (como hypopg em instalacoes self-hosted), instale as extensoes uma vez no
-- database alvo com o bloco ao final deste arquivo.

-- ─────────────────────────── Role unica ───────────────────────────
CREATE ROLE app_reaper LOGIN PASSWORD 'TROCAR_ESTA_SENHA';

-- Leitura completa de stats/queries de outros usuarios e pg_ls_waldir()
GRANT pg_monitor TO app_reaper;

-- Cancelar / encerrar sessoes de outros usuarios (nao derruba superuser/internos)
GRANT pg_signal_backend TO app_reaper;

-- Opcional: descomente apenas se quiser habilitar drop de replication slot
-- ALTER ROLE app_reaper REPLICATION;

-- Cinto de seguranca: timeouts padrao (o PG REAPER abre leitura em modo
-- default_transaction_read_only=on e escrita apenas nas acoes explicitas)
ALTER ROLE app_reaper SET idle_in_transaction_session_timeout = '15s';

-- ───────────────────── Por database alvo ─────────────────────
-- Conecte no database que sera gerenciado (ex.: \c meu_banco) e execute:

-- Permite criar indices e extensoes trusted (ex.: pg_stat_statements, pgstattuple)
GRANT CREATE ON SCHEMA public TO app_reaper;
-- (Substitua "public" por outros schemas que precisem de indices.)

-- PG 17+ (recomendado): permite VACUUM, ANALYZE e REINDEX sem ser owner/superuser
-- Em PG 15/16, conceda ownership das tabelas (ou role owner via GRANT) se quiser
-- rodar VACUUM/CREATE INDEX em tabelas pertencentes a outros usuarios.
-- GRANT pg_maintain TO app_reaper;

-- Se preferir acesso irrestrito em HML/self-hosted (incluindo CREATE EXTENSION
-- de extensoes nao-trusted como hypopg e VACUUM/INDEX em qualquer schema):
-- ALTER ROLE app_reaper SUPERUSER;   -- USE COM CAUTELA! Prefira roles acima em PROD.

-- ───────────── Extensoes pre-compiladas (Community) ─────────────
-- Conectado como superuser em cada database onde quiser o modulo Performance:
CREATE EXTENSION IF NOT EXISTS pg_stat_statements;
CREATE EXTENSION IF NOT EXISTS pgstattuple;
CREATE EXTENSION IF NOT EXISTS hypopg;

-- Lembrete: pg_stat_statements exige no postgresql.conf:
--   shared_preload_libraries = 'pg_stat_statements'
-- (e reinicio do PostgreSQL se ainda nao estiver carregado).

-- ──────────────────────── Verificacao ────────────────────────
-- SELECT r.rolname AS role, m.rolname AS herda_de
-- FROM pg_auth_members am
-- JOIN pg_roles r ON r.oid = am.member
-- JOIN pg_roles m ON m.oid = am.roleid
-- WHERE r.rolname = 'app_reaper';
--
-- SELECT extname, extversion FROM pg_extension
-- WHERE extname IN ('pg_stat_statements', 'pgstattuple', 'hypopg');
