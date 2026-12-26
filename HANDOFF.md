# PG REAPER — Handoff & Guia Passo a Passo (Nova Máquina)

Este guia permite retomar o desenvolvimento e gerar o executável **PG REAPER** do zero em um **novo usuário Windows ou máquina limpa**.

---

## 1. Pré-requisitos no novo Windows
1. **Git** (`winget install --id Git.Git -e`)
2. **GitHub CLI** *(opcional, mas facilita login/push)* (`winget install --id GitHub.cli -e`)
3. **Node.js LTS** (`winget install --id OpenJS.NodeJS.LTS -e`) — usado para rodar o CLI do Tauri v2 (`npx @tauri-apps/cli@2`).
4. **Rust (`x86_64-pc-windows-msvc`)** (`winget install --id Rustlang.Rustup -e`)
5. **Visual Studio Build Tools 2022 com C++ + Windows SDK** (obrigatório para o linker `link.exe`):
   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```
   *(Ou, se já tiver o Visual Studio 2022 Community, abra o Visual Studio Installer → Modificar → marque **Desenvolvimento para desktop com C++**.)*
6. **Microsoft Edge WebView2 Runtime** (já vem pré-instalado no Windows 10/11; se faltar: `winget install --id Microsoft.EdgeWebView2Runtime -e`).

## 2. Clonar e rodar
```powershell
git clone https://github.com/<SEU_USUARIO>/pg-reaper.git
cd pg-reaper

# Modo desenvolvimento (abre a janela desktop nativa)
.\run.ps1

# Build de produção (gera pg-reaper.exe ~4 MB + instalador NSIS ~1,45 MB)
.\publish.ps1
```

Saída do build:
- **Executável portátil único:** `src-tauri\target\release\pg-reaper.exe`
- **Instalador Windows NSIS:** `src-tauri\target\release\bundle\nsis\PG REAPER_2.0.0_x64-setup.exe`

## 3. Configuração inicial no app
Não é necessário editar YAML nem abrir CMD:
1. Abra `pg-reaper.exe`.
2. Na primeira execução (sem instâncias), o modal **Instâncias PostgreSQL · Cofre DPAPI** abre automaticamente.
3. Cadastre:
   - Identificador (`slug`), nome exibido, ambiente (`PROD` ou `HML`).
   - Host, porta, database e `SSL Mode` (`prefer` / `require` / `disable`).
   - Usuário e senha read-only (salva cifrada em `%LOCALAPPDATA%\pg_reaper\secrets.dat`).
   - Opcionalmente habilite **Kill** e/ou **Drop de slot** com credenciais separadas.
4. Clique em **Testar conexão** → **Salvar instância**.
5. *(Opcional)* Ative **Exigir login do Postgres ao abrir** para auditoria nominal em `audit.jsonl`.

## 4. Roles PostgreSQL (Least Privilege)
Use [sql/roles.sql](sql/roles.sql) como base:
- `reaper_ro` → `pg_monitor`, `default_transaction_read_only = on`, `statement_timeout = '5s'`.
- `reaper_killer` → `pg_signal_backend` (opcional, para cancelar/encerrar sessões).
- Atributo `REPLICATION` → somente se quiser habilitar drop de replication slot.

## 5. O que foi feito até aqui (Estado Atual)
- [x] Migração e rebranding completo para **PG REAPER** (identidade visual [DB Sentinel](https://dbsentinel.net.br/)).
- [x] Remoção total do Docker e do fluxo em CMD.
- [x] Reescrita do núcleo PostgreSQL em **Rust + Tauri v2** (`tokio-postgres`, SChannel TLS, Windows DPAPI, System Tray).
- [x] Cadastro visual de instâncias com teste de conexão em tempo real.
- [x] Remoção do código legado .NET e sanitização de referências antigas antes da publicação no GitHub.
- [x] Primeiro build release validado: `pg-reaper.exe` (4,0 MB) e instalador NSIS (1,45 MB) com **0 erros e 0 avisos**.

## 6. Próximos passos sugeridos (Roadmap)
- [ ] Testar o `pg-reaper.exe` contra uma instância PostgreSQL real (Triagem, query completa via `pg_stat_statements`, WAL, sonda de slot, cancel/terminate e drop).
- [ ] Adicionar edição visual de thresholds (`blockedSeconds`, `connSaturationPct`, `slotRetainedWarnBytes`, etc.) no modal **Instâncias**.
- [ ] Permitir visualizar o histórico de auditoria (`audit.jsonl`) dentro de uma aba/modal do próprio app.
- [ ] Adicionar atalho/opção de auto-start com o Windows na bandeja do sistema.
- [ ] Configurar **GitHub Actions** para gerar automaticamente `pg-reaper.exe` e instalador NSIS em cada tag/release.
- [ ] Avaliar suporte a **TLS com verificação de CA customizada** (campo para upload/caminho de `.crt` no modal).

## 7. Solução de problemas rápida
| Problema | Solução |
|---|---|
| `error: linker 'link.exe' not found` | Instale o workload *Desktop development with C++* + Windows SDK (passo 5 dos pré-requisitos). |
| `cargo` não encontrado no PowerShell | Reabra o terminal ou rode `$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`. |
| Erro `28P01` ao testar conexão | Senha inválida ou role sem permissão de login; confira no modal **Instâncias**. |
| `pg_ls_waldir() indisponivel` | A role read-only precisa de `GRANT pg_monitor TO <role>;`. |
| Senhas sumiram após trocar de usuário Windows | Comportamento esperado do Windows DPAPI (`CurrentUser`); recadastre no modal **Instâncias**. |
