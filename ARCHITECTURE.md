# PG REAPER — Arquitetura & Regras

> **DB Sentinel** · Documento técnico de referência para continuidade em qualquer máquina ou sessão.

## 1. Stack Tecnológica
| Camada | Tecnologia | Motivo |
|---|---|---|
| Core / Backend | **Rust** (`edition = 2021`, `tokio`) | Memory-safety, concorrência assíncrona multi-instância e binário único (~4 MB) |
| Desktop Shell | **Tauri v2** (WebView2 + `tray-icon`) | Janela nativa no Windows **sem CMD**, **sem Docker**, **sem porta HTTP/`localhost` exposta** |
| Driver PostgreSQL | **`tokio-postgres` + `postgres-native-tls`** | Protocolo nativo PostgreSQL + SChannel TLS no Windows (**zero `libpq.dll` / OpenSSL DLLs**) |
| Cofre de Credenciais | **Windows DPAPI** (`windows-sys` `CryptProtectData`) | Criptografia vinculada ao usuário/máquina Windows em `%LOCALAPPDATA%\pg_reaper\secrets.dat` |
| Frontend | **Vanilla HTML5 / CSS3 / JS** | Sem bundler, zero build de front, leve e embutido no executável |
| Identidade Visual | **DB Sentinel** (`https://dbsentinel.net.br/`) | Deep navy (`#050a14`/`#091224`), glassmorphism, Gold (`#f5a623`), Cyan (`#00d2ff`), Emerald (`#34d399`), Plus Jakarta Sans + JetBrains Mono |

## 2. Mapa de Módulos (`src-tauri/src/`)
| Arquivo | Responsabilidade |
|---|---|
| `main.rs` | Ponto de entrada com `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` (elimina console) |
| `lib.rs` | Inicialização do Tauri v2, **System Tray** (*Abrir PG REAPER / Sair*), close-to-tray e registro de comandos IPC |
| `commands.rs` | Todos os comandos IPC (`get_session`, `login`, `logout`, `get_config`, `get_health`, `get_snapshot`, `get_query_text`, `get_wal`, `start_wal_probe`, `get_wal_probe`, `kill_session`, `drop_replication_slot`, `get_settings_ui`, `save_instance`, `delete_instance`, `save_auth_settings`, `test_instance_connection`) |
| `config.rs` | Config JSON (`%LOCALAPPDATA%\pg_reaper\config.json`), thresholds, `SslMode` e `protected_users` |
| `secrets.rs` | Cofre Windows DPAPI (`secrets.dat`) e resolução de caminhos (`%LOCALAPPDATA%\pg_reaper\`) |
| `sql.rs` | Catálogo read-only de queries PostgreSQL (com `for_role()` trocando LSN entre primary e standby) |
| `db.rs` | Conexão nativa `tokio-postgres` + TLS SChannel (`disable`/`prefer`/`require`), timeouts e conversão JSON |
| `auth.rs` | Login opcional contra o próprio PostgreSQL (auditoria nominal) + lockout após falhas |
| `snapshot.rs` | Coleta paralela multi-instância e classificação em caixas |
| `wal.rs` | Diagnóstico de `pg_wal`, replication slots, archiver, prepared xacts, xmin holders e sonda assíncrona |
| `kill.rs` | `pg_cancel_backend` / `pg_terminate_backend` com barreiras de segurança e auditoria JSONL |
| `slot_drop.rs` | Drop seguro de replication slot (irreversível) com 6 barreiras e auditoria JSONL |

## 3. Frontend (`ui/`)
| Arquivo | Responsabilidade |
|---|---|
| `index.html` | Estrutura principal, SVG escudo/DB Sentinel, tabs (**Triagem**, **WAL**), modal de query, login e modal **Instâncias** |
| `app.css` | Design system DB Sentinel / PG REAPER (tokens CSS, glassmorphism, grid 40px, glows, modais) |
| `app.js` | Interface das telas Triagem e WAL; `api()` roteia chamadas `/api/*` via IPC nativo (`window.__TAURI__.core.invoke`) |
| `settings.js` | Onboarding automático e CRUD visual de instâncias + teste de conexão |

## 4. Regras de Negócio e Segurança
### 4.1 Guardas de Sessão PostgreSQL (Read-Only)
Toda conexão de leitura aplica automaticamente:
- `statement_timeout` curto (padrão `5000 ms`)
- `lock_timeout = 2000`
- `idle_in_transaction_session_timeout = 15000`
- `default_transaction_read_only = on`
- `application_name = 'pg_reaper/ro:<instancia>'` (filtrado nas queries para o app não se listar como carga ativa nem como xmin holder)

### 4.2 Ordem de Precedência da Classificação (Triagem)
A primeira regra que casar define a caixa (sem ambiguidade):
1. **Contenção (`crit`):** há sessões bloqueadas (`pg_blocking_pids`) com espera `>= blockedSeconds` (padrão `5s`).
2. **Saturação (`crit`):** conexões `>= connSaturationPct` (padrão `85%`).
3. **Saturação (`warn`):** sessões `idle in transaction` com tx aberta `>= idleInTxSeconds` (padrão `300s`).
4. **Query rogue (`warn`):** sessões ativas com query rodando `>= longQuerySeconds` (padrão `60s`).
5. **Volume (`info`):** sessões ativas sem nenhuma dominante.
6. **OK (`ok`):** sem sinal de incidente.

### 4.3 Regras de WAL & Sonda de Avanço
- O WAL **realmente retido** por slots é o **`max`**, nunca a soma (slots sobrepostos contam o mesmo WAL uma vez).
- `active = true` **não** garante consumo: a sonda mede `confirmed_flush_lsn` e `restart_lsn` em N amostras.
- Se múltiplos slots parados tiverem o WAL retido crescendo exatamente o que a instância gerou na janela, a heurística aponta **slot ancorado** (sugerindo `heartbeat.interval.ms` em vez de restart).
- Thresholds padrão: slot warn `20 GiB` / crit `50 GiB`; `pg_wal` warn `50 GiB` / crit `100 GiB`; prepared xact `3600s`; `xmin` age `50M`; lag de réplica `10 GiB`.

### 4.4 Barreiras de `kill_session`
- Validação de `mode` (`cancel` ou `terminate`) e `killEnabled` por instância.
- Checagem de `protected_users` (`postgres`, `cloudsqladmin`, `cloudsqlsuperuser`, `rdsadmin`) antes do sinal.
- Enriquecimento via conexão RO para identificar `walsender` e o slot que ele serve.
- `terminate` em `walsender` exige `confirm: true`.
- Toda tentativa (inclusive recusadas) é registrada em `%LOCALAPPDATA%\pg_reaper\audit.jsonl`.

### 4.5 Barreiras de `drop_replication_slot`
1. Usuário autenticado (ou usuário Windows local se login opcional estiver desligado).
2. Instância com `dropEnabled = true` (role com atributo `REPLICATION`).
3. Confirmação digitada exatamente igual ao nome do slot.
4. Leitura **fresca** do slot: precisa existir e estar **inativo**.
5. Se `pg_database_size` do database do slot `> 5 GiB`, exige `acknowledgeOversize: true`.
6. Última barreira: o próprio PostgreSQL recusa drop de slot ativo (`55006`).
7. Auditoria obrigatória em `audit.jsonl`.

## 5. Armazenamento Local (Windows)
- `%LOCALAPPDATA%\pg_reaper\config.json` — instâncias e preferências (**sem senhas**).
- `%LOCALAPPDATA%\pg_reaper\secrets.dat` — senhas cifradas com **Windows DPAPI** (`CurrentUser`).
- `%LOCALAPPDATA%\pg_reaper\audit.jsonl` — log append-only de todas as ações destrutivas/tentativas.
- *Atenção:* como o DPAPI é vinculado à conta Windows, ao trocar de usuário/PC você só precisa recadastrar as senhas no modal **Instâncias**.

## 6. Identidade Visual (DB Sentinel)
- Fundo: `#050a14` com grid sutil `40px × 40px` (`rgba(255,255,255,0.03)`) + radial glow sky/amber.
- Superfícies: `#091224` e glass cards `rgba(13, 23, 44, 0.78)` com `backdrop-filter: blur(12px)` e bordas `rgba(255,255,255,0.08)`.
- Acentos: Gold/Amber (`#f5a623`, gradiente `#fcd34d → #f5a623 → #d97706`), Cyan/Sky (`#00d2ff` / `#38bdf8`), Emerald (`#34d399`).
- Fontes: **Plus Jakarta Sans** (UI/headings) + **JetBrains Mono** (dados técnicos/SQL/PIDs/LSNs).
