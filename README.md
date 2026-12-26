# PG REAPER

> **DB Sentinel** · Cockpit desktop nativo de triagem e remediação PostgreSQL.

Construído em **Rust + Tauri v2 (WebView2 + System Tray)** — **sem Docker**, **sem CMD** e **sem porta HTTP/`localhost` exposta**.

## Recursos principais
- **Triagem ao vivo:** resumo de conexões, *wait events*, sessões ativas, cadeias de bloqueio (`pg_blocking_pids`), *idle in transaction* e *top statements* (`pg_stat_statements`).
- **Classificação automática:** `Contencao` → `Saturacao` → `Query rogue` → `Volume` → `OK`.
- **WAL & Replication Slots:** tamanho de `pg_wal`, slots ativos/inativos, `wal_status`, *archiver*, *prepared xacts*, *xmin holders*, parâmetros críticos e **sonda assíncrona** para diferenciar slot ancorado de consumidor travado.
- **Remediação segura:**
  - `pg_cancel_backend` / `pg_terminate_backend` com trava `protected_users` e aviso extra para `walsender`.
  - Drop de *replication slot* com confirmação digitada, verificação fresca de inatividade, proteção de tamanho (`5 GiB`) e confirmação explícita.
  - Auditoria local em JSONL (`%LOCALAPPDATA%\pg_reaper\audit.jsonl`).
- **Configuração visual:** modal **Instâncias** integrado ao app (abre automaticamente no primeiro uso) — zero YAML manual e senhas cifradas com **Windows DPAPI** (`%LOCALAPPDATA%\pg_reaper\secrets.dat`).
- **System Tray:** fecha para a bandeja do Windows sem abrir console.

## Documentação
- [ARCHITECTURE.md](ARCHITECTURE.md) — stack, mapa de módulos Rust/Tauri, regras de triagem/WAL, barreiras de segurança e identidade visual.
- [HANDOFF.md](HANDOFF.md) — guia passo a passo completo para recriar o ambiente em um novo Windows, estado atual e roadmap.

## Estrutura
```
C:\DB Sentinel\
├─ src-tauri\           # Backend Rust + Tauri v2 (tokio-postgres, SChannel TLS, DPAPI, Tray)
│  ├─ src\
│  ├─ icons\
│  └─ tauri.conf.json
├─ ui\                  # Frontend vanilla HTML/CSS/JS (identidade visual DB Sentinel)
│  ├─ index.html
│  ├─ app.css
│  ├─ app.js
│  └─ settings.js       # Cadastro visual de instâncias e teste de conexão
├─ sql\roles.sql        # Modelo de roles least-privilege (reaper_ro / reaper_killer)
├─ ARCHITECTURE.md      # Arquitetura, regras e design tokens
├─ HANDOFF.md           # Passo a passo para nova máquina e roadmap
├─ run.ps1              # Executa em modo dev
└─ publish.ps1          # Gera pg-reaper.exe + instalador NSIS
```

## Build e execução
**Pré-requisitos:** Rust (`stable-x86_64-pc-windows-msvc`), Visual Studio C++ Build Tools + Windows SDK e Node.js.

- **Desenvolvimento:**
  ```powershell
  .\run.ps1
  ```
- **Release (`.exe` portátil ~4 MB + instalador NSIS ~1,45 MB):**
  ```powershell
  .\publish.ps1
  ```
  - Portátil: `src-tauri\target\release\pg-reaper.exe`
  - Instalador: `src-tauri\target\release\bundle\nsis\PG REAPER_2.0.0_x64-setup.exe`

## Roles recomendadas no PostgreSQL
Consulte [sql/roles.sql](sql/roles.sql) para criar roles com menor privilégio:
- `reaper_ro` (`pg_monitor`, `default_transaction_read_only = on`, `statement_timeout = '5s'`)
- `reaper_killer` (`pg_signal_backend`, opcional)
- Atributo `REPLICATION` apenas se habilitar drop de replication slot.

## Dados locais
- Config: `%LOCALAPPDATA%\pg_reaper\config.json`
- Segredos (DPAPI): `%LOCALAPPDATA%\pg_reaper\secrets.dat`
- Auditoria: `%LOCALAPPDATA%\pg_reaper\audit.jsonl`

---
© [DB Sentinel](https://dbsentinel.net.br/)
