/* PG REAPER — Onboarding & Gerenciador visual de instancias (DPAPI, zero YAML, zero CMD). */
(function () {
  let currentEditing = null;
  let cachedSettings = null;

  const $id = id => document.getElementById(id);

  function setMsg(text, kind = 'info') {
    const el = $id('inst-msg');
    if (!el) return;
    el.className = 'sf-msg ' + kind;
    el.textContent = text;
    el.hidden = !text;
  }

  function syncCredToggles() {
    $id('sf-kill-creds').hidden = !$id('inst-kill-en').checked;
    $id('sf-drop-creds').hidden = !$id('inst-drop-en').checked;
  }

  function syncEnterButton() {
    const enterBtn = $id('btn-enter-inst');
    const saveBtn = $id('btn-save-inst');
    const hasSaved = !!currentEditing;
    if (enterBtn) enterBtn.hidden = !hasSaved;
    if (saveBtn) saveBtn.className = hasSaved ? 'btn' : 'btn primary';
  }

  window.resetInstanceForm = function () {
    currentEditing = null;
    $id('inst-form-title').textContent = 'Adicionar instância';
    $id('inst-name').value = '';
    $id('inst-name').disabled = false;
    $id('inst-label').value = '';
    $id('inst-env').value = 'prod';
    $id('inst-host').value = '';
    $id('inst-port').value = '5432';
    $id('inst-db').value = 'postgres';
    $id('inst-ssl').value = 'prefer';
    $id('inst-trust-cert').checked = true;
    $id('inst-ro-user').value = '';
    $id('inst-ro-pass').value = '';
    $id('inst-ro-pass').placeholder = 'obrigatória para nova instância';
    if ($id('inst-perf-en')) $id('inst-perf-en').checked = true;
    $id('inst-kill-en').checked = false;
    $id('inst-kill-user').value = '';
    $id('inst-kill-pass').value = '';
    $id('inst-drop-en').checked = false;
    $id('inst-drop-user').value = '';
    $id('inst-drop-pass').value = '';
    $id('btn-del-inst').hidden = true;
    syncCredToggles();
    syncEnterButton();
    setMsg('');
  };

  function fillForm(inst) {
    currentEditing = inst.name;
    $id('inst-form-title').textContent = 'Editar: ' + (inst.label || inst.name);
    $id('inst-name').value = inst.name;
    $id('inst-name').disabled = true;
    $id('inst-label').value = inst.label || '';
    $id('inst-env').value = inst.env || 'prod';
    $id('inst-host').value = inst.host || '';
    $id('inst-port').value = inst.port || 5432;
    $id('inst-db').value = inst.database || 'postgres';
    $id('inst-ssl').value = inst.sslMode || 'prefer';
    $id('inst-trust-cert').checked = inst.trustServerCert !== false;
    $id('inst-ro-user').value = inst.roUser || '';
    $id('inst-ro-pass').value = '';
    $id('inst-ro-pass').placeholder = inst.hasRoPassword ? 'salva no DPAPI — vazio mantém' : 'informe a senha';
    if ($id('inst-perf-en')) $id('inst-perf-en').checked = inst.perfEnabled !== false;
    $id('inst-kill-en').checked = !!inst.killEnabled;
    $id('inst-kill-user').value = inst.killUser || '';
    $id('inst-kill-pass').value = '';
    $id('inst-drop-en').checked = !!inst.dropEnabled;
    $id('inst-drop-user').value = inst.dropUser || '';
    $id('inst-drop-pass').value = '';
    $id('btn-del-inst').hidden = false;
    syncCredToggles();
    syncEnterButton();
    setMsg('');
  }

  function collectInput() {
    return {
      name: $id('inst-name').value.trim(),
      label: $id('inst-label').value.trim(),
      env: $id('inst-env').value,
      host: $id('inst-host').value.trim(),
      port: Number($id('inst-port').value) || 5432,
      database: $id('inst-db').value.trim() || 'postgres',
      sslMode: $id('inst-ssl').value,
      trustServerCert: $id('inst-trust-cert').checked,
      roUser: $id('inst-ro-user').value.trim(),
      roPassword: $id('inst-ro-pass').value || null,
      perfEnabled: $id('inst-perf-en') ? $id('inst-perf-en').checked : true,
      killEnabled: $id('inst-kill-en').checked,
      killUser: $id('inst-kill-user').value.trim() || null,
      killPassword: $id('inst-kill-pass').value || null,
      dropEnabled: $id('inst-drop-en').checked,
      dropUser: $id('inst-drop-user').value.trim() || null,
      dropPassword: $id('inst-drop-pass').value || null,
    };
  }

  function renderSettingsList(data) {
    cachedSettings = data;
    $id('settings-datadir').textContent = data.dataDir || '';
    const listEl = $id('settings-instances');
    const authSel = $id('cfg-auth-db');
    $id('cfg-require-login').checked = !!data.requireLogin;

    listEl.innerHTML = '';
    authSel.innerHTML = '';

    if (!data.instances || data.instances.length === 0) {
      listEl.innerHTML = '<div class="empty">Nenhuma instância cadastrada ainda. Preencha o formulário ao lado.</div>';
      return;
    }

    for (const inst of data.instances) {
      const card = document.createElement('div');
      card.className = 'inst-item' + (currentEditing === inst.name ? ' active' : '');
      card.setAttribute('role', 'button');
      card.tabIndex = 0;
      const envCls = inst.env === 'hml' ? 'info' : 'warn';
      card.innerHTML = `
        <div class="inst-item-top">
          <b>${esc(inst.label || inst.name)}</b>
          <span class="mini ${envCls}">${esc((inst.env || 'prod').toUpperCase())}</span>
        </div>
        <div class="inst-item-sub">${esc(inst.host)}:${inst.port}/${esc(inst.database)}</div>
        <div class="inst-item-actions">
          <button type="button" class="btn tiny inst-enter-btn" title="Abrir ${esc(inst.label || inst.name)} no app">Acessar →</button>
        </div>
      `;
      const selectForEdit = () => {
        fillForm(inst);
        renderSettingsList(cachedSettings);
      };
      card.onclick = selectForEdit;
      card.onkeydown = ev => {
        if (ev.target === card && (ev.key === 'Enter' || ev.key === ' ')) {
          ev.preventDefault();
          selectForEdit();
        }
      };
      card.querySelector('.inst-enter-btn').onclick = ev => {
        ev.stopPropagation();
        enterInstance(inst.name);
      };
      listEl.appendChild(card);

      const opt = document.createElement('option');
      opt.value = inst.name;
      opt.textContent = inst.label || inst.name;
      if (inst.name === data.authDatabase) opt.selected = true;
      authSel.appendChild(opt);
    }
  }

  async function refreshSession() {
    if (typeof api !== 'function') return {};
    const sess = await api('/api/session');
    S.session = sess.body || {};
    const logoutBtn = $id('logout');
    if (logoutBtn) logoutBtn.hidden = S.session.requireLogin === false;
    return S.session;
  }

  async function enterInstance(name) {
    const targetName = name || currentEditing;
    if (!targetName) return;
    const enterBtn = $id('btn-enter-inst');
    if (enterBtn) { enterBtn.disabled = true; enterBtn.textContent = 'Abrindo…'; }
    try {
      const sess = await refreshSession();
      if (sess.hasDatabases === false) {
        setMsg('Cadastre e salve pelo menos uma instância antes de acessar.', 'err');
        return;
      }
      if (typeof store !== 'undefined') {
        const inst = cachedSettings?.instances?.find(i => i.name === targetName);
        if (inst?.env) store.set('env', inst.env);
        store.set('selected', targetName);
      }
      $id('settings-scrim').hidden = true;
      if (!sess.authenticated) {
        if (typeof showLogin === 'function') {
          const authLabel = sess.authTarget || targetName;
          showLogin(`Faça login no Postgres (${authLabel}) para acessar o app.`);
        }
        return;
      }
      if (typeof start === 'function') {
        await start(targetName);
      }
    } catch (e) {
      setMsg(String(e), 'err');
    } finally {
      if (enterBtn) { enterBtn.disabled = false; enterBtn.textContent = 'Acessar instância →'; }
    }
  }

  async function loadSettings() {
    if (!window.__TAURI__?.core?.invoke) return;
    try {
      const data = await window.__TAURI__.core.invoke('get_settings_ui');
      renderSettingsList(data);
    } catch (e) {
      setMsg(String(e), 'err');
    }
  }

  window.showSettings = async function (welcome = false) {
    $id('settings-scrim').hidden = false;
    await loadSettings();
    const instances = cachedSettings?.instances || [];
    if (instances.length === 0) {
      resetInstanceForm();
      if (welcome) {
        setMsg('Bem-vindo ao PG REAPER! Cadastre sua primeira instância PostgreSQL para começar — senhas são salvas cifradas no Windows DPAPI.', 'info');
      }
      return;
    }
    const existing = currentEditing && instances.find(i => i.name === currentEditing);
    const active = existing
      || (typeof S !== 'undefined' && S.selected && instances.find(i => i.name === S.selected))
      || instances[0];
    if (active) {
      fillForm(active);
      renderSettingsList(cachedSettings);
    }
  };

  window.hideSettings = async function () {
    $id('settings-scrim').hidden = true;
    try {
      const sess = await refreshSession();
      if (!sess.authenticated && sess.hasDatabases !== false && typeof showLogin === 'function') {
        const authLabel = sess.authTarget || '';
        showLogin(authLabel ? `Faça login no Postgres (${authLabel}) para acessar o app.` : undefined);
      }
    } catch {
      /* segue fechado se a sessao nao puder ser consultada */
    }
  };

  async function testConn() {
    const btn = $id('btn-test-inst');
    btn.disabled = true;
    btn.textContent = 'Testando…';
    setMsg('Conectando ao PostgreSQL…', 'info');
    try {
      const r = await window.__TAURI__.core.invoke('test_instance_connection', { input: collectInput() });
      const hint = currentEditing
        ? ' · Clique em "Acessar instância →" para entrar.'
        : ' · Agora clique em "Salvar instância".';
      setMsg(`Conectado em ${r.ms} ms · PG ${r.version} · usuário ${r.user}${hint}`, 'ok');
    } catch (e) {
      setMsg(String(e), 'err');
    } finally {
      btn.disabled = false;
      btn.textContent = 'Testar conexão';
    }
  }

  async function saveInst(e) {
    e.preventDefault();
    const btn = $id('btn-save-inst');
    btn.disabled = true;
    try {
      const r = await window.__TAURI__.core.invoke('save_instance', { input: collectInput() });
      await loadSettings();
      const saved = cachedSettings.instances.find(i => i.name === r.name);
      if (saved) {
        fillForm(saved);
        renderSettingsList(cachedSettings);
      }
      setMsg(`Instância '${r.name}' salva no cofre Windows DPAPI. Clique em "Acessar instância →" para entrar.`, 'ok');
      if (typeof toast === 'function') toast(`Instância <b>${esc(r.name)}</b> salva`, 'ok');
      const sess = await refreshSession();
      if (sess.authenticated && typeof start === 'function') {
        await start(r.name);
      }
    } catch (err) {
      setMsg(String(err), 'err');
    } finally {
      btn.disabled = false;
    }
  }

  async function delInst() {
    if (!currentEditing) return;
    if (!confirm(`Excluir a instância '${currentEditing}' e remover suas senhas do cofre DPAPI?`)) return;
    try {
      await window.__TAURI__.core.invoke('delete_instance', { name: currentEditing });
      resetInstanceForm();
      await loadSettings();
      if (typeof toast === 'function') toast('Instância removida', 'info');
      const sess = await refreshSession();
      if (sess.authenticated && typeof start === 'function') await start();
    } catch (err) {
      setMsg(String(err), 'err');
    }
  }

  async function saveAuth() {
    try {
      await window.__TAURI__.core.invoke('save_auth_settings', {
        requireLogin: $id('cfg-require-login').checked,
        authDatabase: $id('cfg-auth-db').value || '',
      });
      await refreshSession();
      setMsg('Preferência de autenticação salva.', 'ok');
      if (typeof toast === 'function') toast('Configuração de login atualizada', 'ok');
    } catch (err) {
      setMsg(String(err), 'err');
    }
  }

  window.addEventListener('DOMContentLoaded', () => {
    const btn = $id('btn-settings');
    if (btn) btn.onclick = () => showSettings(false);
    $id('inst-kill-en').onchange = syncCredToggles;
    $id('inst-drop-en').onchange = syncCredToggles;
    $id('btn-test-inst').onclick = testConn;
    $id('btn-del-inst').onclick = delInst;
    $id('btn-enter-inst').onclick = () => enterInstance(currentEditing);
    $id('instance-form').onsubmit = saveInst;
    $id('btn-save-auth').onclick = saveAuth;
    document.addEventListener('keydown', e => {
      if (e.key === 'Escape' && !$id('settings-scrim').hidden) hideSettings();
    });
  });
})();
