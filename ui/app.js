/* PG REAPER — cockpit. Vanilla JS, sem build.
   Convencao de nomes vinda da API:
     - campos de DTO  -> camelCase   (verdict, walMini, maxRetainedBytes)
     - campos de linha -> snake_case (o nome da coluna no SQL: query_age_s, slot_name) */

'use strict';

const S = {
  config: null,
  session: null,       // { authenticated, user, authTarget }
  snapshot: null,
  wal: null,
  perf: null,
  maint: null,
  view: 'triage',
  /** ambiente ativo: 'prod' | 'hml'. Com 11 instancias, filtra a barra antes das pilulas. */
  env: null,
  /** instancia selecionada. Vale para as DUAS telas: escolhe o banco e alterna
   *  Triagem/WAL sem perder o contexto. Nao existe "todas". */
  selected: null,
  autoTimer: null,
  probes: {},          // dbName -> { id, job, timer }
  /** Relogio por tela: cada uma e coletada separado agora, entao staleness e por tela. */
  stamps: { triage: null, wal: null, perf: null, maint: null },
  scopes: { triage: null, wal: null, perf: null, maint: null },
  openPanels: new Set() // lembra quais <details> ficaram abertos entre refreshes
};

const store = {
  get(k, fb) { try { return localStorage.getItem('pgreaper.' + k) ?? fb; } catch { return fb; } },
  set(k, v) { try { localStorage.setItem('pgreaper.' + k, v); } catch { /* modo privado */ } }
};

// ───────────────────────────── util ─────────────────────────────

const $ = (sel, root = document) => root.querySelector(sel);
const esc = s => String(s ?? '').replace(/[&<>"']/g, c =>
  ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

function fmtBytes(n) {
  if (n === null || n === undefined) return '—';
  const neg = n < 0; n = Math.abs(n);
  const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return (neg ? '-' : '') + (i === 0 ? n : n.toFixed(n < 10 ? 2 : 1)) + ' ' + u[i];
}

function fmtDur(s) {
  if (s === null || s === undefined) return '—';
  s = Math.round(s);
  if (s < 60) return s + 's';
  if (s < 3600) return Math.floor(s / 60) + 'm' + String(s % 60).padStart(2, '0') + 's';
  if (s < 86400) return Math.floor(s / 3600) + 'h' + String(Math.floor(s % 3600 / 60)).padStart(2, '0') + 'm';
  return Math.floor(s / 86400) + 'd' + Math.floor(s % 86400 / 3600) + 'h';
}

const fmtNum = n => (n === null || n === undefined) ? '—' : Number(n).toLocaleString('pt-BR');
const fmtTime = iso => iso ? new Date(iso).toLocaleTimeString('pt-BR') : '—';

/** Backup e execucao de DAG sao de outro dia: hora sozinha mentiria. Sai em BRT. */
const fmtDateTime = iso => iso
  ? new Date(iso).toLocaleString('pt-BR', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' })
  : '—';

/** Escala de calor por idade: destaca o que ja passou do limiar sem precisar ler o numero. */
function heat(value, warn, crit) {
  if (value >= crit) return 'hot';
  if (value >= warn) return 'warm';
  return '';
}

function toast(msg, kind = 'info', ms = 6000) {
  const t = document.createElement('div');
  t.className = 'toast ' + kind;
  t.innerHTML = msg;
  $('#toasts').appendChild(t);
  setTimeout(() => t.remove(), ms);
}

async function api(path, opts) {
  // Desktop nativo (Tauri v2): roteia chamadas /api/* via IPC sem expor porta HTTP/localhost.
  if (window.__TAURI__?.core?.invoke) {
    return tauriApi(path, opts);
  }
  const res = await fetch(path, opts);
  const body = await res.json().catch(() => ({}));
  // Sessao expirou no meio do uso (ou o servidor reiniciou): volta pra tela de login
  // em vez de deixar a tela com dado velho e um erro silencioso.
  if (res.status === 401 && !path.startsWith('/api/login')) {
    S.session = null;
    showLogin('Sessao expirada. Autentique de novo.');
  }
  return { ok: res.ok, status: res.status, body };
}

async function tauriApi(path, opts) {
  const invoke = window.__TAURI__.core.invoke;
  const method = (opts?.method || 'GET').toUpperCase();
  const payload = opts?.body ? JSON.parse(opts.body) : {};
  const u = new URL(path, 'http://ipc.local');
  const p = u.pathname;
  let r;

  try {
    if (p === '/api/session') r = await invoke('get_session');
    else if (p === '/api/login' && method === 'POST') r = await invoke('login', { user: payload.user || '', password: payload.password || '' });
    else if (p === '/api/logout' && method === 'POST') r = await invoke('logout');
    else if (p === '/api/config') r = await invoke('get_config');
    else if (p === '/api/health') r = await invoke('get_health');
    else if (p === '/api/snapshot') r = await invoke('get_snapshot', { db: u.searchParams.get('db') || null });
    else if (p === '/api/query-text') r = await invoke('get_query_text', { db: u.searchParams.get('db') || '', queryId: u.searchParams.get('queryId') || '' });
    else if (p === '/api/wal') r = await invoke('get_wal', { db: u.searchParams.get('db') || null });
    else if (p === '/api/wal/probe' && method === 'POST') r = await invoke('start_wal_probe', { req: payload });
    else if (p.startsWith('/api/wal/probe/')) r = await invoke('get_wal_probe', { id: p.slice('/api/wal/probe/'.length) });
    else if (p === '/api/kill' && method === 'POST') r = await invoke('kill_session', { req: payload });
    else if (p === '/api/wal/slot/drop' && method === 'POST') r = await invoke('drop_replication_slot', { req: payload });
    else if (p === '/api/perf') r = await invoke('get_perf', { db: u.searchParams.get('db') || null });
    else if (p === '/api/perf/ext/install' && method === 'POST') r = await invoke('install_extension', { database: payload.database, extension: payload.extension, adminUser: payload.adminUser || null, adminPassword: payload.adminPassword || null });
    else if (p === '/api/perf/bloat/table') r = await invoke('measure_table_bloat', { database: u.searchParams.get('db') || '', schema: u.searchParams.get('schema') || '', table: u.searchParams.get('table') || '' });
    else if (p === '/api/perf/bloat/index') r = await invoke('measure_index_bloat', { database: u.searchParams.get('db') || '', schema: u.searchParams.get('schema') || '', indexName: u.searchParams.get('indexName') || '' });
    else if (p === '/api/perf/vacuum' && method === 'POST') r = await invoke('start_vacuum_job', { req: payload });
    else if (p === '/api/perf/index/create' && method === 'POST') r = await invoke('start_create_index_job', { req: payload });
    else if (p === '/api/perf/index/drop' && method === 'POST') r = await invoke('drop_unused_index', { req: payload });
    else if (p === '/api/perf/hypopg/test' && method === 'POST') r = await invoke('test_hypopg_custom', { req: payload });
    else if (p === '/api/perf/jobs') r = await invoke('list_perf_jobs', { database: u.searchParams.get('db') || '' });
    else if (p.startsWith('/api/perf/job/')) r = await invoke('get_perf_job', { id: p.slice('/api/perf/job/'.length) });
    else return { ok: false, status: 404, body: { error: 'rota nao suportada no modo desktop: ' + p } };
  } catch (err) {
    return { ok: false, status: 500, body: { error: String(err), message: String(err) } };
  }

  if (r.status === 401 && !p.startsWith('/api/login')) {
    S.session = null;
    showLogin('Sessao expirada. Autentique de novo.');
  }
  return { ok: r.status >= 200 && r.status < 300, status: r.status, body: r.body };
}

const jsonPost = (path, payload) => api(path, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify(payload)
});

/** <details> que lembra se estava aberto — refresh nao fecha o painel que voce abriu. */
function panel(key, title, count, boxTag, inner, defaultOpen = false) {
  const open = S.openPanels.has(key) || (defaultOpen && !S.openPanels.has('!' + key));
  return `<details class="panel" data-key="${esc(key)}"${open ? ' open' : ''}>
    <summary>${esc(title)} <span class="count">${count}</span>
      ${boxTag ? `<span class="tag box-tag">${esc(boxTag)}</span>` : ''}</summary>
    <div class="panel-body">${inner}</div>
  </details>`;
}

/** Painel vindo do backend pode estar indisponivel (extensao ausente, permissao). */
function panelData(p) {
  if (!p) return { rows: [], note: '<div class="empty">sem dados</div>' };
  if (p.unavailable) return { rows: [], note: `<div class="unavailable">indisponivel — ${esc(p.reason || '')}</div>` };
  return { rows: p.data || [], note: null };
}

/**
 * Coluna de origem. Nenhum servico da frota seta application_name — o nome real vem do
 * sqlcommenter do Datadog (ddps=), que o SQL extrai em dd_service. Prefere o servico;
 * cai para application_name; e diz "sem origem" em vez de mentir "(sem app_name)".
 */
function origin(service, appName, client) {
  const app = appName && appName !== '(sem app_name)' ? appName : null;
  const main = service || app;
  const sub = [service && app ? app : null, client].filter(Boolean).join(' · ');
  return (main ? `<b>${esc(main)}</b>` : '<span class="muted">sem origem</span>') +
         (sub ? `<div class="muted">${esc(sub)}</div>` : '');
}

// ─────────────────────── copiar query completa ───────────────────────

/**
 * A tela mostra a query truncada de proposito (200/240 chars) para a tabela caber.
 * Medido em PROD: as queries do pg_stat_statements vao de 329 a 4.328 chars nas 12 do
 * topo, com maximo de ~46 KB — o corte esconde quase tudo. Este botao entrega o texto
 * inteiro que o servidor mandou, com duas linhas de contexto em comentario SQL para o
 * trecho colado se explicar sozinho (e continuar valido para colar no psql).
 */
function copyBtn(kind, dbName, key) {
  const args = `'${esc(kind)}','${esc(dbName)}','${esc(String(key))}'`;
  return `<button class="btn tiny copy-btn" title="copiar a query completa para a area de transferencia"
      onclick="copyQuery(${args},this)">copiar</button>` +
    `<button class="btn tiny" title="abrir a query completa para ler e selecionar"
      onclick="showQuery(${args})">ver</button>`;
}

/**
 * Visor da query completa. Existe por dois motivos:
 *  1. A Clipboard API depende de gesto real do usuario e de permissao do navegador —
 *     quando ela e negada, sem isto nao havia NENHUM jeito de pegar o texto.
 *  2. Ler 3,7 KB de SQL numa celula de tabela e impossivel de qualquer forma.
 * O texto ja vem selecionado: Ctrl+C funciona sem depender de permissao nenhuma.
 */
/**
 * Texto integral da query, buscando no servidor quando o vivo veio cortado.
 *
 * pg_stat_activity.query e cortado pelo SERVIDOR em track_activity_query_size — 1 kB em
 * Medido em diferentes instancias (ex.: 1 kB vs 4 kB). Quem so lia r.query_full recebia um SQL
 * que termina no meio de um predicado. O texto inteiro esta no pg_stat_statements sob o
 * mesmo query_id; /api/query-text vai buscar (medido: recupera 98,5% a 100% das cortadas).
 *
 * So busca quando o SQL marcou a linha como cortada — o resto sai direto do snapshot.
 * Devolve { sql, recovered, failed }.
 */
async function fullText(kind, dbName, r) {
  const live = r.query_full || r.query || '';
  if (kind === 'top' || !r.query_truncated || !r.query_id) return { sql: live, recovered: false };
  if (r._recovered) return { sql: r._recovered, recovered: true };

  const q = `/api/query-text?db=${encodeURIComponent(dbName)}&queryId=${encodeURIComponent(r.query_id)}`;
  let ok, body;
  try { ({ ok, body } = await api(q)); }
  catch (e) { return { sql: live, recovered: false, failed: String(e.message || e) }; }

  // Recuperacao que nao rende texto maior nao e recuperacao: o pgss pode ter o mesmo
  // trecho, e afirmar "completo" sem ganho seria mentir na direcao perigosa.
  if (!ok || !body.queryFull || body.queryFull.length <= live.length)
    return { sql: live, recovered: false, failed: (!ok && body.error) || null };

  r._recovered = body.queryFull;
  return { sql: body.queryFull, recovered: true };
}

async function showQuery(kind, dbName, key) {
  const r = findRow(kind, dbName, key);
  if (!r) { toast('linha nao encontrada — atualize o card', 'err'); return; }

  const info = await fullText(kind, dbName, r);
  const head = copyHeader(kind, dbName, r, info);
  const text = [...head, info.sql].join('\n');

  $('#qv-title').textContent = kind === 'top' ? `queryid ${r.queryid}` : `pid ${r.pid}`;
  $('#qv-meta').textContent = head.map(h => h.replace(/^--\s*/, '')).join('\n');
  $('#qv-size').textContent = `${fmtNum(info.sql.length)} caracteres`;
  const ta = $('#qv-text');
  ta.value = text;
  $('#qv').hidden = false;
  ta.focus();
  ta.select();
}
window.showQuery = showQuery;

function hideQuery() { $('#qv').hidden = true; }
window.hideQuery = hideQuery;

async function copyFromViewer(btn) {
  const ta = $('#qv-text');
  ta.select();
  try { await navigator.clipboard.writeText(ta.value); btn.textContent = 'copiado'; }
  catch { btn.textContent = 'use Ctrl+C'; }
  setTimeout(() => { btn.textContent = 'copiar'; }, 1800);
}
window.copyFromViewer = copyFromViewer;

/**
 * Diz quanto ficou escondido, para o truncamento nao parecer a query inteira.
 * Dois cortes diferentes acontecem e a celula precisa distinguir:
 *   - o da TELA (200/240 chars), que o botao "ver" desfaz na hora;
 *   - o do SERVIDOR (track_activity_query_size), que so o pg_stat_statements desfaz.
 */
function queryTail(r, kind, dbName) {
  const full = (r.query_full || '').length;
  const shown = (r.query || '').length;
  const key = kind === 'top' ? r.queryid : r.pid;

  // Dois cortes diferentes acontecem, e mostrar os dois lado a lado ("+783 chars" +
  // "cortado") confundia mais que informava: um é da TELA, o outro do SERVIDOR.
  // Agora há UM selo, e ele é clicável — abre o texto integral. O sinal deixa de ser
  // "está quebrado" e passa a ser "clique para ver inteiro", que é a verdade: a
  // recuperação pelo pg_stat_statements funciona na maioria dos casos.
  if (full <= shown && !r.query_truncated) return '';

  const label = r.query_truncated ? 'ver completo' : `+${fmtNum(full - shown)} chars`;
  const title = r.query_truncated
    ? `A tela mostra ${fmtNum(shown)} de ${fmtNum(r.query_bytes)} bytes, e o servidor cortou o `
      + `proprio texto vivo em ${fmtNum(r.query_bytes)} bytes (track_activity_query_size). `
      + `Clique para abrir o texto integral, recuperado do pg_stat_statements.`
    : `A tela mostra ${fmtNum(shown)} de ${fmtNum(full)} chars. Clique para abrir o texto integral.`;

  return `<button class="q-more${r.query_truncated ? ' cut' : ''}" title="${esc(title)}"
    onclick="showQuery('${esc(kind)}','${esc(dbName)}','${esc(String(key))}')">${label}</button>`;
}

function findRow(kind, dbName, key) {
  if (kind === 'top') {
    const d = (S.snapshot?.databases || []).find(x => x.name === dbName);
    return (d?.topStatements?.data || []).find(r => String(r.queryid) === key);
  }
  const d = (S.snapshot?.databases || []).find(x => x.name === dbName);
  return (d?.activeSessions?.data || []).find(r => String(r.pid) === key);
}

/**
 * Cabecalho em comentario SQL. Alem de identificar a origem, e onde o texto colado
 * confessa a propria procedencia: se veio do pg_stat_statements, quem le tres dias
 * depois precisa saber que as constantes viraram $1 e que aquele nao e necessariamente
 * o texto daquela execucao.
 */
function copyHeader(kind, dbName, r, info = {}) {
  const inst = dbMeta(dbName).label || dbName;
  const svc = r.dd_service || (r.application_name !== '(sem app_name)' ? r.application_name : null);

  if (kind === 'top') {
    return [
      `-- PG REAPER · ${inst} / ${r.datname}${svc ? ' · ' + svc : ''}`,
      `-- queryid=${r.queryid} · ${fmtNum(r.calls)} chamadas · total ${fmtNum(Math.round(r.total_ms / 1000))}s` +
      ` · media ${fmtNum(r.mean_ms)}ms · hit ${r.hit_pct ?? '—'}%`,
      '-- texto do pg_stat_statements: normalizado, constantes aparecem como $1, $2'
    ];
  }

  const head = [
    `-- PG REAPER · ${inst} · pid ${r.pid} · ${r.usename}${svc ? ' / ' + svc : ''}`,
    `-- ativa ha ${fmtDur(r.query_age_s)} · wait ${r.wait_type}`
  ];

  if (info.recovered) {
    head.push(
      `-- texto completo recuperado do pg_stat_statements (queryid=${r.query_id}): o servidor` +
      ` cortou o texto vivo em ${fmtNum(r.query_bytes)} bytes por track_activity_query_size`,
      '-- normalizado: constantes aparecem como $1, $2, e o texto e o representativo do' +
      ' queryid, nao necessariamente o desta execucao'
    );
  } else if (r.query_truncated) {
    head.push(
      `-- ATENCAO: texto CORTADO em ${fmtNum(r.query_bytes)} bytes pelo servidor` +
      ` (track_activity_query_size). O SQL abaixo esta incompleto.` +
      (info.failed ? ` Recuperacao pelo pg_stat_statements falhou: ${info.failed}` : '')
    );
  }
  return head;
}

async function copyQuery(kind, dbName, key, btn) {
  const r = findRow(kind, dbName, key);
  if (!r) { toast('linha nao encontrada — atualize o card', 'err'); return; }

  const info = await fullText(kind, dbName, r);
  const text = [...copyHeader(kind, dbName, r, info), info.sql].join('\n');

  const done = ok => {
    if (!btn) return;
    btn.textContent = ok ? 'copiado' : 'falhou';
    btn.classList.toggle('copied', ok);
    setTimeout(() => { btn.textContent = 'copiar'; btn.classList.remove('copied'); }, 1600);
  };

  try {
    // localhost conta como secure context, entao a Clipboard API esta disponivel —
    // mas ela ainda exige gesto real do usuario e pode ser negada por permissao.
    // O await do /api/query-text acima gasta parte da janela de ativacao do gesto;
    // se ela expirar, o catch abaixo entrega o texto pelo visor do mesmo jeito.
    await navigator.clipboard.writeText(text);
    done(true);
    toast(`query copiada — ${fmtNum(info.sql.length)} caracteres` +
          (info.recovered ? ' (texto completo do pg_stat_statements)' : ''), 'ok', 3500);
  } catch {
    // Negada: abre o visor com o texto ja selecionado. Nunca deixa o operador
    // sem caminho para pegar a query.
    done(false);
    await showQuery(kind, dbName, key);
    toast('o navegador bloqueou a copia automatica — texto aberto e selecionado, use Ctrl+C', 'info', 9000);
  }
}
window.copyQuery = copyQuery;

function emptyOr(rows, note, html, emptyMsg) {
  if (note) return note;
  if (!rows.length) return `<div class="empty">${esc(emptyMsg)}</div>`;
  return html();
}

// ───────────────────────────── boot ─────────────────────────────

async function boot() {
  document.querySelectorAll('.tab').forEach(b => b.onclick = () => switchView(b.dataset.view));
  $('#refresh').onclick = refreshFleet;
  $('#refresh').title = 'atualiza a tela ativa em TODAS as instancias (mantem a barra de cima honesta)';
  $('#auto').onchange = e => setAuto(Number(e.target.value));
  $('#logout').onclick = doLogout;
  $('#login-form').onsubmit = doLogin;

  // Logo do topbar reaproveitado na tela de login — um SVG inline, sem duplicar markup.
  const logo = $('.brand svg');
  if (logo) {
    const c = logo.cloneNode(true);
    c.removeAttribute('id');
    c.setAttribute('width', '116'); c.setAttribute('height', '38');
    $('#login-brand').appendChild(c);
  }

  document.addEventListener('keydown', e => {
    if (e.key === 'Escape' && !$('#qv').hidden) hideQuery();
  });

  document.addEventListener('toggle', e => {
    const d = e.target;
    if (!d.matches || !d.matches('details.panel')) return;
    const key = d.dataset.key;
    if (d.open) { S.openPanels.add(key); S.openPanels.delete('!' + key); }
    else { S.openPanels.delete(key); S.openPanels.add('!' + key); }
  }, true);

  const sess = await api('/api/session');
  S.session = sess.body || {};

  // Primeiro uso sem instancias: abre direto o cadastro visual (zero YAML, zero CMD).
  if (S.session.hasDatabases === false) {
    if (typeof showSettings === 'function') showSettings(true);
    return;
  }
  if (!S.session.authenticated) { showLogin(); return; }
  await start();
}

/** Tudo que só faz sentido com sessão válida. */
async function start(preferredDb = null) {
  hideLogin();
  const cfg = await api('/api/config');
  if (!cfg.ok) { toast('falha ao ler configuracao', 'err', 0); return; }
  S.config = cfg.body;

  $('#whoami').hidden = false;
  $('#who-user').textContent = S.config.user || S.session?.user || '?';
  $('#logout').hidden = S.session?.requireLogin === false;

  const dbs = S.config.databases || [];
  if (dbs.length === 0) {
    $('#triage-grid').innerHTML = '<div class="banner info">Nenhuma instância configurada ainda. Clique em <b>Instâncias</b> para adicionar seu primeiro PostgreSQL.</div>';
    if (typeof showSettings === 'function') showSettings(true);
    return;
  }
  const preferred = preferredDb ? dbs.find(d => d.name === preferredDb) : null;
  const envs = [...new Set(dbs.map(d => d.env))];
  const savedEnv = store.get('env', null);
  S.env = preferred
    ? preferred.env
    : (envs.includes(savedEnv) ? savedEnv : (envs.includes('prod') ? 'prod' : envs[0]));

  const inEnv = dbs.filter(d => d.env === S.env).map(d => d.name);
  const saved = store.get('selected', null);
  S.selected = preferred
    ? preferred.name
    : (inEnv.includes(saved) ? saved : inEnv[0]);

  store.set('env', S.env);
  store.set('selected', S.selected);

  S.view = ['triage', 'wal', 'perf'].includes(store.get('view', '')) ? store.get('view') : 'triage';
  applyView();
  renderFleet();

  checkHealth();
  await loadAll(true);
  if (S.view === 'perf') refreshDb(S.selected);
}
window.start = start;

// ───────────────────────────── login ─────────────────────────────

function showLogin(msg) {
  $('#login-scrim').hidden = false;
  $('#whoami').hidden = true;
  clearInterval(S.autoTimer); S.autoTimer = null;
  if (msg) loginMsg(msg, 'info');
  setTimeout(() => $('#login-user').focus(), 60);
}

function hideLogin() {
  $('#login-scrim').hidden = true;
  $('#login-pass').value = '';
  $('#login-msg').hidden = true;
}

function loginMsg(text, kind = 'err') {
  const el = $('#login-msg');
  el.className = 'login-msg' + (kind === 'info' ? ' info' : '');
  el.textContent = text;
  el.hidden = false;
}

async function doLogin(e) {
  e.preventDefault();
  const btn = $('#login-btn');
  const user = $('#login-user').value.trim();
  const password = $('#login-pass').value;
  if (!user || !password) { loginMsg('Informe usuario e senha.'); return; }

  btn.disabled = true; btn.textContent = 'validando no Postgres…';
  const r = await jsonPost('/api/login', { user, password });
  btn.disabled = false; btn.textContent = 'Entrar';

  if (!r.ok) { loginMsg(r.body.message || 'Falha no login.'); $('#login-pass').select(); return; }

  S.session = { authenticated: true, user: r.body.user, authTarget: S.session?.authTarget };
  toast(`autenticado como <b>${esc(r.body.user)}</b>`, 'ok');
  await start();
}

async function doLogout() {
  await jsonPost('/api/logout', {});
  S.session = null; S.config = null; S.snapshot = null; S.wal = null; S.maint = null;
  $('#triage-grid').innerHTML = '';
  $('#wal-grid').innerHTML = '';
  $('#maint-grid').innerHTML = '';
  $('#maint-banners').innerHTML = '';
  $('#fleet').innerHTML = '';
  $('#stamp').textContent = '—';
  showLogin('Sessao encerrada.');
}

function applyView() {
  document.querySelectorAll('.tab').forEach(b => b.classList.toggle('active', b.dataset.view === S.view));
  $('#view-triage').hidden = S.view !== 'triage';
  $('#view-wal').hidden = S.view !== 'wal';
  $('#view-perf').hidden = S.view !== 'perf';
  $('#view-maint').hidden = S.view !== 'maint';
}

function switchView(view) {
  S.view = view;
  store.set('view', view);
  applyView();
  renderStamp();
  render();
  if (view === 'maint' && !S.maint) refreshFleet();
  if (view === 'perf' && S.selected && !((S.perf?.databases || []).some(d => d.name === S.selected))) {
    refreshDb(S.selected);
  }
}

function selectDb(name) {
  S.selected = name;
  store.set('selected', name);
  render();
  if (S.view === 'perf' && !((S.perf?.databases || []).some(d => d.name === name))) {
    refreshDb(name);
  }
}
window.selectDb = selectDb;

/** Trocar de ambiente escolhe a primeira instancia dele — nunca fica sem seleção. */
function selectEnv(env) {
  if (S.env === env) return;
  S.env = env;
  store.set('env', env);
  const first = (S.config?.databases || []).find(d => d.env === env);
  if (first) { S.selected = first.name; store.set('selected', first.name); }
  render();
}
window.selectEnv = selectEnv;

/** Auto-refresh e escopado na instancia selecionada: repetir 11 instancias a cada 10s
 *  seria carga constante em PROD, exatamente o que o "nao e consumer" quer evitar. */
function setAuto(seconds) {
  clearInterval(S.autoTimer);
  S.autoTimer = null;
  if (seconds > 0) S.autoTimer = setInterval(() => { if (S.selected) refreshDb(S.selected); }, seconds * 1000);
}

/**
 * Custo de coleta e a razao de existirem tres niveis de refresh.
 *
 * A frota tem 11 instancias e cada tela e ~6 queries de catalogo por instancia. Buscar
 * tudo nas duas telas sao ~130 queries em PROD por clique. Como so um card fica visivel,
 * quase tudo isso e desperdicio.
 *
 *   loadAll()        boot: as duas telas, frota inteira. Roda UMA vez, para a barra de
 *                    instancias nascer com a severidade de Triagem e de WAL em todas.
 *   refreshFleet()   botao "Atualizar" do topo: so a tela ATIVA, frota inteira.
 *                    Mantem a barra honesta sem pagar a outra tela. ~metade do custo.
 *   refreshDb(name)  botao no card e auto-refresh: so a tela ativa, so aquela instancia.
 *                    ~1/22 do custo original. E o caminho do dia a dia.
 */
async function loadAll(force) {
  if (S.snapshot && S.wal && !force) return render();
  setBusy(true);
  const [snap, wal] = await Promise.all([api('/api/snapshot'), api('/api/wal')]);
  setBusy(false);

  if (snap.ok) { S.snapshot = snap.body; S.stamps.triage = snap.body.generatedAt; }
  else toast('falha no snapshot', 'err');
  if (wal.ok) { S.wal = wal.body; S.stamps.wal = wal.body.generatedAt; }
  else toast('falha ao ler WAL', 'err');

  renderStamp();
  render();
  Object.keys(S.probes).forEach(renderProbe);
}

/** Botao do topo: tela ativa, frota inteira. */
async function refreshFleet() {
  setBusy(true);
  const ok = await fetchView(S.view, null);
  setBusy(false);
  if (!ok) toast('falha ao atualizar a frota', 'err');
  renderStamp();
  render();
}

/** Botao do card e auto-refresh: tela ativa, uma instancia. */
async function refreshDb(name) {
  const btn = $('#cardrefresh-' + CSS.escape(name));
  if (btn) { btn.disabled = true; btn.textContent = '…'; }
  const ok = await fetchView(S.view, name);
  if (!ok) toast(`falha ao atualizar ${esc(name)}`, 'err');
  renderStamp();
  render();                       // recria o card, e com ele o botao
  Object.keys(S.probes).forEach(renderProbe);
}
window.refreshDb = refreshDb;

/**
 * Busca uma tela e faz merge por nome. Escopado, so a instancia pedida e substituida —
 * o resto do que ja estava carregado continua valendo.
 */
const VIEW_API = { triage: '/api/snapshot', wal: '/api/wal', perf: '/api/perf', maint: '/api/maintenance' };
const VIEW_KEY = { triage: 'snapshot', wal: 'wal', perf: 'perf', maint: 'maint' };

async function fetchView(view, only) {
  const path = VIEW_API[view] + (only ? '?db=' + encodeURIComponent(only) : '');
  const r = await api(path);
  if (!r.ok) return false;

  const key = VIEW_KEY[view];
  const incoming = r.body.databases || [];

  if (!only || !S[key]) {
    S[key] = r.body;
  } else {
    const byName = new Map(S[key].databases.map(d => [d.name, d]));
    incoming.forEach(d => byName.set(d.name, d));
    // Preserva a ordem do config, nao a ordem de chegada.
    const order = (S.config?.databases || []).map(d => d.name);
    S[key].databases = order.map(n => byName.get(n)).filter(Boolean);
    // Saude do Airflow e da instancia do Airflow, nao do banco: vem em toda resposta
    // e o merge escopado tem de aceitar a versao nova, senao congela no valor do boot.
    if (r.body.airflow) S[key].airflow = r.body.airflow;
  }

  S.stamps[view] = r.body.generatedAt;
  S.scopes[view] = only;
  return true;
}

function setBusy(on) {
  const b = $('#refresh');
  b.disabled = on;
  b.textContent = on ? 'coletando…' : 'Atualizar';
}

const VIEW_NAME = { triage: 'triagem', wal: 'wal', perf: 'perf', maint: 'manut' };

/** Um relogio por tela: a ativa em destaque, as outras apagadas — staleness visivel. */
function renderStamp() {
  const order = [S.view, ...Object.keys(VIEW_NAME).filter(v => v !== S.view)];
  const parts = order
    .filter(v => S.stamps[v])
    .map(v => v === S.view
      ? `${VIEW_NAME[v]} ${fmtTime(S.stamps[v])}`
      : `<span class="muted">${VIEW_NAME[v]} ${fmtTime(S.stamps[v])}</span>`);
  $('#stamp').innerHTML = parts.length ? parts.join(' · ') : '—';
}

async function checkHealth() {
  const dot = $('#health-dot'), text = $('#health-text');
  const r = await api('/api/health');
  if (!r.ok) { dot.className = 'health-dot bad'; text.textContent = 'health falhou'; return; }
  const bad = (r.body.databases || []).filter(d => !d.ok);
  dot.className = 'health-dot ' + (bad.length ? 'bad' : 'ok');
  text.textContent = bad.length ? `${bad.length} banco(s) inacessivel(is)` : 'bancos acessiveis';
  $('#health').title = (r.body.databases || [])
    .map(d => `${d.label}: ${d.ok ? d.ms + 'ms' : d.error}`).join('\n');

  if (bad.length) {
    const hint = bad.find(d => d.hint)?.hint;
    banner('triage-banners', 'err',
      `<b>${bad.length} banco(s) inacessivel(is):</b> ${bad.map(d => esc(d.label)).join(', ')}.` +
      (hint ? `<br>${esc(hint)}` : ''));
  }
}

function banner(containerId, kind, html) {
  const c = $('#' + containerId);
  const div = document.createElement('div');
  div.className = 'banner ' + kind;
  div.innerHTML = html;
  c.appendChild(div);
}

// ───────────────────── barra de instancias (frota) ─────────────────────

const LEVEL_RANK = { crit: 4, warn: 3, info: 2, ok: 1, unknown: 0 };
const worstOf = (...levels) =>
  levels.filter(Boolean).sort((a, b) => (LEVEL_RANK[b] ?? 0) - (LEVEL_RANK[a] ?? 0))[0] ?? 'unknown';

/**
 * Cada pilula carrega a severidade das duas telas ao mesmo tempo, entao a barra
 * substitui a antiga grade de 3 cards como visao de frota — sem o aperto.
 */
function renderFleet() {
  const all = S.config?.databases || [];
  if (!all.length) { $('#fleet').innerHTML = ''; return; }

  const snapBy = new Map((S.snapshot?.databases || []).map(d => [d.name, d]));
  const walBy = new Map((S.wal?.databases || []).map(d => [d.name, d]));
  const perfBy = new Map((S.perf?.databases || []).map(d => [d.name, d]));
  // Manutencao nao vem no boot (ver switchView): ate a primeira visita este mapa
  // fica vazio e a pilula simplesmente nao mostra o terceiro selo.
  const maintBy = new Map((S.maint?.databases || []).map(d => [d.name, d]));

  // Segmento de ambiente primeiro: com 11 instancias, mostrar todas as pilulas
  // de uma vez vira mural. So aparece se houver mais de um ambiente configurado.
  const envs = [...new Set(all.map(d => d.env))].sort((a, b) => a === 'prod' ? -1 : b === 'prod' ? 1 : 0);
  const seg = envs.length < 2 ? '' : `<div class="envseg">${envs.map(e => {
    const n = all.filter(d => d.env === e).length;
    return `<button data-env="${esc(e)}" class="${S.env === e ? 'active' : ''}"
              onclick="selectEnv('${esc(e)}')">${esc(e)}<span class="n">${n}</span></button>`;
  }).join('')}</div><div class="fleet-sep"></div>`;

  const dbs = all.filter(d => d.env === S.env);

  const pills = dbs.map(db => {
    const s = snapBy.get(db.name), w = walBy.get(db.name), pf = perfBy.get(db.name), m = maintBy.get(db.name);
    const sLevel = s?.error ? 'unknown' : (s?.verdict?.level ?? 'unknown');
    const wLevel = w?.error ? 'unknown' : (w?.verdict?.level ?? 'unknown');
    const pfLevel = pf?.error ? 'unknown' : (pf?.verdict?.level ?? null);
    const mLevel = m?.verdict?.level ?? null;
    const level = worstOf(sLevel, wLevel, pfLevel, mLevel);

    const conn = s?.summary ? `${fmtNum(s.summary.total)}/${fmtNum(s.summary.maxConn)}` : '—';
    const retained = w?.totals ? fmtBytes(w.totals.maxRetainedBytes) : '—';

    return `<button class="pill lv-${level}${S.selected === db.name ? ' active' : ''}"
              onclick="selectDb('${esc(db.name)}')" title="${esc(db.label)}">
      <span>
        <span class="nm">${esc(db.label)}</span>
        <span class="sub">
          <span class="mini ${sLevel}">${esc(s?.verdict?.box ?? '—')}</span>
          <span class="mini ${wLevel}">WAL ${esc(wLevel === 'ok' ? 'ok' : wLevel)}</span>
          ${pfLevel ? `<span class="mini ${pfLevel}">PRF ${esc(pfLevel === 'ok' ? 'ok' : (pf?.verdict?.boxLabel || pfLevel))}</span>` : ''}
          ${mLevel ? `<span class="mini ${mLevel}" title="manutencao: ${esc(m?.verdict?.box || '')}">MNT ${esc(mLevel === 'ok' ? 'ok' : mLevel)}</span>` : ''}
        </span>
      </span>
      <span class="num">${conn}<br>${retained}</span>
    </button>`;
  }).join('');

  $('#fleet').innerHTML = seg + `<div class="fleet-pills">${pills}</div>`;
}

/** Uma instancia por vez, sempre. */
const visible = list => (list || []).filter(d => d.name === S.selected);

// ───────────────────────── render das telas ─────────────────────────

const VIEW_GRID = { triage: '#triage-grid', wal: '#wal-grid', perf: '#perf-grid', maint: '#maint-grid' };
const VIEW_CARD = { triage: cardTriage, wal: cardWal, perf: d => (typeof window.cardPerf === 'function' ? window.cardPerf(d) : ''), maint: cardMaint };

function render() {
  renderFleet();
  const grid = $(VIEW_GRID[S.view]);
  const src = S[VIEW_KEY[S.view]]?.databases;
  grid.innerHTML = visible(src).map(VIEW_CARD[S.view]).join('') || emptyState();
  if (S.view === 'maint') renderAirflowBanner();
}

const emptyState = () =>
  `<div class="banner warn">Sem dados para a instancia selecionada. Clique em <b>Atualizar</b>.</div>`;

/** Config da instancia (env, dropEnabled) — o snapshot/wal nao carrega isso. */
const dbMeta = name => (S.config?.databases || []).find(d => d.name === name) || {};

/**
 * Refresh do card: recoleta SO esta instancia e SO a tela ativa. E o caminho barato
 * (~1/22 do custo de varrer a frota nas duas telas) e o que o plantao usa de fato,
 * porque quem esta olhando um card quer aquele card.
 */
function cardRefresh(name) {
  return `<button class="btn tiny card-refresh" id="cardrefresh-${esc(name)}"
    onclick="refreshDb('${esc(name)}')"
    title="recoleta so esta instancia, so a tela atual">atualizar</button>`;
}

/** HML precisa ser obvio antes de alguem clicar em kill ou drop. */
function envBadge(name) {
  const env = dbMeta(name).env || 'prod';
  return `<span class="env-badge ${esc(env)}">${esc(env)}</span>`;
}

function cardTriage(d) {
  if (d.error) return `<section class="card lv-unknown">
    <div class="card-head"><span class="name">${esc(d.label)}</span>
      <span class="spacer"></span><span class="badge unknown">ERRO</span></div>
    <div class="card-error">${esc(d.error)}</div></section>`;

  const v = d.verdict || {};
  const s = d.summary || {};
  const t = S.config.thresholds;
  const connCls = s.connPct >= t.connSaturationPct ? 'crit' : s.connPct >= t.connSaturationPct * 0.8 ? 'warn' : '';
  const wm = d.walMini?.data;

  const metrics = `<div class="metrics">
    <span class="m ${connCls}"><span class="k">conns</span> <b>${fmtNum(s.total)}/${fmtNum(s.maxConn)}</b> (${s.connPct ?? 0}%)</span>
    <span class="m"><span class="k">ativas</span> <b>${fmtNum(s.active)}</b></span>
    <span class="m ${s.idleInTx > 0 ? 'warn' : ''}"><span class="k">idle-in-tx</span> <b>${fmtNum(s.idleInTx)}</b></span>
    <span class="m"><span class="k">idle</span> <b>${fmtNum(s.idle)}</b></span>
    ${wm ? `<span class="m ${wm.level === 'crit' ? 'crit' : wm.level === 'warn' ? 'warn' : ''}">
        <span class="k">WAL retido</span> <b>${fmtBytes(wm.maxRetainedBytes)}</b>
        <span class="k">(${wm.slots} slot${wm.slots === 1 ? '' : 's'}${wm.inactiveSlots ? ', ' + wm.inactiveSlots + ' inativo' : ''})</span></span>` : ''}
    <span class="m"><span class="k">pg</span> <b>${esc((s.serverVersion || '').split(' ')[0])}</b></span>
  </div>`;

  return `<section class="card lv-${v.level || 'unknown'}">
    <div class="card-head">
      <span class="name">${esc(d.label)}</span>
      <span class="sub">${esc(d.name)} · ${d.durationMs}ms</span>
      <span class="spacer"></span>
      ${cardRefresh(d.name)}
      ${envBadge(d.name)}
      ${d.killEnabled ? "" : '<span class="tag">somente leitura</span>'}
      <span class="badge ${v.level || 'unknown'}">${esc(v.box || '?')}</span>
    </div>
    ${metrics}
    <div class="reasons">${(v.reasons || []).map(esc).join(' · ')}${wm?.note ? ' · <span class="warm">WAL: ' + esc(wm.note) + '</span>' : ''}</div>
    ${panelWaits(d)}
    ${panelActive(d)}
    ${panelBlocking(d)}
    ${panelIdleTx(d)}
    ${panelTopStatements(d)}
  </section>`;
}

function panelWaits(d) {
  const { rows, note } = panelData(d.waits);
  const body = emptyOr(rows, note,
    () => `<div class="waits">${rows.map(r =>
      `<span class="wait-chip">${esc(r.wait_type)} <b>${fmtNum(r.backends)}</b></span>`).join('')}</div>`,
    'nenhum backend ativo');
  return panel(d.name + ':waits', 'Wait events', rows.length ? '' : '', 'Saturacao / Volume', body, true);
}

function panelActive(d) {
  const { rows, note } = panelData(d.activeSessions);
  const t = S.config.thresholds;
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>pid</th><th>usuario</th><th>origem</th><th class="num">idade</th>
      <th>wait</th><th>query</th><th></th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td class="pid">${r.pid}</td>
      <td>${esc(r.usename)}</td>
      <td>${origin(r.dd_service, r.application_name, r.client)}</td>
      <td class="num ${heat(r.query_age_s, t.longQuerySeconds, t.longQuerySeconds * 5)}">${fmtDur(r.query_age_s)}</td>
      <td>${esc(r.wait_type)}${r.wait_event ? '<div class="muted">' + esc(r.wait_event) + '</div>' : ''}</td>
      <td class="q">${esc(r.query)}${queryTail(r, 'active', d.name)}</td>
      <td class="actions">${copyBtn('active', d.name, r.pid)}${killButtons(d, r.pid)}</td>
    </tr>`).join('')}</tbody></table>`, 'nenhuma sessao ativa');
  return panel(d.name + ':active', 'Sessoes ativas', rows.length || '', 'Query rogue', body, true);
}

function panelBlocking(d) {
  const { rows, note } = panelData(d.blockingChains);
  const t = S.config.thresholds;
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>bloqueado</th><th class="num">espera</th><th>← bloqueador</th>
      <th>estado</th><th>query do bloqueador</th><th></th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td><span class="pid">${r.blocked_pid}</span>${origin(r.blocked_service, r.blocked_app, null)}</td>
      <td class="num ${heat(r.blocked_age_s, t.blockedSeconds, t.blockedSeconds * 12)}">${fmtDur(r.blocked_age_s)}</td>
      <td><span class="pid hot">${r.blocking_pid}</span>${origin(r.blocking_service, r.blocking_app, null)}</td>
      <td>${esc(r.blocking_state)}<div class="muted">tx ${fmtDur(r.blocking_xact_age_s)}</div></td>
      <td class="q">${esc(r.blocking_query)}</td>
      <td class="actions">${killButtons(d, r.blocking_pid)}</td>
    </tr>`).join('')}</tbody></table>`, 'nenhum bloqueio');
  return panel(d.name + ':blocking', 'Bloqueios', rows.length || '', 'Contencao', body, rows.length > 0);
}

function panelIdleTx(d) {
  const { rows, note } = panelData(d.idleInTransaction);
  const t = S.config.thresholds;
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>pid</th><th>usuario</th><th>origem</th>
      <th class="num">tx aberta</th><th class="num">ocioso</th><th>ultima query</th><th></th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td class="pid">${r.pid}</td>
      <td>${esc(r.usename)}</td>
      <td>${origin(r.dd_service, r.application_name, r.client)}</td>
      <td class="num ${heat(r.xact_age_s, t.idleInTxSeconds, t.idleInTxSeconds * 4)}">${fmtDur(r.xact_age_s)}</td>
      <td class="num">${fmtDur(r.idle_for_s)}</td>
      <td class="q">${esc(r.last_query)}</td>
      <td class="actions">${killButtons(d, r.pid, 'terminate')}</td>
    </tr>`).join('')}</tbody></table>`, 'nenhuma transacao ociosa');
  return panel(d.name + ':idletx', 'Idle in transaction', rows.length || '', 'Saturacao', body, rows.length > 0);
}

function panelTopStatements(d) {
  const { rows, note } = panelData(d.topStatements);
  const extra = d.topStatements?.unavailable
    ? '<div class="unavailable">pg_stat_statements indisponivel — ' + esc(d.topStatements.reason || '') +
      '<br>Habilite a flag <code>cloudsql.enable_pg_stat_statements</code> + <code>CREATE EXTENSION pg_stat_statements</code>.</div>'
    : null;
  const body = emptyOr(rows, extra, () => `<table>
    <thead><tr>
      <th>queryid</th><th>database</th><th>origem</th><th class="num">chamadas</th><th class="num">total</th>
      <th class="num">media</th><th class="num">hit%</th><th>query</th><th></th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td class="muted">${esc(r.queryid)}</td>
      <td>${esc(r.datname)}</td>
      <td>${r.dd_service ? '<b>' + esc(r.dd_service) + '</b>' : '<span class="muted">—</span>'}</td>
      <td class="num">${fmtNum(r.calls)}</td>
      <td class="num">${fmtNum(Math.round(r.total_ms / 1000))}s</td>
      <td class="num">${fmtNum(r.mean_ms)}ms</td>
      <td class="num ${r.hit_pct !== null && r.hit_pct < 95 ? 'warm' : ''}">${r.hit_pct ?? '—'}</td>
      <td class="q">${esc(r.query)}${queryTail(r, 'top', d.name)}</td>
      <td class="actions">${copyBtn('top', d.name, r.queryid)}</td>
    </tr>`).join('')}</tbody></table>`, 'sem estatisticas acumuladas');
  return panel(d.name + ':top', 'Top statements', rows.length || '', 'Query rogue', body);
}

function killButtons(d, pid, only) {
  if (!d.killEnabled) return '<span class="muted">—</span>';
  const cancel = `<button class="btn tiny" onclick="doKill('${d.name}',${pid},'cancel')">cancel</button>`;
  const kill = `<button class="btn tiny danger" onclick="doKill('${d.name}',${pid},'terminate')">kill</button>`;
  return only === 'terminate' ? kill : cancel + kill;
}

// ───────────────────────────── kill ─────────────────────────────

async function doKill(database, pid, mode, confirmed) {
  const label = mode === 'cancel' ? 'CANCELAR a query' : 'DERRUBAR a conexao';
  if (!confirmed && !confirm(`${label} do pid ${pid} em "${database}"?\n\n` +
      (mode === 'cancel'
        ? 'pg_cancel_backend: aborta a query, mantem a conexao.'
        : 'pg_terminate_backend: derruba a conexao inteira. Prefira cancel antes.')))
    return;

  const r = await api('/api/kill', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ database, pid, mode, confirm: !!confirmed })
  });

  // 409 = alvo exige confirmacao extra (walsender). Pergunta e repete com confirm.
  if (r.status === 409) {
    if (confirm(r.body.message + '\n\nConfirmar mesmo assim?')) return doKill(database, pid, mode, true);
    return;
  }

  toast(esc(r.body.message || 'sem resposta'), r.body.ok ? 'ok' : 'err');
  if (r.body.ok) setTimeout(() => loadAll(true), 700);
}
window.doKill = doKill;

// ─────────────────────── drop de replication slot ───────────────────────

/**
 * Unica acao IRREVERSIVEL do cockpit. Duas barreiras no front (nome digitado e, acima
 * do teto, ack de alinhamento) e as mesmas duas revalidadas no servidor — o front
 * nunca e a autoridade.
 */
async function doDropSlot(database, slot, ack) {
  const meta = dbMeta(database);
  const row = (S.wal?.databases || []).find(d => d.name === database)
    ?.slots?.data?.find(s => s.slot_name === slot) || {};
  const cost = fmtBytes(row.reprocess_bytes);

  if (!ack) {
    const typed = prompt(
      `DROP DE REPLICATION SLOT — irreversivel\n\n` +
      `instancia: ${meta.label || database}  [${(meta.env || 'prod').toUpperCase()}]\n` +
      `slot:      ${slot}\n` +
      `database:  ${row.database || '?'}\n` +
      `retido:    ${fmtBytes(row.retained_bytes)}\n` +
      `reprocesso estimado: ${cost}\n\n` +
      `O consumidor perde a posicao e refaz o snapshot inicial.\n\n` +
      `Digite o nome do slot para confirmar:`);
    if (typed === null) return;
    if (typed.trim() !== slot) { toast('confirmacao nao confere — nada foi feito', 'err'); return; }
  }

  const r = await jsonPost('/api/wal/slot/drop', {
    database, slot, confirm: slot, acknowledgeOversize: !!ack
  });

  // 428 = acima do teto acordado; exige dizer que houve alinhamento.
  if (r.status === 428) {
    if (confirm(r.body.message + '\n\nConfirmo que alinhei com o time de dados e quero dropar.'))
      return doDropSlot(database, slot, true);
    return;
  }

  toast(esc(r.body.message || 'sem resposta'), r.body.ok ? 'ok' : 'err', r.body.ok ? 14000 : 12000);
  if (r.body.ok) setTimeout(() => loadAll(true), 900);
}
window.doDropSlot = doDropSlot;

// ─────────────────────────── view: WAL ───────────────────────────

function cardWal(d) {
  if (d.error) return `<section class="card lv-unknown">
    <div class="card-head"><span class="name">${esc(d.label)}</span>
      <span class="spacer"></span><span class="badge unknown">ERRO</span></div>
    <div class="card-error">${esc(d.error)}</div></section>`;

  const v = d.verdict || {};
  const o = d.overview || {};
  const tot = d.totals || {};
  const t = S.config.thresholds.wal;

  const walCls = o.walBytes >= t.walDirCritBytes ? 'crit' : o.walBytes >= t.walDirWarnBytes ? 'warn' : '';
  const retCls = tot.maxRetainedBytes >= t.slotRetainedCritBytes ? 'crit'
               : tot.maxRetainedBytes >= t.slotRetainedWarnBytes ? 'warn' : '';

  const strip = `<div class="wal-strip">
    <div class="wal-stat"><span class="k">pg_wal em disco</span>
      <span class="v ${walCls}">${fmtBytes(o.walBytes)}</span>
      <span class="n">${o.walFiles !== null && o.walFiles !== undefined ? fmtNum(o.walFiles) + ' segmentos' : 'nao medido'}</span></div>
    <div class="wal-stat"><span class="k">WAL retido (pior slot)</span>
      <span class="v ${retCls}">${fmtBytes(tot.maxRetainedBytes)}</span>
      <span class="n">${tot.worstSlot ? esc(tot.worstSlot) : 'sem slots'}</span></div>
    <div class="wal-stat"><span class="k">slots</span>
      <span class="v ${tot.inactiveSlotCount ? 'warn' : ''}">${fmtNum(tot.slotCount || 0)}</span>
      <span class="n">${tot.inactiveSlotCount || 0} inativo(s)</span></div>
    <div class="wal-stat"><span class="k">LSN atual</span>
      <span class="v" style="font-size:13px">${esc(o.currentLsn || '—')}</span>
      <span class="n">${o.inRecovery ? 'em recovery' : 'primario'} · pg ${esc((o.serverVersion || '').split(' ')[0])}</span></div>
  </div>`;

  const findings = (v.findings || []).length
    ? `<div class="findings">${v.findings.map(f => `<div class="finding ${esc(f.level)}">
        <div class="t">${esc(f.title)}</div>
        <div class="d">${esc(f.detail)}</div>
        ${f.fix ? `<details><summary>SQL sugerido</summary>
            <pre>${esc(f.fix)}</pre>
            <div class="fix-note">O PG REAPER nao executa isto. Copie, revise e rode a mao.</div>
          </details>` : ''}
      </div>`).join('')}</div>`
    : '';

  const note = o.walDirNote ? `<div class="findings"><div class="finding warn">
      <div class="t">medicao parcial</div><div class="d">${esc(o.walDirNote)}</div></div></div>` : '';

  return `<section class="card lv-${v.level || 'unknown'}" id="walcard-${esc(d.name)}">
    <div class="card-head">
      <span class="name">${esc(d.label)}</span>
      <span class="sub">${esc(d.name)} · ${d.durationMs}ms</span>
      <span class="spacer"></span>
      ${cardRefresh(d.name)}
      ${envBadge(d.name)}
      <span class="badge ${v.level || 'unknown'}">${v.level === 'ok' ? 'WAL OK' : 'WAL ' + esc((v.level || '').toUpperCase())}</span>
    </div>
    ${strip}
    <div class="reasons">${esc(v.headline || '')}</div>
    ${note}
    ${findings}
    ${probeBar(d)}
    ${panelSlots(d)}
    ${panelReplication(d)}
    ${panelWalStats(d)}
    ${panelArchiver(d)}
    ${panelPrepared(d)}
    ${panelXmin(d)}
    ${panelSettings(d)}
  </section>`;
}

function panelSlots(d) {
  const { rows, note } = panelData(d.slots);
  const t = S.config.thresholds.wal;
  const canDrop = dbMeta(d.name).dropEnabled;
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>slot</th><th>plugin / tipo</th><th>status</th><th class="num">retido</th>
      <th class="num">flush lag</th><th class="num">catalog_xmin</th>
      <th class="num">reprocesso</th><th>consumidor</th><th></th>
    </tr></thead><tbody>${rows.map(r => {
      const retained = r.retained_bytes ?? 0;
      const cls = retained >= t.slotRetainedCritBytes ? 'hot' : retained >= t.slotRetainedWarnBytes ? 'warm' : '';
      const statusCls = ['lost', 'unreserved'].includes(r.wal_status) ? 'crit'
                      : r.wal_status === 'extended' ? 'warn' : 'ok';
      return `<tr>
        <td><b>${esc(r.slot_name)}</b>${r.database ? '<div class="muted">' + esc(r.database) + '</div>' : ''}</td>
        <td>${esc(r.plugin || '—')}<div class="muted">${esc(r.slot_type)}${r.temporary ? ' · temp' : ''}</div></td>
        <td>
          <span class="tag ${r.active ? 'ok' : 'crit'}">${r.active ? 'ativo' : 'INATIVO'}</span>
          <div><span class="tag ${statusCls}">${esc(r.wal_status || '—')}</span></div>
        </td>
        <td class="num ${cls}">${fmtBytes(r.retained_bytes)}
          ${r.safe_wal_size !== null && r.safe_wal_size !== undefined
            ? '<div class="muted">folga ' + fmtBytes(r.safe_wal_size) + '</div>' : ''}</td>
        <td class="num">${fmtBytes(r.flush_lag_bytes)}</td>
        <td class="num ${r.catalog_xmin_age >= t.xminAgeWarn ? 'warm' : ''}">${fmtNum(r.catalog_xmin_age)}</td>
        <td class="num ${r.reprocess_bytes > t.slotDropFreeBytes ? 'warm' : ''}">${fmtBytes(r.reprocess_bytes)}
          ${r.database ? '<div class="muted">' + esc(r.database) + '</div>' : ''}</td>
        <td>${r.active_pid ? '<span class="pid">' + r.active_pid + '</span> ' : ''}${esc(r.consumer_app || '—')}
          <div class="muted">${esc(r.consumer_user || '')}${r.consumer_client ? ' @ ' + esc(r.consumer_client) : ''}</div></td>
        <td class="actions">${slotAction(d, r, canDrop)}</td>
      </tr>`;
    }).join('')}</tbody>
    </table>
    <div class="empty">Soma bruta dos slots: ${fmtBytes(d.totals?.sumRetainedBytes)} — <b>nao</b> e o WAL retido real.
      Slots sobrepostos seguram o mesmo trecho; o que vale e o pior slot.<br>
      <b>reprocesso</b> = tamanho do database do slot: o que o Debezium refaz de snapshot se o slot for dropado.
      Até ${fmtBytes(t.slotDropFreeBytes)} o drop é livre (acordo com o time de dados); acima exige alinhamento.</div>`,
    'nenhum replication slot');
  return panel(d.name + ':slots', 'Replication slots', rows.length || '', null, body, true);
}

/**
 * Acao por slot. Tres estados, porque o problema real da frota nao e slot morto:
 *
 *   INATIVO             -> drop direto (o Postgres aceita, ninguem consome)
 *   ATIVO abaixo do teto-> nada a fazer, so rotula
 *   ATIVO acima do teto -> "investigar": roda a sonda e SO entao decide.
 *
 * O terceiro caso existe porque medir a frota mostrou 135 slots e ZERO inativos — os
 * dois piores (132 GiB e 65 GiB retidos) estao ativos. Sem esse caminho a ferramenta
 * nao alcanca justamente o que dói. Mas matar o walsender de um slot que ESTA drenando
 * seria errado, e so a sonda distingue: ela e a porteira, nao o tamanho.
 */
function slotAction(d, r, canDrop) {
  if (!canDrop) return '<span class="muted" title="sem drop_dsn com REPLICATION">—</span>';

  if (!r.active) {
    const over = r.reprocess_bytes > S.config.thresholds.wal.slotDropFreeBytes;
    return `<button class="btn tiny danger" onclick="doDropSlot('${esc(d.name)}','${esc(r.slot_name)}')"
      title="${over ? 'acima do teto: exige alinhamento' : 'drop livre pelo acordo'}">drop${over ? ' ⚠' : ''}</button>`;
  }

  const t = S.config.thresholds.wal;
  if ((r.retained_bytes || 0) < t.slotRetainedWarnBytes)
    return '<span class="muted" title="ativo e dentro do limiar">ativo</span>';

  const v = probeVerdictFor(d.name, r.slot_name);
  if (!v)
    return `<button class="btn tiny" onclick="investigateSlot('${esc(d.name)}','${esc(r.slot_name)}',this)"
      title="roda a sonda para saber se este slot drena ou esta travado">investigar</button>`;
  if (v.verdict === 'advancing')
    return `<span class="tag ok" title="${esc(v.explain)}">drenando</span>`;

  // Lista fechada de propósito: qualquer veredito que nao seja um problema PROVADO
  // (inclusive "measuring", de sonda parcial) nao pode oferecer acao destrutiva.
  if (!['stuck', 'partial', 'inactive'].includes(v.verdict))
    return `<span class="muted" title="${esc(v.explain)}">${esc(v.verdict)}</span>`;

  return `<button class="btn tiny danger" onclick="resolveSlot('${esc(d.name)}','${esc(r.slot_name)}')"
    title="${esc(v.explain)}">resolver ⚠</button>`;
}

/** Veredito da sonda para este slot, se ja houver uma concluida nesta instancia. */
function probeVerdictFor(dbName, slotName) {
  const j = S.probes[dbName]?.job;
  if (!j || j.status !== 'done') return null;
  return (j.slots || []).find(s => s.slotName === slotName) || null;
}

/** Roda a sonda (ou reaproveita a ultima) e mostra o veredito deste slot. */
async function investigateSlot(dbName, slotName, btn) {
  const existing = probeVerdictFor(dbName, slotName);
  if (existing) { render(); return announceVerdict(dbName, slotName, existing); }

  if (btn) { btn.disabled = true; btn.textContent = 'sondando…'; }
  const p = S.config.probe;
  const janela = (p.defaultSamples - 1) * p.defaultIntervalSeconds;
  toast(`sonda iniciada em ${esc(dbName)} — janela de ${fmtDur(janela)}. ` +
        `Ela mede se <b>${esc(slotName)}</b> avanca de verdade.`, 'info', janela * 1000);

  await startProbe(dbName, () => {
    const v = probeVerdictFor(dbName, slotName);
    render();
    if (v) announceVerdict(dbName, slotName, v);
  });
}
window.investigateSlot = investigateSlot;

function announceVerdict(dbName, slotName, v) {
  if (v.verdict === 'advancing') {
    toast(`<b>${esc(slotName)}</b> esta drenando — nao mexa. ${esc(v.explain)}`, 'ok', 14000);
  } else {
    toast(`<b>${esc(slotName)}</b>: ${esc(v.verdict)}. ${esc(v.explain)}<br>` +
          `Use <b>resolver</b> na linha para seguir com o walsender e o slot.`, 'err', 18000);
  }
}

/**
 * Sequencia guiada para slot ativo e travado. Duas acoes destrutivas, cada uma com a
 * sua confirmacao — nada aqui e automatico:
 *   1. terminar o walsender (recuperavel: o Debezium reconecta sozinho)
 *   2. dropar o slot, que so entao fica inativo (IRREVERSIVEL, exige nome digitado)
 * Se depois do passo 1 o consumidor reconectar, o fluxo para e diz isso.
 */
async function resolveSlot(dbName, slotName) {
  const meta = dbMeta(dbName);
  const row = (S.wal?.databases || []).find(x => x.name === dbName)
    ?.slots?.data?.find(s => s.slot_name === slotName);
  const v = probeVerdictFor(dbName, slotName);
  if (!row || !v) { toast('rode a sonda antes', 'err'); return; }
  if (!row.active_pid) { toast('slot sem walsender — use o botao drop', 'err'); return; }

  const ok = confirm(
    `RESOLVER SLOT TRAVADO — dois passos\n\n` +
    `instancia: ${meta.label || dbName}  [${(meta.env || 'prod').toUpperCase()}]\n` +
    `slot:      ${slotName}  (database ${row.database})\n` +
    `veredito da sonda: ${v.verdict} — ${v.explain}\n\n` +
    `WAL retido hoje:      ${fmtBytes(row.retained_bytes)}\n` +
    `custo de reprocessar: ${fmtBytes(row.reprocess_bytes)}\n\n` +
    `PASSO 1 (agora): terminar o walsender pid ${row.active_pid}.\n` +
    `  Recuperavel — o Debezium reconecta sozinho.\n` +
    `PASSO 2 (depois, com nova confirmacao): dropar o slot.\n` +
    `  IRREVERSIVEL — vai exigir o nome digitado.\n\n` +
    `Seguir com o passo 1?`);
  if (!ok) return;

  const note = `fluxo resolver-slot · sonda ${S.probes[dbName]?.job?.id} veredito=${v.verdict} ` +
               `janela=${S.probes[dbName]?.job?.elapsedSeconds}s · slot=${slotName}`;

  const k = await jsonPost('/api/kill', {
    database: dbName, pid: row.active_pid, mode: 'terminate', confirm: true, note
  });
  if (!k.body.ok) { toast(esc(k.body.message || 'falha ao terminar o walsender'), 'err', 14000); return; }
  toast(esc(k.body.message), 'ok', 8000);

  // Recoleta para ver se o slot realmente ficou inativo.
  await new Promise(r => setTimeout(r, 2500));
  await fetchView('wal', dbName);
  render();

  const after = (S.wal?.databases || []).find(x => x.name === dbName)
    ?.slots?.data?.find(s => s.slot_name === slotName);

  if (!after) { toast(`slot ${esc(slotName)} sumiu apos o terminate`, 'info'); return; }
  if (after.active) {
    toast(`O consumidor de <b>${esc(slotName)}</b> reconectou (pid ${after.active_pid}). ` +
          `O slot voltou a ficar ativo, entao o passo 2 nao se aplica agora. ` +
          `Se ele seguir sem avancar, pause o connector no Kafka Connect antes de repetir.`, 'err', 20000);
    return;
  }

  toast(`<b>${esc(slotName)}</b> ficou inativo. Seguindo para o passo 2.`, 'info', 6000);
  return doDropSlot(dbName, slotName);
}
window.resolveSlot = resolveSlot;

function panelReplication(d) {
  const { rows, note } = panelData(d.replication);
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>pid</th><th>application_name</th><th>estado</th>
      <th class="num">atraso</th><th class="num">replay lag</th><th class="num">conectado ha</th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td class="pid">${r.pid}</td>
      <td>${esc(r.application_name)}<div class="muted">${esc(r.client)}</div></td>
      <td>${esc(r.state)}<div class="muted">${esc(r.sync_state)}</div></td>
      <td class="num">${fmtBytes(r.total_lag_bytes)}</td>
      <td class="num">${r.replay_lag_s !== null && r.replay_lag_s !== undefined ? fmtDur(r.replay_lag_s) : '—'}</td>
      <td class="num">${fmtDur(r.connected_for_s)}</td>
    </tr>`).join('')}</tbody></table>`, 'nenhum walsender conectado');
  return panel(d.name + ':repl', 'Replicacao (walsenders)', rows.length || '', null, body);
}

function panelWalStats(d) {
  const p = d.walStats;
  if (!p) return '';
  if (p.unavailable)
    return panel(d.name + ':walstats', 'pg_stat_wal', '',
      null, `<div class="unavailable">indisponivel — ${esc(p.reason || '')} (pg_stat_wal existe a partir do PG 14)</div>`);
  const stats = p.data || {};
  const body = `<div class="kv">${Object.entries(stats).map(([k, v]) =>
    `<div><span class="k">${esc(k)}</span><span>${k.includes('bytes') ? fmtBytes(v) : fmtNum(v)}</span></div>`).join('')}</div>`;
  return panel(d.name + ':walstats', 'pg_stat_wal (geracao acumulada)', '', null, body);
}

function panelArchiver(d) {
  const p = d.archiver;
  if (!p) return '';
  if (p.unavailable)
    return panel(d.name + ':arch', 'Archiver', '', null, `<div class="unavailable">${esc(p.reason || '')}</div>`);
  const a = p.data || {};
  const failing = (a.failed_count || 0) > 0;
  const body = `<div class="kv">
    <div><span class="k">arquivados</span><span>${fmtNum(a.archived_count)}</span></div>
    <div><span class="k">falhas</span><span class="${failing ? 'flag' : ''}">${fmtNum(a.failed_count)}</span></div>
    <div><span class="k">ultimo WAL arquivado</span><span>${esc(a.last_archived_wal || '—')}</span></div>
    <div><span class="k">ha</span><span>${fmtDur(a.since_last_archive_s)}</span></div>
    <div><span class="k">ultima falha</span><span class="${failing ? 'flag' : ''}">${esc(a.last_failed_wal || '—')}</span></div>
    <div><span class="k">stats_reset</span><span>${esc(a.stats_reset || '—')}</span></div>
  </div>`;
  return panel(d.name + ':arch', 'Archiver', failing ? 'com falhas' : '', null, body);
}

function panelPrepared(d) {
  const { rows, note } = panelData(d.preparedXacts);
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr><th>gid</th><th>banco</th><th>dono</th><th class="num">aberta ha</th><th class="num">idade xid</th></tr></thead>
    <tbody>${rows.map(r => `<tr>
      <td>${esc(r.gid)}</td><td>${esc(r.database)}</td><td>${esc(r.owner)}</td>
      <td class="num hot">${fmtDur(r.prepared_age_s)}</td>
      <td class="num">${fmtNum(r.xid_age)}</td>
    </tr>`).join('')}</tbody></table>`, 'nenhuma transacao preparada');
  return panel(d.name + ':prep', 'Transacoes preparadas', rows.length || '', null, body, rows.length > 0);
}

function panelXmin(d) {
  const { rows, note } = panelData(d.xminHolders);
  const t = S.config.thresholds.wal;
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr><th>pid</th><th>origem</th><th>estado</th>
      <th class="num">idade xmin</th><th class="num">tx aberta</th><th>query</th></tr></thead>
    <tbody>${rows.map(r => `<tr>
      <td class="pid">${r.pid}</td>
      <td>${origin(r.dd_service, r.application_name, r.usename)}</td>
      <td>${esc(r.state)}</td>
      <td class="num ${r.xmin_age >= t.xminAgeWarn ? 'hot' : ''}">${fmtNum(r.xmin_age)}</td>
      <td class="num">${fmtDur(r.xact_age_s)}</td>
      <td class="q">${esc(r.query)}</td>
    </tr>`).join('')}</tbody></table>
    <div class="empty">Quem segura o xmin mais antigo bloqueia VACUUM na instancia inteira — mesma raiz de bloat e WAL.</div>`,
    'nenhum backend segurando xmin');
  return panel(d.name + ':xmin', 'Seguradores de xmin', rows.length || '', null, body);
}

function panelSettings(d) {
  const { rows, note } = panelData(d.settings);
  const flags = { 'max_slot_wal_keep_size': v => v === '-1', 'archive_mode': v => v === 'off' };
  const body = emptyOr(rows, note, () => `<div class="kv">${rows.map(r => {
    const flag = flags[r.name]?.(r.setting);
    return `<div><span class="k">${esc(r.name)}</span>
      <span class="${flag ? 'flag' : ''}">${esc(r.setting)}${r.unit ? ' ' + esc(r.unit) : ''}</span></div>`;
  }).join('')}</div>`, 'sem parametros');
  return panel(d.name + ':settings', 'Parametros de WAL', '', null, body);
}

// ─────────────────────────── view: MANUTENCAO ───────────────────────────
//
// Tres fontes, e a separacao e o ponto do desenho:
//
//   BACKUP    Cloud SQL Admin API. Fonte da verdade do GCP, sai pela internet —
//             aparece mesmo quando a instancia esta inalcancavel pela VPN.
//   AIRFLOW   o que a rotina AGENDADA fez: ultimo run, estado, duracao, proxima.
//   AO VIVO   pg_stat_progress_vacuum/_analyze: o que esta acontecendo AGORA.
//
// "A DAG ficou verde" e "a manutencao aconteceu" sao afirmacoes diferentes. As duas
// primeiras sao relato de terceiro; a terceira e medicao direta.

/** Estado do Airflow no topo da tela: e a diferenca entre "quebrado" e "falta credencial". */
function renderAirflowBanner() {
  const c = $('#maint-banners');
  c.innerHTML = '';
  const a = S.maint?.airflow;
  if (!a) return;

  if (!a.enabled) {
    banner('maint-banners', 'warn',
      '<b>Airflow desligado no config.</b> Preencha <code>airflow.base_url</code> para ver o historico das rotinas. ' +
      'O painel de backup nao depende disso.');
    return;
  }

  if (!a.reachable) {
    banner('maint-banners', 'err',
      `<b>Airflow inacessivel</b> em ${esc(a.baseUrl)}: ${esc(a.error || 'sem detalhe')}.` +
      (a.hint ? `<br>${esc(a.hint)}` : ''));
    return;
  }

  const dot = v => v === 'healthy' ? '<span class="tag ok">healthy</span>' : `<span class="tag crit">${esc(v || '?')}</span>`;
  const head =
    `<b>Airflow ${esc(a.version || '?')}</b> · scheduler ${dot(a.scheduler)} · triggerer ${dot(a.triggerer)} · ` +
    `metadb ${dot(a.metadatabase)}` +
    (a.schedulerHeartbeat ? ` · ultimo heartbeat ${fmtDateTime(a.schedulerHeartbeat)}` : '') +
    ` · <a href="${esc(a.baseUrl)}" target="_blank" rel="noopener">abrir UI</a>`;

  // Sem credencial de API o painel de saude funciona e o historico nao. Dizer isso em
  // voz alta evita ler "sem execucao" como "a rotina nao rodou".
  banner('maint-banners', a.authenticated ? 'ok' : 'warn',
    head + (a.authenticated ? '' : `<br>${esc(a.hint || '')}`));
}

function cardMaint(d) {
  const v = d.verdict || {};
  const b = d.backup?.data;

  return `<section class="card lv-${v.level || 'unknown'}">
    <div class="card-head">
      <span class="name">${esc(d.label)}</span>
      <span class="sub">${esc(d.name)} · ${d.durationMs}ms</span>
      <span class="spacer"></span>
      ${cardRefresh(d.name)}
      ${envBadge(d.name)}
      <span class="badge ${v.level || 'unknown'}">${esc(v.box || '?')}</span>
    </div>
    ${backupStrip(d, b)}
    <div class="reasons">${(v.reasons || []).map(esc).join(' · ')}</div>
    ${panelDags(d)}
    ${panelBackupRuns(d, b)}
    ${panelProgress(d)}
    ${panelMaintSessions(d)}
  </section>`;
}

/**
 * Faixa do backup. A idade mostrada e a do ultimo backup BEM-SUCEDIDO, nao a do
 * ultimo backup: um FAILED de hoje nao torna a instancia recuperavel, e exibir a
 * idade dele daria a impressao oposta.
 */
function backupStrip(d, b) {
  if (d.backup?.unavailable)
    return `<div class="findings"><div class="finding warn">
      <div class="t">backup nao consultado</div>
      <div class="d">${esc(d.backup.reason || '')}</div></div></div>`;
  if (!b) return '';

  const cls = b.level === 'crit' ? 'crit' : b.level === 'warn' ? 'warn' : '';
  const age = b.ageHours === null || b.ageHours === undefined ? '—' : fmtDur(b.ageHours * 3600);

  return `<div class="wal-strip">
    <div class="wal-stat"><span class="k">ultimo backup ok</span>
      <span class="v ${cls}">${age}</span>
      <span class="n">${b.endUtc ? fmtDateTime(b.endUtc) : 'nenhum no historico'}</span></div>
    <div class="wal-stat"><span class="k">duracao</span>
      <span class="v">${b.durationS ? fmtDur(b.durationS) : '—'}</span>
      <span class="n">${esc(b.lastType || '—')}${b.lastStatus && b.lastStatus !== 'SUCCESSFUL'
        ? ' · ultimo run <b class="flag">' + esc(b.lastStatus) + '</b>' : ''}</span></div>
    <div class="wal-stat"><span class="k">retencao</span>
      <span class="v">${b.retainedBackups ?? '—'}</span>
      <span class="n">${esc((b.retentionUnit || '').toLowerCase() === 'count' ? 'copias' : (b.retentionUnit || ''))}${
        b.location ? ' · ' + esc(b.location) : ''}</span></div>
    <div class="wal-stat"><span class="k">PITR</span>
      <span class="v ${b.pitrEnabled ? '' : 'warn'}">${b.pitrEnabled ? 'on' : 'off'}</span>
      <span class="n">${b.pitrEnabled ? fmtNum(b.logRetentionDays) + ' dia(s) de log' : 'so o snapshot'}
        · janela ${esc(b.windowStart || '—')} UTC</span></div>
  </div>` + (b.notes?.length
    ? `<div class="findings">${b.notes.map(n => `<div class="finding ${esc(b.level)}">
        <div class="d">${esc(n)}</div></div>`).join('')}</div>`
    : '');
}

/**
 * Rotinas do Airflow ligadas a esta instancia.
 *
 * A coluna que decide e "estado": DAG pausada com ultimo run verde parece saudavel e
 * nao esta — foi o caso das V1 desligadas na migracao para as V2, que ficaram meses
 * exibindo sucesso antigo.
 */
function panelDags(d) {
  const rows = d.dags?.data || [];
  const url = S.config?.airflowUrl;
  const dagLink = id => url
    ? `<a href="${esc(url)}/dags/${encodeURIComponent(id)}" target="_blank" rel="noopener">${esc(id)}</a>`
    : esc(id);

  const body = !rows.length
    ? `<div class="empty">Nenhuma DAG associada a esta instancia. Liste os <code>dag_id</code> em
        <code>airflow_dags</code> na entrada dela no config.yaml.</div>`
    : `<table>
    <thead><tr>
      <th>DAG</th><th>estado</th><th>quando</th><th class="num">duracao</th>
      <th>agenda</th><th>proxima</th><th>leitura</th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td>${dagLink(r.dagId)}${r.isPaused ? ' <span class="tag crit">PAUSADA</span>' : ''}</td>
      <td><span class="tag ${dagStateCls(r)}">${esc(r.state || (r.known ? 'sem run' : 'nao existe'))}</span></td>
      <td>${r.startUtc ? fmtDateTime(r.startUtc) : '—'}
        ${r.ageHours !== null && r.ageHours !== undefined
          ? '<div class="muted">ha ' + fmtDur(r.ageHours * 3600) + '</div>' : ''}</td>
      <td class="num">${r.durationS ? fmtDur(r.durationS) : '—'}</td>
      <td>${esc(r.timetable || '—')}</td>
      <td>${r.nextRunAfter ? fmtDateTime(r.nextRunAfter) : '—'}</td>
      <td class="q ${r.level === 'crit' ? 'flag' : ''}">${esc(r.reason || '')}
        ${r.recent?.length > 1 ? '<div class="muted">' + r.recent.slice(0, 5).map(x =>
          `<span class="run-dot ${esc(x.state)}" title="${esc(x.runId || '')} · ${fmtDateTime(x.startUtc)}"></span>`
        ).join('') + ' ultimas execucoes</div>' : ''}</td>
    </tr>`).join('')}</tbody></table>`;

  const worst = rows.some(r => r.level === 'crit') ? 'crit' : rows.some(r => r.level === 'warn') ? 'warn' : '';
  return panel(d.name + ':dags', 'Rotinas do Airflow', rows.length || '',
    worst ? 'pendencia' : null, body, true);
}

const dagStateCls = r =>
  r.state === 'success' ? 'ok' : r.state === 'failed' ? 'crit' : r.state ? 'warn' : 'crit';

function panelBackupRuns(d, b) {
  const rows = b?.recent || [];
  const body = !rows.length
    ? '<div class="empty">sem historico de backup</div>'
    : `<table>
    <thead><tr><th>status</th><th>tipo</th><th>inicio</th><th>fim</th><th class="num">duracao</th><th>erro</th></tr></thead>
    <tbody>${rows.map(r => `<tr>
      <td><span class="tag ${r.status === 'SUCCESSFUL' ? 'ok' : 'crit'}">${esc(r.status || '?')}</span></td>
      <td>${esc(r.type || '—')}</td>
      <td>${fmtDateTime(r.startUtc)}</td>
      <td>${fmtDateTime(r.endUtc)}</td>
      <td class="num">${r.durationS ? fmtDur(r.durationS) : '—'}</td>
      <td class="q">${esc(r.error || '')}</td>
    </tr>`).join('')}</tbody></table>
    <div class="empty">Fonte: Cloud SQL Admin API do projeto <b>${esc(b?.project || '?')}</b>,
      instancia <b>${esc(b?.instance || '?')}</b>. Horarios em BRT. Esta consulta sai pela internet
      com o token do seu <code>gcloud</code> — nao depende da VPN.</div>`;
  return panel(d.name + ':backups', 'Backups recentes', rows.length || '', null, body);
}

/**
 * VACUUM/ANALYZE com progresso real. Existe porque a pergunta de plantao nao e
 * "rodou?" e sim "esta andando?" — e `heap_blks_scanned/heap_blks_total` responde
 * isso, coisa que nem o Airflow nem o Datadog mostram.
 */
function panelProgress(d) {
  const { rows, note } = panelData(d.progress);
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>tipo</th><th>database</th><th>fase</th><th>progresso</th>
      <th class="num">rodando ha</th><th>origem</th><th>alvo</th>
    </tr></thead><tbody>${rows.map(r => {
      const pct = r.blks_total > 0 ? Math.round(100 * (r.blks_done || 0) / r.blks_total) : null;
      return `<tr>
      <td><b>${esc(r.kind)}</b>${r.index_passes ? '<div class="muted">' + r.index_passes + ' passe(s) de indice</div>' : ''}</td>
      <td>${esc(r.datname || '—')}</td>
      <td>${esc(r.phase || '—')}</td>
      <td>${pct === null ? '<span class="muted">—</span>' : `
        <div class="bar"><span style="width:${pct}%"></span></div>
        <div class="muted">${pct}% · ${fmtNum(r.blks_done)}/${fmtNum(r.blks_total)} blocos</div>`}</td>
      <td class="num">${fmtDur(r.running_s)}</td>
      <td>${esc(r.application_name || r.backend_type || '—')}<div class="muted">${esc(r.usename || '')}</div></td>
      <td class="q">${esc(r.query || '')}</td>
    </tr>`;
    }).join('')}</tbody></table>
    <div class="empty">O alvo sai da <b>query</b> do backend, nao do <code>relid</code>: a conexao esta em
      <code>postgres</code> e <code>regclass</code> so traduz OID do database da propria conexao —
      resolver ali daria nome errado.</div>`,
    'nenhum VACUUM ou ANALYZE em andamento');
  return panel(d.name + ':progress', 'Manutencao em andamento', rows.length || '', null, body, rows.length > 0);
}

function panelMaintSessions(d) {
  const { rows, note } = panelData(d.sessions);
  const body = emptyOr(rows, note, () => `<table>
    <thead><tr>
      <th>pid</th><th>origem</th><th>database</th><th>estado</th>
      <th class="num">query ha</th><th class="num">conectado ha</th><th>query</th><th></th>
    </tr></thead><tbody>${rows.map(r => `<tr>
      <td class="pid">${r.pid}</td>
      <td><b>${esc(r.application_name)}</b><div class="muted">${esc(r.usename || '')}</div></td>
      <td>${esc(r.datname)}</td>
      <td>${esc(r.state || '—')}<div class="muted">${esc(r.wait_type)}${r.wait_event ? ' · ' + esc(r.wait_event) : ''}</div></td>
      <td class="num">${fmtDur(r.query_age_s)}</td>
      <td class="num">${fmtDur(r.conn_age_s)}</td>
      <td class="q">${esc(r.query || '')}</td>
      <td class="actions">${r.backend_type === 'autovacuum worker'
        ? '<span class="muted" title="matar autovacuum so adia: ele volta, e em tabela perto do wraparound volta em modo de emergencia">—</span>'
        : killButtons({ name: d.name, killEnabled: dbMeta(d.name).killEnabled }, r.pid)}</td>
    </tr>`).join('')}</tbody></table>
    <div class="empty">Casa por <code>application_name</code> (<code>${esc(S.config?.maintenancePattern || 'airflow%')}</code>)
      mais os workers de autovacuum. Funciona porque as DAGs setam <code>application_name</code> —
      nenhum servico de aplicacao da frota seta, entao a manutencao e a unica carga que se identifica sozinha.</div>`,
    'nenhuma sessao de manutencao');
  return panel(d.name + ':maintsess', 'Sessoes de manutencao', rows.length || '', null, body);
}

// ───────────────────────── sonda de slot ─────────────────────────

function probeBar(d) {
  const p = S.config.probe;
  const running = S.probes[d.name]?.job?.status === 'running';
  return `<div class="probe-bar">
      <span class="ttl">Sonda de avanco</span>
      <span class="probe-status" style="flex:1">mede se o slot realmente drena — <code>active=true</code> nao prova consumo</span>
      <label>amostras</label><input type="number" id="probe-n-${esc(d.name)}" value="${p.defaultSamples}" min="2" max="${p.maxSamples}">
      <label>intervalo (s)</label><input type="number" id="probe-i-${esc(d.name)}" value="${p.defaultIntervalSeconds}" min="1" max="${p.maxIntervalSeconds}">
      <button class="btn" id="probe-btn-${esc(d.name)}" onclick="startProbe('${esc(d.name)}')" ${running ? 'disabled' : ''}>
        ${running ? 'rodando…' : 'Rodar sonda'}</button>
    </div>
    <div class="probe-result" id="probe-${esc(d.name)}"></div>`;
}

async function startProbe(dbName, onDone) {
  const samples = Number($(`#probe-n-${CSS.escape(dbName)}`).value);
  const intervalSeconds = Number($(`#probe-i-${CSS.escape(dbName)}`).value);

  const r = await api('/api/wal/probe', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ database: dbName, samples, intervalSeconds })
  });
  if (!r.ok) { toast(esc(r.body.error || 'falha ao iniciar sonda'), 'err'); return; }

  clearInterval(S.probes[dbName]?.timer);
  S.probes[dbName] = { id: r.body.id, job: r.body, timer: null, onDone };
  renderProbe(dbName);
  S.probes[dbName].timer = setInterval(() => pollProbe(dbName), 2000);
  toast(`sonda iniciada em ${esc(dbName)}: ${samples} amostras a cada ${intervalSeconds}s (~${fmtDur((samples - 1) * intervalSeconds)})`, 'info');
}
window.startProbe = startProbe;

async function pollProbe(dbName) {
  const p = S.probes[dbName];
  if (!p) return;
  const r = await api('/api/wal/probe/' + p.id);
  if (!r.ok) { clearInterval(p.timer); return; }
  p.job = r.body;
  renderProbe(dbName);
  if (p.job.status !== 'running') {
    clearInterval(p.timer);
    toast(`sonda ${esc(dbName)}: ${esc(p.job.headline || p.job.error || 'concluida')}`,
      p.job.status === 'error' ? 'err' : (p.job.slots || []).some(s => s.verdict === 'stuck' || s.verdict === 'inactive') ? 'err' : 'ok', 12000);

    // Quem disparou pela linha do slot quer reagir ao veredito, nao so ver o painel.
    // Zerado antes de chamar para nao disparar duas vezes se o poll correr de novo.
    if (p.onDone) { const cb = p.onDone; p.onDone = null; try { cb(p.job); } catch (e) { console.error(e); } }
  }
}

function renderProbe(dbName) {
  const host = $('#probe-' + CSS.escape(dbName));
  const btn = $('#probe-btn-' + CSS.escape(dbName));
  const p = S.probes[dbName];
  if (!host || !p?.job) return;
  const j = p.job;
  if (btn) { btn.disabled = j.status === 'running'; btn.textContent = j.status === 'running' ? 'rodando…' : 'Rodar sonda'; }

  if (j.status === 'error') { host.innerHTML = `<div class="unavailable">sonda falhou: ${esc(j.error)}</div>`; return; }

  const head = j.status === 'running'
    ? `<div class="probe-headline"><span class="spin"></span> amostra ${j.progress}/${j.samples} — janela de ~${fmtDur((j.samples - 1) * j.intervalSeconds)}</div>`
    : `<div class="probe-headline">${esc(j.headline || '')}
        ${j.walRateBytesPerSec ? ` · geracao de WAL <b>${fmtBytes(j.walRateBytesPerSec)}/s</b> (${fmtBytes(j.walGeneratedBytes)} em ${fmtDur(j.elapsedSeconds)})` : ''}</div>
       ${j.insight ? `<div class="finding info"><div class="t">leitura de conjunto</div>
          <div class="d">${esc(j.insight)}</div></div>` : ''}`;

  const slots = (j.slots || []).length ? `<table>
    <thead><tr><th>slot</th><th>veredito</th><th class="num">flush avancou</th>
      <th class="num">restart avancou</th><th class="num">delta retido</th><th>leitura</th></tr></thead>
    <tbody>${j.slots.map(s => `<tr>
      <td><b>${esc(s.slotName)}</b><div class="muted">${esc(s.slotType)}</div></td>
      <td class="verdict-${esc(s.verdict)}">${esc(s.verdict)}</td>
      <td class="num">${fmtBytes(s.flushAdvancedBytes)}</td>
      <td class="num">${fmtBytes(s.restartAdvancedBytes)}</td>
      <td class="num ${s.retainedDeltaBytes > 0 ? 'warm' : ''}">${fmtBytes(s.retainedDeltaBytes)}</td>
      <td class="q">${esc(s.explain)}</td>
    </tr>`).join('')}</tbody></table>` : '<div class="empty">nenhum slot para medir</div>';

  host.innerHTML = head + slots;
}

boot();
