/* PG REAPER — Modulo Performance (Indices + HypoPG + Bloat/VACUUM + pgstattuple + Extensoes). */
(function () {
  'use strict';

  const perfJobs = {};      // dbName -> { timer, jobs }
  const bloatCache = {};    // "db:schema.table" -> result
  const idxBloatCache = {}; // "db:schema.index" -> result
  const hypoResult = {};    // dbName -> result
  const extErrors = {};     // "db:ext" -> { error, needsSuperuser, ddl }
  let extAdminCtx = null;   // { dbName, ext }

  window.cardPerf = function (d) {
    if (d.error) {
      return `<section class="card lv-unknown">
        <div class="card-head">
          <span class="name">${esc(d.label)}</span>
          ${envBadge(d.name)}
          <span class="spacer"></span>
          ${cardRefresh(d.name)}
          <span class="badge unknown">ERRO</span>
        </div>
        <div class="card-error">${esc(d.error)}</div>
      </section>`;
    }

    const v = d.verdict || {};
    const t = d.totals || {};
    const exts = d.extensions?.data || [];
    const hasPgstattuple = exts.some(e => e.name === 'pgstattuple' && e.installed);
    const hasHypopg = exts.some(e => e.name === 'hypopg' && e.installed);
    const meta = dbMeta(d.name);
    const canWrite = meta.perfEnabled !== false;

    const eolBanner = d.pgEolNote
      ? `<div class="finding warn"><div class="t">Versão PostgreSQL fora do suporte LTS</div><div class="d">${esc(d.pgEolNote)}</div></div>`
      : '';

    const kpi = `<div class="wal-strip">
      <div class="wal-stat">
        <span class="k">PostgreSQL</span>
        <span class="v ${d.pgEolNote ? 'warn' : 'plain'}">${esc((d.serverVersion || '').split(' ')[0] || '—')}</span>
        <span class="n">db: ${esc(d.currentDatabase || '—')} · ${d.pgEolNote ? 'EOL' : 'LTS suportado'}</span>
      </div>
      <div class="wal-stat">
        <span class="k">Sugestões de índice</span>
        <span class="v ${t.indexSuggestions > 0 ? 'warn' : ''}">${fmtNum(t.indexSuggestions || 0)}</span>
        <span class="n">${hasHypopg ? 'hypopg ativo (validado)' : 'hypopg ausente'}</span>
      </div>
      <div class="wal-stat">
        <span class="k">Tabelas p/ VACUUM</span>
        <span class="v ${t.bloatedTables > 0 ? 'warn' : ''}">${fmtNum(t.bloatedTables || 0)}</span>
        <span class="n">${fmtNum(t.analyzeNeeded || 0)} precisa(m) ANALYZE</span>
      </div>
      <div class="wal-stat">
        <span class="k">Índices redundantes</span>
        <span class="v ${(t.duplicateIndexes + t.unusedIndexes) > 0 ? 'warn' : ''}">${fmtNum(t.duplicateIndexes || 0)} / ${fmtNum(t.unusedIndexes || 0)}</span>
        <span class="n">duplicados / sem uso</span>
      </div>
      <div class="wal-stat">
        <span class="k">Extensões</span>
        <span class="v ${t.extensionsMissing > 0 ? 'warn' : 'plain'}">${exts.length - (t.extensionsMissing || 0)}/${exts.length}</span>
        <span class="n">${t.extensionsMissing > 0 ? 'clique em Instalar abaixo' : 'todas instaladas'}</span>
      </div>
    </div>`;

    const jobsBox = `<div id="perf-jobs-${esc(d.name)}">${renderJobsHtml(d.name)}</div>`;
    const activeProg = renderActiveProgress(d);

    setTimeout(() => ensureJobsPolled(d.name), 50);

    return `<section class="card lv-${esc(v.level || 'ok')}">
      <div class="card-head">
        <span class="name">${esc(d.label)}</span>
        ${envBadge(d.name)}
        <span class="sub">${esc(d.name)} · ${d.durationMs}ms</span>
        <span class="spacer"></span>
        ${cardRefresh(d.name)}
        <span class="badge ${esc(v.level || 'ok')}">${esc(v.boxLabel || 'OK')}</span>
      </div>
      <div class="reasons">${esc(v.headline || '')}</div>
      ${eolBanner ? `<div class="findings">${eolBanner}</div>` : ''}
      ${kpi}
      ${jobsBox}
      ${activeProg}
      ${panelExtensions(d, canWrite)}
      ${panelSuggestions(d, canWrite, hasHypopg)}
      ${panelBloatTables(d, canWrite, hasPgstattuple)}
      ${panelIndexes(d, canWrite, hasPgstattuple)}
    </section>`;
  };

  function renderActiveProgress(d) {
    const rows = d.activeProgress?.data || [];
    if (!rows.length) return '';
    const html = `<table>
      <thead><tr><th>tipo</th><th>pid</th><th>alvo</th><th>fase</th><th>progresso</th><th class="num">tempo</th></tr></thead>
      <tbody>${rows.map(r => {
        const pct = r.total > 0 ? Math.min(100, Math.round((100 * (r.done || 0)) / r.total)) : null;
        return `<tr>
          <td><span class="tag info">${esc(r.kind)}</span></td>
          <td class="pid">${r.pid}</td>
          <td><b>${esc(r.target)}</b></td>
          <td>${esc(r.phase)}</td>
          <td>${pct === null ? '—' : `<div class="bar"><span style="width:${pct}%"></span></div><div class="muted">${pct}% (${fmtNum(r.done)}/${fmtNum(r.total)})</div>`}</td>
          <td class="num">${fmtDur(r.running_s)}</td>
        </tr>`;
      }).join('')}</tbody>
    </table>`;
    return panel(d.name + ':perfprog', 'Operações em andamento no Postgres', rows.length, 'live', html, true);
  }

  function panelExtensions(d, canWrite) {
    const exts = d.extensions?.data || [];
    const pgMaj = d.pgMajor || 18;
    const cards = exts.map(e => {
      const errObj = extErrors[`${d.name}:${e.name}`];
      const badge = e.installed
        ? `<span class="tag ok">v${esc(e.installedVersion || '?')}</span>`
        : e.available
          ? `<span class="tag warn">não instalada</span>`
          : `<span class="tag crit">pacote ausente</span>`;

      let noteHtml = '';
      if (errObj) {
        noteHtml = `<div class="ext-note err">${esc(errObj.error)}</div>`;
      } else if (!e.installed && !e.available && e.name === 'hypopg') {
        const debCmd = `sudo apt install postgresql-${pgMaj}-hypopg`;
        const rpmCmd = `sudo dnf install hypopg_${pgMaj}`;
        noteHtml = `<div class="ext-note warn">Pacote de SO ausente no servidor PG ${pgMaj}. Instale no host antes de habilitar:</div>
          <div class="ext-cmd"><code>${esc(debCmd)}</code><button class="btn tiny" type="button" onclick="perfCopyText('${esc(debCmd)}',this)">copiar</button></div>
          <div class="ext-cmd"><code>${esc(rpmCmd)}</code><button class="btn tiny" type="button" onclick="perfCopyText('${esc(rpmCmd)}',this)">copiar</button></div>`;
      } else if (!e.installed && e.available && e.requiresSuperuser) {
        noteHtml = `<div class="ext-note warn">Requer superuser para CREATE EXTENSION (não é trusted). Use "Como superuser" — a senha não será salva.</div>`;
      }

      let action = '';
      if (e.installed) {
        action = `<span class="muted">pronta</span>`;
      } else if (!e.available) {
        action = `<span class="muted">instale no OS</span>`;
      } else if (e.requiresSuperuser) {
        action = `<button class="btn tiny primary" onclick="perfOpenExtAdmin('${esc(d.name)}','${esc(e.name)}')">Como superuser</button>`;
        if (canWrite) {
          action = `<button class="btn tiny" onclick="perfInstallExt('${esc(d.name)}','${esc(e.name)}',this)">Tentar com role atual</button>` + action;
        }
      } else if (canWrite) {
        action = `<button class="btn tiny primary" onclick="perfInstallExt('${esc(d.name)}','${esc(e.name)}',this)">Instalar</button>`;
        if (errObj?.needsSuperuser) {
          action += `<button class="btn tiny primary" onclick="perfOpenExtAdmin('${esc(d.name)}','${esc(e.name)}')">Como superuser</button>`;
        }
      } else {
        action = `<button class="btn tiny primary" onclick="perfOpenExtAdmin('${esc(d.name)}','${esc(e.name)}')">Como superuser</button>`;
      }

      return `<div class="ext-card ${e.installed ? 'ok' : (errObj ? 'err' : '')}">
        <div class="ext-top"><b>${esc(e.name)}</b>${badge}</div>
        <div class="ext-desc">${esc(e.description)}</div>
        ${noteHtml}
        <div class="ext-foot">${action}</div>
      </div>`;
    }).join('');
    return panel(
      d.name + ':perfext',
      'Extensões pré-compiladas (Community)',
      `${exts.filter(e => e.installed).length}/${exts.length}`,
      null,
      `<div class="ext-grid">${cards}</div>`,
      exts.some(e => !e.installed)
    );
  }

  function panelSuggestions(d, canWrite, hasHypopg) {
    const { rows, note } = panelData(d.indexSuggestions);
    const body = emptyOr(
      rows,
      note,
      () => rows.map((s, idx) => {
        const proofHtml = s.hypopgTested && s.hypopgUsed
          ? `<span class="tag ok">hypopg: -${esc(s.costReductionPct)}% custo (${Number(s.costBefore).toFixed(1)} → ${Number(s.costAfter).toFixed(1)})</span>`
          : s.hypopgAvailable
            ? `<span class="tag info">hypopg não aplicável nesta query</span>`
            : `<span class="tag warn">instale hypopg p/ provar no EXPLAIN</span>`;

        const planHtml = (s.planBefore || s.planAfter)
          ? `<div class="sug-plan"><b>Plano:</b> ${esc(s.planBefore || '—')} <span>→</span> ${esc(s.planAfter || '—')}</div>`
          : '';

        const existingHtml = (s.existingIndexes || []).length
          ? `<details class="sug-existing"><summary>Ver ${s.existingIndexes.length} índice(s) já existente(s) em ${esc(s.schema)}.${esc(s.table)}</summary>
              <ul>${s.existingIndexes.map(x => `<li><code>${esc(x)}</code></li>`).join('')}</ul>
            </details>`
          : `<div class="muted">${esc(s.dedupNote)}</div>`;

        const payloadKey = `${d.name}:${idx}`;
        window.__perfSuggestions = window.__perfSuggestions || {};
        window.__perfSuggestions[payloadKey] = s;

        return `<div class="sug-card lv-${s.confidence === 'alta' ? 'ok' : 'warn'}">
          <div class="sug-head">
            <div>
              <span class="sug-table">${esc(s.schema)}.${esc(s.table)}</span>
              <span class="sug-cols">(${s.columns.map(c => esc(c)).join(', ')})</span>
            </div>
            <span class="tag ${s.confidence === 'alta' ? 'ok' : 'warn'}">confiança ${esc(s.confidence)}</span>
            ${proofHtml}
            <span class="spacer"></span>
            ${canWrite
              ? `<button class="btn tiny primary" onclick="perfCreateIndex('${esc(payloadKey)}',this)">Criar índice</button>`
              : `<span class="muted">somente leitura</span>`}
          </div>
          <div class="sug-meta">
            <span>queryid <code>${esc(s.queryid)}</code></span>
            <span><b>${fmtNum(s.queryCalls)}</b> calls</span>
            <span>total <b>${fmtDur(s.queryTotalMs / 1000)}</b></span>
            <span>média <b>${fmtNum(s.queryMeanMs)} ms</b></span>
            <span>leituras <b>${fmtNum(s.querySharedBlksRead)}</b> blks</span>
            <span>seq_scan <b>${fmtNum(s.tableSeqScans)}</b> (${fmtNum(s.tableSizeBytes ? Math.round(s.tableSizeBytes / 1024) : 0)} KiB)</span>
          </div>
          <div class="sug-query">
            <code>${esc(s.query)}</code>
            <button class="btn tiny" onclick="perfShowSql('${esc(payloadKey)}')">ver SQL completo</button>
            <button class="btn tiny" onclick="perfCopySql('${esc(payloadKey)}',this)">copiar query</button>
          </div>
          ${planHtml}
          <div class="sug-dedup">✓ ${esc(s.dedupNote)}</div>
          ${existingHtml}
          <pre class="sug-ddl">${esc(s.ddl)}</pre>
        </div>`;
      }).join(''),
      hasHypopg
        ? 'Nenhuma sugestão de índice comprovada pelo hypopg no momento (ótimo sinal!).'
        : 'Nenhuma sugestão clara de índice encontrada nas top queries atuais.'
    );

    const hypoTester = hasHypopg
      ? `<details class="hypo-box">
          <summary>Simulador manual de índice hipotético (hypopg)</summary>
          <div class="hypo-form">
            <div class="sf-grid">
              <div class="sf-field"><label>Schema</label><input id="hypo-schema-${esc(d.name)}" value="public"></div>
              <div class="sf-field"><label>Tabela</label><input id="hypo-table-${esc(d.name)}" placeholder="ex.: orders"></div>
              <div class="sf-field"><label>Colunas (vírgula)</label><input id="hypo-cols-${esc(d.name)}" placeholder="status, created_at"></div>
            </div>
            <div class="sf-field" style="margin-top:8px">
              <label>Query SQL para testar no EXPLAIN</label>
              <textarea id="hypo-sql-${esc(d.name)}" rows="3" placeholder="SELECT * FROM orders WHERE status = 'pending' ORDER BY created_at DESC LIMIT 20"></textarea>
            </div>
            <div style="display:flex;gap:8px;align-items:center;margin-top:8px">
              <button class="btn tiny primary" type="button" onclick="perfTestHypopg('${esc(d.name)}',this)">Testar com hypopg</button>
              <div id="hypo-out-${esc(d.name)}" class="hypo-out">${renderHypoOut(d.name)}</div>
            </div>
          </div>
        </details>`
      : '';

    return panel(
      d.name + ':perfsug',
      'Sugestões de Índices (justificadas por query)',
      rows.length || 0,
      rows.length ? 'ação disponível' : null,
      body + hypoTester,
      true
    );
  }

  function renderHypoOut(dbName) {
    const r = hypoResult[dbName];
    if (!r) return '';
    if (!r.ok) return `<span class="hot">${esc(r.error)}</span>`;
    const cov = r.coveredBy ? ` · <span class="warm">coberto por ${esc(r.coveredBy)}</span>` : '';
    return r.used
      ? `<span class="tag ok">USADO! -${esc(r.costReductionPct)}% (${Number(r.costBefore).toFixed(1)} → ${Number(r.costAfter).toFixed(1)})</span> ${esc(r.planBefore)} → ${esc(r.planAfter)}${cov}`
      : `<span class="tag warn">Não escolhido pelo planner</span> (${Number(r.costBefore).toFixed(1)} → ${Number(r.costAfter).toFixed(1)})${cov}`;
  }

  function panelBloatTables(d, canWrite, hasPgstattuple) {
    const { rows, note } = panelData(d.tables);
    const body = emptyOr(
      rows,
      note,
      () => `<table>
        <thead><tr>
          <th>tabela</th>
          <th class="num">mortas</th>
          <th class="num">tamanho (tab / idx)</th>
          <th class="num">seq / idx scan</th>
          <th>últ. vacuum</th>
          <th>últ. analyze</th>
          <th>ações</th>
        </tr></thead>
        <tbody>${rows.map(t => {
          const bkey = `${d.name}:${t.qualified}`;
          const real = bloatCache[bkey];
          const realHtml = real
            ? (real.ok
              ? `<div class="bloat-result">pgstattuple: mortas <b>${real.deadPct.toFixed(1)}%</b> · livre <b>${real.freePct.toFixed(1)}%</b> · recuperável <b>${fmtBytes(real.reclaimableBytes)}</b></div>`
              : `<div class="bloat-result hot">${esc(real.error)}</div>`)
            : '';
          const lv = t.lastVacuum || t.lastAutovacuum;
          const la = t.lastAnalyze || t.lastAutoanalyze;
          const deadCls = t.bloatLevel === 'crit' ? 'hot' : t.bloatLevel === 'warn' ? 'warm' : '';
          return `<tr>
            <td>
              <b>${esc(t.qualified)}</b>
              <div class="muted">${fmtNum(t.nLiveTuples ?? t.nLiveTup)} vivas</div>
              ${realHtml}
            </td>
            <td class="num ${deadCls}">${fmtNum(t.nDeadTup)}<div class="muted">${t.deadPct.toFixed(1)}%</div></td>
            <td class="num">${fmtBytes(t.tableBytes)}<div class="muted">idx ${fmtBytes(t.indexBytes)}</div></td>
            <td class="num">${fmtNum(t.seqScan)}<div class="muted">idx ${fmtNum(t.idxScan)}</div></td>
            <td>${lv ? fmtDateTime(lv) : '<span class="muted">nunca</span>'}</td>
            <td>${la ? fmtDateTime(la) : '<span class="muted">nunca</span>'}</td>
            <td class="actions">
              ${hasPgstattuple
                ? `<button class="btn tiny" title="Medir bloat real com pgstattuple_approx" onclick="perfMeasureTable('${esc(d.name)}','${esc(t.schema)}','${esc(t.table)}',this)">bloat</button>`
                : ''}
              ${canWrite ? `
                <button class="btn tiny" title="Atualizar estatísticas (online)" onclick="perfVacuum('${esc(d.name)}','${esc(t.schema)}','${esc(t.table)}','analyze')">ANALYZE</button>
                <button class="btn tiny" title="VACUUM (online)" onclick="perfVacuum('${esc(d.name)}','${esc(t.schema)}','${esc(t.table)}','vacuum')">VACUUM</button>
                <button class="btn tiny primary" title="VACUUM (ANALYZE) (online)" onclick="perfVacuum('${esc(d.name)}','${esc(t.schema)}','${esc(t.table)}','vacuum_analyze')">VAC+AN</button>
                <button class="btn tiny danger" title="VACUUM FULL — LOCK EXCLUSIVO!" onclick="perfVacuumFull('${esc(d.name)}','${esc(t.schema)}','${esc(t.table)}')">FULL</button>
              ` : '<span class="muted">RO</span>'}
            </td>
          </tr>`;
        }).join('')}</tbody>
      </table>`,
      'nenhuma tabela de usuário encontrada'
    );
    return panel(d.name + ':perfbloat', 'Bloat & VACUUM (Tabelas)', rows.length || 0, d.totals?.bloatedTables ? `${d.totals.bloatedTables} alerta(s)` : null, body, true);
  }

  function panelIndexes(d, canWrite, hasPgstattuple) {
    const { rows, note } = panelData(d.indexes);
    const body = emptyOr(
      rows,
      note,
      () => `<table>
        <thead><tr>
          <th>índice</th><th>tabela</th><th>tipo</th><th class="num">scans</th><th class="num">tamanho</th><th>status</th><th>ações</th>
        </tr></thead>
        <tbody>${rows.map(ix => {
          const ikey = `${d.name}:${ix.schema}.${ix.indexName}`;
          const real = idxBloatCache[ikey];
          const realHtml = real
            ? (real.ok
              ? `<div class="bloat-result">densidade <b>${real.avgLeafDensity.toFixed(1)}%</b> · frag <b>${real.leafFragmentation.toFixed(1)}%</b></div>`
              : `<div class="bloat-result hot">${esc(real.error)}</div>`)
            : '';
          const badges = [];
          if (!ix.isValid) badges.push('<span class="tag crit">INVÁLIDO</span>');
          if (ix.isPrimary) badges.push('<span class="tag info">PK</span>');
          else if (ix.isUnique) badges.push('<span class="tag info">UNIQUE</span>');
          if (ix.duplicateOf) badges.push(`<span class="tag warn" title="coberto por ${esc(ix.duplicateOf)}">DUPLICADO</span>`);
          if (ix.unused) badges.push('<span class="tag warn">SEM USO</span>');
          if (!badges.length) badges.push('<span class="tag ok">OK</span>');
          const canDrop = canWrite && !ix.isPrimary && !ix.isUnique && (ix.unused || ix.duplicateOf || !ix.isValid);
          return `<tr>
            <td><b>${esc(ix.indexName)}</b><div class="muted">${esc(ix.columns.join(', '))}</div>${realHtml}</td>
            <td>${esc(ix.schema)}.${esc(ix.table)}</td>
            <td><code>${esc(ix.amname)}</code></td>
            <td class="num">${fmtNum(ix.idxScan)}</td>
            <td class="num">${fmtBytes(ix.sizeBytes)}</td>
            <td>${badges.join(' ')}${ix.duplicateOf ? `<div class="muted">coberto por ${esc(ix.duplicateOf)}</div>` : ''}</td>
            <td class="actions">
              ${hasPgstattuple && ix.amname === 'btree'
                ? `<button class="btn tiny" onclick="perfMeasureIndex('${esc(d.name)}','${esc(ix.schema)}','${esc(ix.indexName)}',this)">frag</button>`
                : ''}
              ${canWrite
                ? `<button class="btn tiny" title="REINDEX INDEX CONCURRENTLY (online)" onclick="perfVacuum('${esc(d.name)}','${esc(ix.schema)}','${esc(ix.indexName)}','reindex_concurrently')">REINDEX</button>`
                : ''}
              ${canDrop
                ? `<button class="btn tiny danger" title="DROP INDEX CONCURRENTLY" onclick="perfDropIndex('${esc(d.name)}','${esc(ix.schema)}','${esc(ix.indexName)}')">drop</button>`
                : ''}
            </td>
          </tr>`;
        }).join('')}</tbody>
      </table>`,
      'nenhum índice de usuário encontrado'
    );
    const tag = (d.totals?.duplicateIndexes || d.totals?.unusedIndexes) ? 'revisar' : null;
    return panel(d.name + ':perfidx', 'Índices Existentes (Duplicados & Sem Uso)', rows.length || 0, tag, body, (d.totals?.duplicateIndexes || 0) > 0);
  }

  // ───────────────────────── Jobs assincronos ─────────────────────────

  function renderJobsHtml(dbName) {
    const jobs = perfJobs[dbName]?.jobs || [];
    if (!jobs.length) return '';
    return `<div class="perf-jobs">
      <div class="settings-section-title" style="margin-bottom:6px">Jobs de manutenção</div>
      ${jobs.slice(0, 6).map(j => {
        const cls = j.status === 'ok' ? 'ok' : j.status === 'error' ? 'crit' : 'info';
        const bar = j.pct !== null && j.pct !== undefined
          ? `<div class="bar" style="max-width:180px"><span style="width:${j.pct}%"></span></div>`
          : (j.status === 'running' ? '<span class="spin"></span>' : '');
        return `<div class="job-row">
          <span class="tag ${cls}">${esc(j.kind)}</span>
          <b>${esc(j.target)}</b>
          <span class="muted">${esc(j.phase)}${j.pct !== null && j.pct !== undefined ? ` (${j.pct}%)` : ''} · ${fmtDur(j.elapsedS)}</span>
          ${bar}
          <span class="spacer"></span>
          <span class="muted ${j.status === 'error' ? 'hot' : ''}">${esc(j.error || (j.status === 'ok' ? 'concluído' : ''))}</span>
        </div>`;
      }).join('')}
    </div>`;
  }

  function updateJobsBox(dbName) {
    const box = document.getElementById('perf-jobs-' + dbName);
    if (box) box.innerHTML = renderJobsHtml(dbName);
  }

  async function ensureJobsPolled(dbName) {
    const r = await api('/api/perf/jobs?db=' + encodeURIComponent(dbName));
    if (!r.ok) return;
    perfJobs[dbName] = perfJobs[dbName] || { timer: null, jobs: [] };
    perfJobs[dbName].jobs = r.body.jobs || [];
    updateJobsBox(dbName);
    const hasRunning = perfJobs[dbName].jobs.some(j => j.status === 'running');
    if (hasRunning && !perfJobs[dbName].timer) {
      perfJobs[dbName].timer = setInterval(async () => {
        const prevRunning = (perfJobs[dbName].jobs || []).filter(j => j.status === 'running').map(j => j.id);
        const res = await api('/api/perf/jobs?db=' + encodeURIComponent(dbName));
        if (!res.ok) return;
        perfJobs[dbName].jobs = res.body.jobs || [];
        updateJobsBox(dbName);
        const stillRunning = perfJobs[dbName].jobs.some(j => j.status === 'running');
        if (!stillRunning) {
          clearInterval(perfJobs[dbName].timer);
          perfJobs[dbName].timer = null;
          if (prevRunning.length) {
            const done = perfJobs[dbName].jobs.filter(j => prevRunning.includes(j.id));
            for (const j of done) {
              toast(
                `<b>${esc(j.kind)}</b> em <code>${esc(j.target)}</code>: ${esc(j.status === 'ok' ? 'concluído' : (j.error || 'falhou'))}`,
                j.status === 'ok' ? 'ok' : 'err',
                8000
              );
            }
            if (typeof refreshDb === 'function' && S.view === 'perf' && S.selected === dbName) {
              await refreshDb(dbName);
            }
          }
        }
      }, 1500);
    }
  }

  // ───────────────────────── Ações globais ─────────────────────────

  window.perfInstallExt = async function (dbName, ext, btn) {
    if (btn) { btn.disabled = true; btn.textContent = 'Instalando…'; }
    delete extErrors[`${dbName}:${ext}`];
    const r = await jsonPost('/api/perf/ext/install', { database: dbName, extension: ext });
    if (r.ok) {
      toast(`Extensão <b>${esc(ext)}</b> instalada!`, 'ok');
      await refreshDb(dbName);
    } else {
      const errMsg = r.body.error || 'erro desconhecido';
      extErrors[`${dbName}:${ext}`] = {
        error: errMsg,
        needsSuperuser: !!r.body.needsSuperuser,
        ddl: r.body.ddl || `CREATE EXTENSION IF NOT EXISTS ${ext};`,
      };
      toast(`Falha ao instalar <b>${esc(ext)}</b>: ${esc(errMsg)}`, 'err', 12000);
      render();
      if (r.body.needsSuperuser) {
        window.perfOpenExtAdmin(dbName, ext);
      }
    }
  };

  window.perfOpenExtAdmin = function (dbName, ext) {
    extAdminCtx = { dbName, ext };
    const scrim = document.getElementById('ext-admin-scrim');
    if (!scrim) return;
    document.getElementById('ext-admin-title').textContent = `Instalar ${ext} como superuser`;
    document.getElementById('ext-admin-desc').innerHTML =
      `Executa <code>CREATE EXTENSION IF NOT EXISTS ${esc(ext)};</code>` +
      (ext === 'pgstattuple' ? ' e concede <code>pg_stat_scan_tables</code> ao usuário do app.' : '.') +
      ' A senha é usada apenas agora e <b>não</b> é salva em disco nem no log.';
    document.getElementById('ext-admin-pass').value = '';
    const errEl = document.getElementById('ext-admin-err');
    errEl.hidden = true;
    errEl.textContent = '';
    scrim.hidden = false;
    setTimeout(() => document.getElementById('ext-admin-pass').focus(), 40);
  };

  window.hideExtAdminModal = function () {
    const scrim = document.getElementById('ext-admin-scrim');
    if (scrim) scrim.hidden = true;
    const pass = document.getElementById('ext-admin-pass');
    if (pass) pass.value = '';
    extAdminCtx = null;
  };

  window.perfCopyText = async function (text, btn) {
    try {
      await navigator.clipboard.writeText(text);
      if (btn) { btn.textContent = 'copiado'; setTimeout(() => { btn.textContent = 'copiar'; }, 1500); }
    } catch {
      toast('Use Ctrl+C: ' + esc(text), 'info', 8000);
    }
  };

  window.addEventListener('DOMContentLoaded', () => {
    const form = document.getElementById('ext-admin-form');
    if (!form) return;
    form.onsubmit = async e => {
      e.preventDefault();
      if (!extAdminCtx) return;
      const { dbName, ext } = extAdminCtx;
      const adminUser = document.getElementById('ext-admin-user').value.trim();
      const adminPassword = document.getElementById('ext-admin-pass').value;
      const submitBtn = document.getElementById('ext-admin-submit');
      const errEl = document.getElementById('ext-admin-err');
      errEl.hidden = true;
      submitBtn.disabled = true;
      submitBtn.textContent = 'Instalando…';
      try {
        const r = await jsonPost('/api/perf/ext/install', {
          database: dbName,
          extension: ext,
          adminUser,
          adminPassword,
        });
        if (r.ok) {
          delete extErrors[`${dbName}:${ext}`];
          window.hideExtAdminModal();
          toast(esc(r.body.message || `Extensão ${ext} instalada!`), 'ok', 8000);
          await refreshDb(dbName);
        } else {
          errEl.textContent = r.body.error || 'Falha ao instalar extensão.';
          errEl.hidden = false;
        }
      } finally {
        submitBtn.disabled = false;
        submitBtn.textContent = 'Instalar agora';
      }
    };
  });

  window.perfMeasureTable = async function (dbName, schema, table, btn) {
    if (btn) { btn.disabled = true; btn.textContent = '…'; }
    const r = await api(`/api/perf/bloat/table?db=${encodeURIComponent(dbName)}&schema=${encodeURIComponent(schema)}&table=${encodeURIComponent(table)}`);
    bloatCache[`${dbName}:${schema}.${table}`] = r.ok ? r.body : { ok: false, error: r.body.error || 'falha' };
    render();
  };

  window.perfMeasureIndex = async function (dbName, schema, indexName, btn) {
    if (btn) { btn.disabled = true; btn.textContent = '…'; }
    const r = await api(`/api/perf/bloat/index?db=${encodeURIComponent(dbName)}&schema=${encodeURIComponent(schema)}&indexName=${encodeURIComponent(indexName)}`);
    idxBloatCache[`${dbName}:${schema}.${indexName}`] = r.ok ? r.body : { ok: false, error: r.body.error || 'falha' };
    render();
  };

  window.perfVacuum = async function (dbName, schema, table, mode) {
    const label = mode.replace(/_/g, ' ').toUpperCase();
    if (!confirm(`Executar ${label} em ${schema}.${table}?`)) return;
    const r = await jsonPost('/api/perf/vacuum', { database: dbName, schema, table, mode });
    if (!r.ok) {
      toast(`Falha: ${esc(r.body.error || 'erro')}`, 'err', 9000);
      return;
    }
    toast(`Job <b>${esc(label)}</b> iniciado em <code>${esc(schema)}.${esc(table)}</code>`, 'info');
    ensureJobsPolled(dbName);
  };

  window.perfVacuumFull = async function (dbName, schema, table) {
    const typed = prompt(
      `⚠️ ATENÇÃO: VACUUM FULL aplica LOCK EXCLUSIVO (ACCESS EXCLUSIVE) em "${schema}.${table}", bloqueando leituras e escritas e exigindo espaço livre em disco.\n\nPara confirmar, digite exatamente o nome da tabela: ${table}`
    );
    if (typed === null) return;
    const r = await jsonPost('/api/perf/vacuum', { database: dbName, schema, table, mode: 'vacuum_full', confirmText: typed });
    if (!r.ok) {
      toast(`Recusado: ${esc(r.body.error || 'erro')}`, 'err', 9000);
      return;
    }
    toast(`Job <b>VACUUM FULL</b> iniciado em <code>${esc(schema)}.${esc(table)}</code>`, 'info');
    ensureJobsPolled(dbName);
  };

  window.perfCreateIndex = async function (key, btn) {
    const s = window.__perfSuggestions?.[key];
    if (!s) return;
    if (!confirm(`Criar índice de forma online (CONCURRENTLY)?\n\n${s.ddl}\n\nJustificativa: queryid ${s.queryid} (${s.queryCalls} calls, ${s.queryTotalMs} ms)`)) return;
    if (btn) { btn.disabled = true; btn.textContent = 'Criando…'; }
    const dbName = key.split(':')[0];
    const r = await jsonPost('/api/perf/index/create', {
      database: dbName,
      schema: s.schema,
      table: s.table,
      indexName: s.suggestedName,
      columns: s.columns,
      indexType: s.indexType,
      queryid: s.queryid,
      query: s.queryFull,
    });
    if (!r.ok) {
      toast(`Falha ao criar índice: ${esc(r.body.error || 'erro')}`, 'err', 10000);
      if (btn) { btn.disabled = false; btn.textContent = 'Criar índice'; }
      return;
    }
    toast(`Criação do índice <b>${esc(s.suggestedName)}</b> iniciada em segundo plano (CONCURRENTLY)`, 'info', 8000);
    ensureJobsPolled(dbName);
  };

  window.perfDropIndex = async function (dbName, schema, indexName) {
    const typed = prompt(`Remover índice "${schema}.${indexName}" via DROP INDEX CONCURRENTLY.\n\nDigite exatamente o nome do índice para confirmar: ${indexName}`);
    if (typed === null) return;
    const r = await jsonPost('/api/perf/index/drop', { database: dbName, schema, indexName, confirmText: typed });
    if (!r.ok) {
      toast(`Falha: ${esc(r.body.error || 'erro')}`, 'err', 10000);
      return;
    }
    toast(`Índice <b>${esc(indexName)}</b> removido!`, 'ok');
    await refreshDb(dbName);
  };

  window.perfTestHypopg = async function (dbName, btn) {
    const schema = document.getElementById('hypo-schema-' + dbName).value.trim() || 'public';
    const table = document.getElementById('hypo-table-' + dbName).value.trim();
    const cols = document.getElementById('hypo-cols-' + dbName).value.split(',').map(s => s.trim()).filter(Boolean);
    const query = document.getElementById('hypo-sql-' + dbName).value.trim();
    if (!table || !cols.length || !query) {
      toast('Preencha tabela, colunas e query SQL.', 'err');
      return;
    }
    if (btn) { btn.disabled = true; btn.textContent = 'Testando…'; }
    const r = await jsonPost('/api/perf/hypopg/test', { database: dbName, schema, table, columns: cols, indexType: 'btree', query });
    hypoResult[dbName] = r.ok ? r.body : { ok: false, error: r.body.error || 'erro' };
    const out = document.getElementById('hypo-out-' + dbName);
    if (out) out.innerHTML = renderHypoOut(dbName);
    if (btn) { btn.disabled = false; btn.textContent = 'Testar com hypopg'; }
  };

  window.perfShowSql = function (key) {
    const s = window.__perfSuggestions?.[key];
    if (!s) return;
    document.getElementById('qv-title').textContent = `queryid ${s.queryid} · ${s.schema}.${s.table}`;
    document.getElementById('qv-meta').textContent =
      `calls=${s.queryCalls} · total=${s.queryTotalMs}ms · mean=${s.queryMeanMs}ms · blks_read=${s.querySharedBlksRead}\nDDL sugerido: ${s.ddl}`;
    document.getElementById('qv-size').textContent = `${fmtNum(s.queryFull.length)} caracteres`;
    const ta = document.getElementById('qv-text');
    ta.value = s.queryFull;
    document.getElementById('qv').hidden = false;
    ta.focus();
    ta.select();
  };

  window.perfCopySql = async function (key, btn) {
    const s = window.__perfSuggestions?.[key];
    if (!s) return;
    try {
      await navigator.clipboard.writeText(s.queryFull);
      if (btn) { btn.textContent = 'copiado'; setTimeout(() => { btn.textContent = 'copiar query'; }, 1500); }
    } catch {
      window.perfShowSql(key);
    }
  };
})();
