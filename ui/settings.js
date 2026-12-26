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
    $id('inst-kill-en').checked = false;
    $id('inst-kill-user').value = '';
    $id('inst-kill-pass').value = '';
    $id('inst-drop-en').checked = false;
    $id('inst-drop-user').value = '';
    $id('inst-drop-pass').value = '';
    $id('btn-del-inst').hidden = true;
    syncCredToggles();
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
    $id('inst-kill-en').checked = !!inst.killEnabled;
    $id('inst-kill-user').value = inst.killUser || '';
    $id('inst-kill-pass').value = '';
    $id('inst-drop-en').checked = !!inst.dropEnabled;
    $id('inst-drop-user').value = inst.dropUser || '';
    $id('inst-drop-pass').value = '';
    $id('btn-del-inst').hidden = false;
    syncCredToggles();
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
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'inst-item' + (currentEditing === inst.name ? ' active' : '');
      const envCls = inst.env === 'hml' ? 'info' : 'warn';
      btn.innerHTML = `
        <div class="inst-item-top">
          <b>${esc(inst.label || inst.name)}</b>
          <span class="mini ${envCls}">${esc((inst.env || 'prod').toUpperCase())}</span>
        </div>
        <div class="inst-item-sub">${esc(inst.host)}:${inst.port}/${esc(inst.database)}</div>
      `;
      btn.onclick = () => {
        fillForm(inst);
        renderSettingsList(cachedSettings);
      };
      listEl.appendChild(btn);

      const opt = document.createElement('option');
      opt.value = inst.name;
      opt.textContent = inst.label || inst.name;
      if (inst.name === data.authDatabase) opt.selected = true;
      authSel.appendChild(opt);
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
    if (welcome && (!cachedSettings || cachedSettings.instances.length === 0)) {
      resetInstanceForm();
      setMsg('Bem-vindo ao PG REAPER! Cadastre sua primeira instância PostgreSQL para começar — senhas são salvas cifradas no Windows DPAPI.', 'info');
    }
  };

  window.hideSettings = function () {
    $id('settings-scrim').hidden = true;
  };

  async function testConn() {
    const btn = $id('btn-test-inst');
    btn.disabled = true;
    btn.textContent = 'Testando…';
    setMsg('Conectando ao PostgreSQL…', 'info');
    try {
      const r = await window.__TAURI__.core.invoke('test_instance_connection', { input: collectInput() });
      setMsg(`Conectado em ${r.ms} ms · PG ${r.version} · usuário ${r.user}`, 'ok');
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
      setMsg(`Instância '${r.name}' salva no cofre Windows DPAPI.`, 'ok');
      await loadSettings();
      const saved = cachedSettings.instances.find(i => i.name === r.name);
      if (saved) fillForm(saved);
      if (typeof toast === 'function') toast(`Instância <b>${esc(r.name)}</b> salva`, 'ok');
      // Atualiza sessao/tela principal se ja estiver pronto
      const sess = await api('/api/session');
      S.session = sess.body || {};
      if (S.session.authenticated && typeof start === 'function') {
        await start();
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
      const sess = await api('/api/session');
      S.session = sess.body || {};
      if (S.session.authenticated && typeof start === 'function') await start();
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
    $id('instance-form').onsubmit = saveInst;
    $id('btn-save-auth').onclick = saveAuth;
    document.addEventListener('keydown', e => {
      if (e.key === 'Escape' && !$id('settings-scrim').hidden) hideSettings();
    });
  });
})();
