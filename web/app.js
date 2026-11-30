'use strict';
// Kura (蔵) web client. Plain JavaScript, no build step.

// ------------------------------------------------------------------ helpers
const $ = (sel, el = document) => el.querySelector(sel);
const h = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const isMac = /Mac/.test(navigator.platform);

const TAGS = [
  // Default connection tags (names from the original; colours estimated).
  { id: 'local', color: '#4caf50' },
  { id: 'testing', color: '#9b59b6' },
  { id: 'development', color: '#3b82f6' },
  { id: 'staging', color: '#f59e0b' },
  { id: 'production', color: '#e53935' },
];
const tagColor = (t) => `var(--tag-${(TAGS.find((x) => x.id === t) || TAGS[0]).id})`;
const DRIVERS = [
  { id: 'sqlite', name: 'SQLite', short: 'Lite' },
  { id: 'postgres', name: 'PostgreSQL', short: 'Pg' },
  { id: 'mysql', name: 'MySQL', short: 'My' },
];
const driverName = (d) => (DRIVERS.find((x) => x.id === d) || { name: d }).name;
const driverShort = (d) => (DRIVERS.find((x) => x.id === d) || { short: '?' }).short;

const ICONS = {
  plug: '<path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"/>',
  power: '<path d="M12 3v8"/><path d="M6.3 6.3a8 8 0 1 0 11.4 0"/>',
  history: '<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5M12 7v5l3 2"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  folderPlus: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M12 10v6M9 13h6"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="M20 20l-4.2-4.2"/>',
  sync: '<path d="M20 11a8 8 0 0 0-14.3-4.9L4 8"/><path d="M4 4v4h4M4 13a8 8 0 0 0 14.3 4.9L20 16"/><path d="M20 20v-4h-4"/>',
  back: '<path d="M15 5l-7 7 7 7"/>',
  menu: '<path d="M4 7h16M4 12h16M4 17h16"/>',
  refresh: '<path d="M20 12a8 8 0 1 1-2.3-5.7L20 8"/><path d="M20 3v5h-5"/>',
  table: '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M3.5 9.5h17M3.5 14.5h17M10 9.5v10"/>',
  view: '<path d="M2 12s3.5-6.5 10-6.5S22 12 22 12s-3.5 6.5-10 6.5S2 12 2 12z"/><circle cx="12" cy="12" r="2.8"/>',
  sql: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 9l3 3-3 3M12.5 15H17"/>',
  filter: '<path d="M4 5h16l-6 7.5V19l-4-2v-4.5z"/>',
  play: '<path d="M7 4.5v15l12-7.5z"/>',
  window: '<rect x="3" y="5" width="14" height="12" rx="2"/><path d="M7 5V4a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1h-3"/>',
  lock: '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  unlock: '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 7.5-2"/>',
  palette: '<path d="M12 3a9 9 0 1 0 0 18c1.1 0 1.5-.8 1.2-1.6-.4-1 .2-2.4 1.6-2.4H17a4 4 0 0 0 4-4c0-5.5-4-10-9-10z"/><circle cx="7.5" cy="11" r="1.2"/><circle cx="10.5" cy="7" r="1.2"/><circle cx="15" cy="7.5" r="1.2"/>',
  download: '<path d="M12 4v11M7 10l5 5 5-5M5 20h14"/>',
  upload: '<path d="M12 20V9M7 14l5-5 5 5M5 4h14"/>',
  db: '<ellipse cx="12" cy="6" rx="7" ry="3"/><path d="M5 6v12c0 1.7 3.1 3 7 3s7-1.3 7-3V6M5 12c0 1.7 3.1 3 7 3s7-1.3 7-3"/>',
};
const icon = (n) => `<svg class="i" viewBox="0 0 24 24">${ICONS[n] || ''}</svg>`;

async function api(method, path, body) {
  const res = await fetch('/api' + path, {
    method,
    headers: body ? { 'Content-Type': 'application/json' } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  let data = {};
  try { data = await res.json(); } catch (_) { /* empty */ }
  if (!res.ok) {
    const err = new Error(data.error || res.statusText);
    if (data.needs_confirm) { err.needsConfirm = true; err.sql = data.sql || []; }
    throw err;
  }
  return data;
}

function toast(msg, err = false) {
  const t = $('#toast');
  t.textContent = msg;
  t.className = 'toast' + (err ? ' err' : '');
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add('hidden'), err ? 6000 : 2600);
}

function showMenu(x, y, items) {
  const m = $('#menu');
  m.innerHTML = items.map((it, i) => it === '-' ? '<hr>' : `<div data-i="${i}" class="${it.danger ? 'danger' : ''}">${h(it.label)}</div>`).join('');
  m.classList.remove('hidden');
  m.style.left = '0px'; m.style.top = '0px';
  const r = m.getBoundingClientRect();
  m.style.left = Math.max(6, Math.min(x, innerWidth - r.width - 6)) + 'px';
  m.style.top = Math.max(6, Math.min(y, innerHeight - r.height - 6)) + 'px';
  m.onclick = (e) => {
    const i = e.target.dataset.i;
    if (i === undefined) return;
    hideMenu();
    items[+i].run();
  };
}
function hideMenu() { $('#menu').classList.add('hidden'); }
document.addEventListener('click', (e) => { if (!e.target.closest('#menu')) hideMenu(); });
window.addEventListener('blur', hideMenu);

// Long-press opens the same context menus on touch screens (iOS Safari never fires `contextmenu` for it).
// `held` suppresses the click the lift would otherwise send, which would hide the menu or open the row underneath.
let holdTimer = 0, holdFrom = null, held = false;
const holdStop = () => { clearTimeout(holdTimer); holdFrom = null; };
document.addEventListener('touchstart', (e) => {
  holdStop(); held = false;
  if (e.touches.length !== 1) return;
  const { clientX, clientY } = e.touches[0], el = e.target;
  holdFrom = { x: clientX, y: clientY };
  holdTimer = setTimeout(() => { held = true; el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX, clientY })); }, 500);
}, { passive: true });
document.addEventListener('touchmove', (e) => {
  const t = e.touches[0];
  if (holdFrom && t && Math.hypot(t.clientX - holdFrom.x, t.clientY - holdFrom.y) > 10) holdStop();
}, { passive: true });
document.addEventListener('touchend', (e) => { holdStop(); if (held) { held = false; e.preventDefault(); } });
document.addEventListener('touchcancel', holdStop, { passive: true });
document.addEventListener('contextmenu', (e) => { if (e.isTrusted) held = true; holdStop(); }, { passive: true });

function openModal(html, onReady) {
  const m = $('#modal');
  m.innerHTML = `<div class="modal">${html}</div>`;
  m.classList.remove('hidden');
  m.onmousedown = (e) => { if (e.target === m) closeModal(); };
  if (onReady) onReady(m.firstElementChild);
}
function closeModal() { const m = $('#modal'); m.classList.add('hidden'); m.innerHTML = ''; }

// ------------------------------------------------------------------ state
const S = {
  info: { name: 'Kura', version: '' },
  view: 'connections', // or 'history'
  conns: [],
  groups: [],
  search: '',
  selected: null,
  history: [],
  ws: null,
  connError: '',
  histError: '',
};

async function loadConnections() {
  let d;
  try {
    d = await api('GET', '/connections');
  } catch (e) {
    S.connError = e.message;
    throw e;
  }
  S.connError = '';
  S.conns = d.connections;
  S.groups = d.groups || [];
}

// ------------------------------------------------------------------ welcome
function connSub(c) {
  if (c.driver === 'sqlite') return c.file || 'No file chosen';
  const port = c.port || (c.driver === 'mysql' ? 3306 : 5432);
  return `${c.user ? c.user + '@' : ''}${c.host || '127.0.0.1'}:${port}${c.database ? ' / ' + c.database : ''}`;
}

function renderWelcome() {
  const q = S.search.trim().toLowerCase();
  const match = (c) => !q || [c.name, c.host, c.database, c.file, c.user, driverName(c.driver), c.tag, c.group]
    .some((v) => String(v || '').toLowerCase().includes(q));
  let list = '';
  if (S.view === 'history') {
    list = S.histError
      ? `<div class="empty"><div>${h(S.histError)}</div></div>`
      : S.history.length
      ? S.history.map((e) => `<div class="hist"><div class="when">${h(e.connection_name)} · ${h(new Date(e.at_ms).toLocaleString())}${e.ok ? '' : ' · <span class="msg-err">failed</span>'}</div><pre>${h(e.sql)}</pre></div>`).join('')
        + '<div style="padding:10px 8px"><button id="clear-hist">Clear history</button></div>'
      : '<div class="empty">No query history yet</div>';
  } else {
    const shown = S.conns.filter(match);
    if (S.connError) {
      list = `<div class="empty"><div><b>Kura could not read your saved connections</b><span class="sub">${h(S.connError)}</span><span class="sub">The file is in Kura's data folder.</span></div></div>`;
    } else if (!S.conns.length) {
      list = '<div class="empty"><div>No connection, "right click" to create a new connection<span class="sub">or <span class="link" id="b-sample">open the sample database</span></span></div></div>';
    } else if (!shown.length) {
      list = '<div class="empty">No connection matches your search</div>';
    } else {
      const groups = [''].concat(S.groups);
      for (const g of groups) {
        const items = shown.filter((c) => (c.group || '') === g);
        if (g && !items.length && q) continue;
        if (g) list += `<div class="group-h" data-group="${h(g)}">${icon('folderPlus')} ${h(g)}</div>`;
        list += items.map((c) => `
          <div class="conn ${S.selected === c.id ? 'sel' : ''}" data-id="${h(c.id)}">
            <div class="badge ${h(c.driver)}">${h(driverShort(c.driver))}</div>
            <div class="meta">
              <div class="name">${h(c.name)} <span class="tag" style="background:${tagColor(c.tag)}">${h(c.tag || 'local')}</span>${c.connected ? ' <span class="dot" title="Connected"></span>' : ''}</div>
              <div class="sub">${h(driverName(c.driver))} · ${h(connSub(c))}</div>
            </div>
          </div>`).join('');
      }
    }
  }

  $('#root').innerHTML = `
  <div class="welcome">
    <aside class="w-side">
      <div class="w-side-top">
        <div class="seg">
          <button id="v-conn" class="${S.view === 'connections' ? 'on' : ''}" title="Connections">${icon('plug')}</button>
          <button id="v-hist" class="${S.view === 'history' ? 'on' : ''}" title="Query history">${icon('history')}</button>
        </div>
        <span style="flex:1"></span>
        <button class="icon-btn" id="b-theme" title="Theme: ${h(themeName())}" style="background:transparent">${icon('palette')}</button>
      </div>
      <div class="brand">
        <img src="/logo.svg" alt="">
        <h1>${h(S.info.name)}</h1>
        <div class="ver">Version ${h(S.info.version)}</div>
        <div class="tagline">蔵 · your local database storehouse</div>
        <div class="actions"><button id="b-import">Import</button><button id="b-export">Export</button></div>
      </div>
      <div class="w-side-bottom"><button class="pill-btn" id="b-sync">${icon('sync')} Sync database</button></div>
    </aside>
    <main class="w-main">
      <div class="w-top">
        <div class="pill">
          <button id="b-new" title="Add a new connection">${icon('plus')}</button>
          <button id="b-group" title="New group">${icon('folderPlus')}</button>
        </div>
        <label class="search">${icon('search')}<input id="search" placeholder="Search for connection..." value="${h(S.search)}"></label>
      </div>
      <div class="w-list" id="wlist">${list}</div>
    </main>
  </div>
  <input type="file" id="import-file" accept=".json,application/json" class="hidden">`;

  $('#v-conn').onclick = () => { S.view = 'connections'; renderWelcome(); };
  $('#v-hist').onclick = async () => {
    S.view = 'history';
    try {
      S.history = (await api('GET', '/history')).history;
      S.histError = '';
    } catch (e) {
      S.history = [];
      S.histError = e.message;
      toast(e.message, true);
    }
    renderWelcome();
  };
  $('#b-new').onclick = () => connectionDialog(null);
  $('#b-group').onclick = newGroup;
  $('#b-theme').onclick = (e) => themeMenu(e);
  $('#b-sync').onclick = () => syncDialog(S.selected);
  if ($('#b-sample')) $('#b-sample').onclick = async () => {
    try {
      const d = await api('POST', '/demo');
      await loadConnections();
      location.hash = '#/ws/' + d.id;
    } catch (e) { toast(e.message, true); }
  };
  $('#b-export').onclick = exportConnections;
  $('#b-import').onclick = () => $('#import-file').click();
  $('#import-file').onchange = importConnections;
  const search = $('#search');
  search.oninput = () => {
    S.search = search.value;
    const pos = search.selectionStart;
    renderWelcome();
    const s2 = $('#search'); s2.focus(); s2.setSelectionRange(pos, pos);
  };
  const ch = $('#clear-hist');
  if (ch) ch.onclick = async () => { await api('DELETE', '/history'); S.history = []; renderWelcome(); };

  const wl = $('#wlist');
  wl.onclick = (e) => {
    const row = e.target.closest('.conn');
    S.selected = row ? row.dataset.id : null;
    wl.querySelectorAll('.conn').forEach((r) => r.classList.toggle('sel', r.dataset.id === S.selected));
    if (row && matchMedia('(pointer: coarse)').matches) location.hash = '#/ws/' + row.dataset.id;
  };
  wl.ondblclick = (e) => {
    const row = e.target.closest('.conn');
    if (row) location.hash = '#/ws/' + row.dataset.id;
  };
  wl.oncontextmenu = (e) => {
    e.preventDefault();
    const row = e.target.closest('.conn');
    const grp = e.target.closest('.group-h');
    const base = [
      { label: 'New Connection...', run: () => connectionDialog(null) },
      { label: 'New Group...', run: newGroup },
    ];
    if (row) {
      const c = S.conns.find((x) => x.id === row.dataset.id);
      S.selected = c.id;
      wl.querySelectorAll('.conn').forEach((r) => r.classList.toggle('sel', r.dataset.id === S.selected));
      showMenu(e.clientX, e.clientY, [
        { label: 'Connect', run: () => { location.hash = '#/ws/' + c.id; } },
        { label: 'Open in New Window', run: () => openWindow(c.id) },
        { label: 'Sync database...', run: () => syncDialog(c.id) },
        { label: 'Edit...', run: () => connectionDialog(c) },
        { label: 'Duplicate', run: () => duplicateConnection(c) },
        '-',
        ...base,
        '-',
        { label: 'Delete', danger: true, run: () => deleteConnection(c) },
      ]);
    } else if (grp) {
      const g = grp.dataset.group;
      showMenu(e.clientX, e.clientY, [
        { label: 'New Connection in Group...', run: () => connectionDialog({ group: g }) },
        { label: 'Rename Group...', run: () => renameGroup(g) },
        { label: 'Delete Group', danger: true, run: () => deleteGroup(g) },
      ]);
    } else {
      showMenu(e.clientX, e.clientY, base);
    }
  };
}

async function newGroup() {
  const name = prompt('Group name');
  if (!name || !name.trim()) return;
  try { await api('POST', '/groups', { name }); await loadConnections(); renderWelcome(); } catch (e) { toast(e.message, true); }
}
async function renameGroup(g) {
  const to = prompt('Rename group', g);
  if (!to || to === g) return;
  try { await api('POST', '/groups', { name: g, rename_to: to }); await loadConnections(); renderWelcome(); } catch (e) { toast(e.message, true); }
}
async function deleteGroup(g) {
  if (!confirm(`Delete group "${g}"? Its connections stay, outside any group.`)) return;
  try { await api('POST', '/groups', { name: g, delete: true }); await loadConnections(); renderWelcome(); } catch (e) { toast(e.message, true); }
}
async function duplicateConnection(c) {
  const copy = { ...c, id: '', name: c.name + ' copy' };
  try { await api('POST', '/connections', copy); await loadConnections(); renderWelcome(); } catch (e) { toast(e.message, true); }
}
async function deleteConnection(c) {
  if (!confirm(`Delete connection "${c.name}"?`)) return;
  try { await api('DELETE', '/connections/' + encodeURIComponent(c.id)); await loadConnections(); renderWelcome(); } catch (e) { toast(e.message, true); }
}
function exportConnections() {
  const out = S.conns.map(({ connected, id, password, has_password, ...rest }) => rest); // passwords never leave this computer
  const blob = new Blob([JSON.stringify({ kura: 1, groups: S.groups, connections: out }, null, 2)], { type: 'application/json' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = 'kura-connections.json';
  a.click();
  URL.revokeObjectURL(a.href);
  toast(`Exported ${out.length} connection(s), without passwords`);
}
async function importConnections(e) {
  const f = e.target.files[0];
  if (!f) return;
  try {
    const data = JSON.parse(await f.text());
    const list = Array.isArray(data) ? data : data.connections || [];
    for (const g of data.groups || []) await api('POST', '/groups', { name: g });
    for (const c of list) await api('POST', '/connections', { ...c, id: '' });
    await loadConnections();
    renderWelcome();
    toast(`Imported ${list.length} connection(s)`);
  } catch (err) { toast('Import failed: ' + err.message, true); }
}

// ------------------------------------------------------------------ connection dialog
function connectionDialog(existing) {
  const editing = !!(existing && existing.id);
  const c = { name: '', driver: '', host: '127.0.0.1', port: null, user: '', password: '', database: '', file: '', tag: 'local', group: '', ssl: false, safe_mode: 0, ...(existing || {}) };
  if (!c.driver) {
    openModal(`<h2>Choose a database</h2>
      <div class="drivers">${DRIVERS.map((d) => `<div class="drv" data-d="${d.id}"><div class="badge ${d.id}">${d.short}</div>${d.name}</div>`).join('')}</div>
      <div class="modal-foot"><span class="grow">More drivers can come later.</span><button id="m-cancel">Cancel</button></div>`, (m) => {
      m.querySelectorAll('.drv').forEach((el) => { el.onclick = () => { c.driver = el.dataset.d; if (c.driver === 'mysql') c.user = c.user || 'root'; if (c.driver === 'postgres') c.user = c.user || 'postgres'; connectionForm(c, editing); }; });
      $('#m-cancel', m).onclick = closeModal;
    });
  } else {
    connectionForm(c, editing);
  }
}

function connectionForm(c, editing) {
  const isLite = c.driver === 'sqlite';
  const defPort = c.driver === 'mysql' ? 3306 : 5432;
  openModal(`<h2>${h(driverName(c.driver))} connection</h2>
    <div class="form">
      <label>Name</label><input id="f-name" value="${h(c.name)}" placeholder="My database">
      <label>Tag</label><div class="tags">${TAGS.map((t) => `<span class="tag ${c.tag === t.id ? 'on' : ''}" data-t="${t.id}" style="background:${t.color}">${t.id}</span>`).join('')}</div>
      <label>Safe Mode</label><select id="f-safe">${SAFE_LEVELS.map((l, i) => `<option value="${i}" ${(+c.safe_mode || 0) === i ? 'selected' : ''}>${l}</option>`).join('')}</select>
      <label>Group</label><input id="f-group" value="${h(c.group)}" placeholder="None" list="f-groups"><datalist id="f-groups">${S.groups.map((g) => `<option value="${h(g)}">`).join('')}</datalist>
      ${isLite ? `
      <label>File</label><input id="f-file" value="${h(c.file)}" placeholder="/path/to/database.sqlite">` : `
      <label>Host / Port</label><div class="row2"><input id="f-host" style="flex:1" value="${h(c.host)}" placeholder="127.0.0.1"><input id="f-port" style="width:90px" value="${h(c.port ?? '')}" placeholder="${defPort}"></div>
      <label>User</label><input id="f-user" value="${h(c.user)}">
      <label>Password</label><input id="f-pass" type="password" value="" ${c.has_password ? 'placeholder="unchanged (re-enter if host or user changes)"' : ''}>
      <label>Database</label><input id="f-db" value="${h(c.database)}" placeholder="${c.driver === 'postgres' ? 'postgres' : 'optional'}">
      <label>SSL</label><label style="text-align:left;color:var(--text)"><input type="checkbox" id="f-ssl" ${c.ssl ? 'checked' : ''}> Require SSL</label>`}
    </div>
    <div class="modal-foot"><span class="grow" id="f-msg">${isLite ? 'Enter the full path of an existing SQLite file.' : 'Passwords are kept only on this computer.'}</span>
      <button id="f-cancel">Cancel</button><button id="f-test">Test</button><button id="f-save">Save</button><button class="primary" id="f-connect">Connect</button></div>`, (m) => {
    m.querySelectorAll('.tags .tag').forEach((el) => { el.onclick = () => { c.tag = el.dataset.t; m.querySelectorAll('.tags .tag').forEach((x) => x.classList.toggle('on', x === el)); }; });
    const read = () => {
      const v = (id) => { const el = $('#' + id, m); return el ? el.value : undefined; };
      c.name = v('f-name') || '';
      c.group = (v('f-group') || '').trim();
      c.safe_mode = +v('f-safe') || 0;
      if (isLite) c.file = (v('f-file') || '').trim();
      else {
        c.host = v('f-host'); c.user = v('f-user'); c.password = v('f-pass'); c.database = v('f-db');
        const p = parseInt(v('f-port'), 10); c.port = Number.isFinite(p) ? p : null;
        c.ssl = $('#f-ssl', m).checked;
      }
      return c;
    };
    const msg = (t, ok) => { const el = $('#f-msg', m); el.textContent = t; el.className = 'grow ' + (ok === undefined ? '' : ok ? 'msg-ok' : 'msg-err'); };
    const save = async () => {
      read();
      const saved = editing ? await api('PUT', '/connections/' + encodeURIComponent(c.id), c) : await api('POST', '/connections', c);
      c.id = saved.id; editing = true;
      await loadConnections();
      return saved;
    };
    $('#f-cancel', m).onclick = closeModal;
    $('#f-test', m).onclick = async () => {
      msg('Testing…');
      try { const r = await api('POST', '/connections/test', read()); msg(`Connection is OK (${r.ms} ms)`, true); } catch (e) { msg(e.message, false); }
    };
    $('#f-save', m).onclick = async () => {
      try { await save(); closeModal(); if (!S.ws) renderWelcome(); toast('Saved'); } catch (e) { msg(e.message, false); }
    };
    $('#f-connect', m).onclick = async () => {
      try { const s = await save(); closeModal(); location.hash = '#/ws/' + s.id; } catch (e) { msg(e.message, false); }
    };
    (isLite ? $('#f-file', m) : $('#f-name', m)).focus();
  });
}

// ------------------------------------------------------------------ workspace
let queryCount = 0;

async function openWorkspace(id) {
  if (S.ws && S.ws.id === id) { renderWorkspace(); return; }
  $('#root').innerHTML = `<div class="ws"><div class="welcome-pane">Connecting…</div></div>`;
  try {
    const d = await api('POST', '/sessions/' + encodeURIComponent(id));
    S.ws = { id, conn: d.connection, tables: d.tables, tfilter: '', tabs: [], active: -1 };
    renderWorkspace();
  } catch (e) {
    S.ws = null;
    location.hash = '#/';
    toast(e.message, true);
  }
}

const ws = () => S.ws;
const curTab = () => (S.ws && S.ws.tabs[S.ws.active]) || null;

function renderWorkspace() {
  const W = ws();
  const c = W.conn;
  const where = c.driver === 'sqlite' ? (c.file.split(/[\\/]/).pop()) : `${c.host || '127.0.0.1'}${c.database ? ' : ' + c.database : ''}`;
  $('#root').innerHTML = `
  <div class="ws">
    <div class="ws-top">
      <button class="icon-btn burger" id="w-burger" title="Tables" aria-label="Tables">${icon('menu')}</button>
      <span class="tag ws-tag" style="background:${tagColor(c.tag)}">${h(c.tag)}</span>
      <button class="icon-btn" id="w-home" title="Back to connections">${icon('back')}</button>
      <button class="icon-btn" id="w-refresh" title="Reload tables">${icon('refresh')}</button>
      <button class="icon-btn" id="w-sql" title="New SQL query">${icon('sql')}</button>
      <button class="icon-btn" id="w-window" title="Open in a new window">${icon('window')}</button>
      <button id="w-import" title="Import">${icon('upload')} Import</button>
      <button id="w-backup" title="Backup database">${icon('download')} Backup</button>
      <button id="w-sync" title="Sync database">${icon('sync')} Sync</button>
      <div class="status"><div class="status-pill"><span class="tag" style="background:${tagColor(c.tag)}">${h(c.tag)}</span>
        <b>${h(c.name)}</b> <span style="color:var(--muted)">: ${h(driverName(c.driver))} : ${h(where)}</span></div></div>
      <button id="w-safe" class="safe on${+c.safe_mode || 0}" title="Safe Mode">${icon(+c.safe_mode ? 'lock' : 'unlock')} ${h(SAFE_SHORT[+c.safe_mode || 0])}</button>
      <button class="icon-btn" id="w-theme" title="Theme">${icon('palette')}</button>
      <button id="w-close" title="Disconnect" aria-label="Disconnect"><span class="ph-only">${icon('power')}</span><span class="lbl">Disconnect</span></button>
    </div>
    <div class="ws-body">
      <aside class="ws-side">
        <div class="find" style="display:flex;gap:6px"><input id="t-search" placeholder="Search for item..." value="${h(W.tfilter)}"><button class="icon-btn" id="t-new" title="New table">${icon('plus')}</button></div>
        <div class="tlist" id="tlist"></div>
      </aside>
      <section class="ws-main">
        <div class="tabs" id="tabs"></div>
        <div class="pane" id="pane"></div>
      </section>
    </div>
    <div class="ws-back" id="ws-back"></div>
  </div>`;
  const drawer = (open) => $('.ws').classList.toggle('ws-drawer-open', open);
  $('#w-burger').onclick = () => drawer(!$('.ws').classList.contains('ws-drawer-open'));
  $('#ws-back').onclick = () => drawer(false);
  $('#w-home').onclick = () => { location.hash = '#/'; };
  $('#w-refresh').onclick = refreshTables;
  $('#w-sql').onclick = () => newQueryTab();
  $('#w-window').onclick = () => openWindow(W.id);
  $('#w-import').onclick = (e) => { const r = e.currentTarget.getBoundingClientRect(); showMenu(r.left, r.bottom + 4, [
    { label: 'CSV file into a table...', run: () => importCsvDialog() },
    { label: 'Restore from SQL file...', run: () => restoreDialog() },
  ]); e.stopPropagation(); };
  $('#w-backup').onclick = () => backupDialog();
  $('#w-sync').onclick = () => syncDialog(W.id);
  $('#w-safe').onclick = (e) => { const r = e.currentTarget.getBoundingClientRect(); showMenu(r.left - 60, r.bottom + 4, SAFE_LEVELS.map((l, i) => ({ label: ((+W.conn.safe_mode || 0) === i ? '✓ ' : '   ') + l, run: () => setSafeMode(i) }))); e.stopPropagation(); };
  $('#w-theme').onclick = (e) => themeMenu(e);
  $('#w-close').onclick = async () => {
    if (hasPending() && !confirm('Discard all changes?')) return;
    await api('DELETE', '/sessions/' + encodeURIComponent(W.id)).catch(() => {});
    S.ws = null;
    location.hash = '#/';
  };
  const ts = $('#t-search');
  ts.oninput = () => { W.tfilter = ts.value; renderTableList(); };
  $('#t-new').onclick = () => newTableDialog();
  renderTableList();
  renderTabs();
  renderPane();
}

async function refreshTables() {
  try { ws().tables = (await api('GET', `/sessions/${encodeURIComponent(ws().id)}/tables`)).tables; renderTableList(); toast('Reloaded'); } catch (e) { toast(e.message, true); }
}

function renderTableList() {
  const W = ws();
  const q = W.tfilter.trim().toLowerCase();
  const items = W.tables.filter((t) => !q || t.name.toLowerCase().includes(q));
  const tab = curTab();
  const multiSchema = new Set(W.tables.map((t) => t.schema)).size > 1;
  const row = (t, i) => `<div class="titem ${t.kind === 'view' ? 'view' : ''} ${tab && tab.type === 'table' && tab.table === t.name && tab.schema === t.schema ? 'sel' : ''}" data-i="${i}" title="${h((t.schema ? t.schema + '.' : '') + t.name)}">${icon(t.kind === 'view' ? 'view' : 'table')}${multiSchema && t.schema ? `<span style="color:var(--faint)">${h(t.schema)}.</span>` : ''}${h(t.name)}</div>`;
  const tables = items.filter((t) => t.kind !== 'view');
  const views = items.filter((t) => t.kind === 'view');
  const el = $('#tlist');
  el.innerHTML = (tables.length ? '<div class="sec">Tables</div>' + tables.map((t) => row(t, W.tables.indexOf(t))).join('') : '')
    + (views.length ? '<div class="sec">Views</div>' + views.map((t) => row(t, W.tables.indexOf(t))).join('') : '')
    + (!items.length ? '<div class="sec">No tables</div>' : '');
  el.onclick = (e) => {
    const it = e.target.closest('.titem');
    if (it) openTable(W.tables[+it.dataset.i]);
  };
  el.oncontextmenu = (e) => {
    const it = e.target.closest('.titem');
    if (!it) return;
    e.preventDefault();
    const t = W.tables[+it.dataset.i];
    showMenu(e.clientX, e.clientY, [
      { label: 'Open Data', run: () => openTable(t, 'data') },
      { label: 'Open Structure', run: () => openTable(t, 'structure') },
      { label: 'Copy Name', run: () => navigator.clipboard.writeText(t.name) },
      { label: 'New Query: SELECT * …', run: () => newQueryTab(`SELECT * FROM ${qi(t.name)} LIMIT 100;`) },
      '-',
      { label: 'Export as CSV', run: () => exportTable({ table: t.name, schema: t.schema, sort: '', desc: false, filters: [] }, 'csv') },
      { label: 'Import CSV into this table...', run: () => importCsvDialog(t.name) },
      { label: 'Backup this table...', run: () => backupDialog([t.name]) },
      '-',
      { label: 'New Table...', run: () => newTableDialog() },
      ...(t.kind === 'view' ? [] : [
        { label: 'Rename Table...', run: () => renameTable(t) },
        { label: 'Truncate Table...', danger: true, run: () => truncateTable(t) },
      ]),
      { label: t.kind === 'view' ? 'Drop View...' : 'Drop Table...', danger: true, run: () => dropTable(t) },
    ]);
  };
}

function qi(name) { return ws().conn.driver === 'mysql' ? '`' + name.replace(/`/g, '``') + '`' : '"' + name.replace(/"/g, '""') + '"'; }

function renderTabs() {
  const W = ws();
  const el = $('#tabs');
  el.innerHTML = W.tabs.map((t, i) => `<div class="tab ${i === W.active ? 'on' : ''}" data-i="${i}">${icon(t.type === 'query' ? 'sql' : 'table')}<span>${h(t.type === 'query' ? t.title : t.table)}${pendingCount(t) ? ' •' : ''}</span><span class="x" data-x="${i}">×</span></div>`).join('');
  el.onclick = (e) => {
    const x = e.target.closest('[data-x]');
    if (x) { closeTab(+x.dataset.x); return; }
    const t = e.target.closest('.tab');
    if (t) { W.active = +t.dataset.i; renderTabs(); renderPane(); renderTableList(); }
  };
}

function closeTab(i) {
  const W = ws();
  if (pendingCount(W.tabs[i]) && !confirm('Discard all changes?\nTip: you can save changes with ' + (isMac ? 'Command' : 'Ctrl') + ' + S.')) return;
  W.tabs.splice(i, 1);
  if (W.active >= W.tabs.length) W.active = W.tabs.length - 1;
  renderTabs(); renderPane(); renderTableList();
}

function openTable(t, mode = 'data') {
  const W = ws();
  const wsEl = $('.ws'); if (wsEl) wsEl.classList.remove('ws-drawer-open');
  let i = W.tabs.findIndex((x) => x.type === 'table' && x.table === t.name && x.schema === t.schema);
  if (i < 0) {
    W.tabs.push({ type: 'table', table: t.name, schema: t.schema, kind: t.kind, mode, page: 0, sort: '', desc: false, filters: [], showFilter: false, data: null, structure: null, edits: {}, added: [], deleted: new Set(), sel: null });
    i = W.tabs.length - 1;
  } else {
    W.tabs[i].mode = mode;
  }
  W.active = i;
  renderTabs(); renderTableList();
  loadTab(W.tabs[i]);
}

function newQueryTab(sql = '') {
  const W = ws();
  const wsEl = $('.ws'); if (wsEl) wsEl.classList.remove('ws-drawer-open');
  queryCount += 1;
  W.tabs.push({ type: 'query', title: 'SQL Query ' + queryCount, sql, results: null, ractive: 0, error: null, ms: null, running: false });
  W.active = W.tabs.length - 1;
  renderTabs(); renderPane(); renderTableList();
  const ta = $('#sql'); if (ta) ta.focus();
}

async function loadTab(t) {
  const W = ws();
  const base = `/sessions/${encodeURIComponent(W.id)}`;
  const qs = new URLSearchParams({ table: t.table, schema: t.schema || '', page: t.page, sort: t.sort, desc: t.desc, filters: JSON.stringify(t.filters.filter((f) => f.column)) });
  t.loading = true; t.error = null; renderPane();
  try {
    if (t.mode === 'structure') { t.structure = (await api('GET', `${base}/structure?${qs}`)).columns; resetStruct(t); }
    else t.data = await api('GET', `${base}/data?${qs}`);
  } catch (e) { t.error = e.message; }
  t.loading = false;
  if (curTab() === t) renderPane();
}

function dataPending(t) {
  if (!t || t.type !== 'table') return 0;
  return Object.keys(t.edits).length + t.added.length + t.deleted.size;
}
function pendingCount(t) { return dataPending(t) + structPending(t); }
function hasPending() { return ws() && ws().tabs.some((t) => pendingCount(t)); }

function renderPane() {
  const t = curTab();
  const pane = $('#pane');
  if (!t) { pane.innerHTML = `<div class="welcome-pane">${matchMedia('(max-width: 720px)').matches ? `<span class="wp-text">Tap ${icon('menu')} to open a table, or start a ${icon('sql')} SQL query</span>` : `Open a table from the left, or start a ${icon('sql')} SQL query`}</div>`; return; }
  if (t.type === 'query') return renderQueryPane(t, pane);
  renderTablePane(t, pane);
}

// ---------------------------------------------------------------- table pane
const OPS = ['=', '<>', '>', '<', '>=', '<=', 'contains', 'not contains', 'starts with', 'in', 'is null', 'is not null'];

function renderTablePane(t, pane) {
  const cols = t.data ? t.data.columns : (t.structure || []);
  let body;
  if (t.error) body = `<div class="qmsg err">${h(t.error)}</div>`;
  else if (t.mode === 'structure') body = renderStructure(t);
  else if (!t.data) body = `<div class="qmsg">Loading…</div>`;
  else body = renderDataGrid(t);

  const n = t.mode === 'structure' ? structPending(t) : dataPending(t);
  const d = t.data;
  const from = d ? d.page * d.page_size + 1 : 0;
  const to = d ? d.page * d.page_size + d.rows.length : 0;
  const pages = d ? Math.max(1, Math.ceil(d.total / d.page_size)) : 1;
  pane.innerHTML = `
    ${t.showFilter && t.mode === 'data' ? `<div class="filterbar" id="fbar">
      ${t.filters.map((f, i) => `<span data-f="${i}" style="display:inline-flex;gap:4px">
        <select data-k="column"><option value="">Column…</option>${cols.map((c) => `<option ${c.name === f.column ? 'selected' : ''}>${h(c.name)}</option>`).join('')}</select>
        <select data-k="op">${OPS.map((o) => `<option ${o === f.op ? 'selected' : ''}>${o}</option>`).join('')}</select>
        ${f.op.startsWith('is ') ? '' : `<input data-k="value" value="${h(f.value)}" placeholder="${f.op === 'in' ? 'a, b, c' : 'value'}" style="width:150px">`}
        <button data-rm="${i}" title="Remove">−</button></span>`).join('')}
      <button id="f-add">+ Filter</button><button class="primary" id="f-apply">Apply</button><button id="f-clear">Clear</button>
    </div>` : ''}
    <div class="gridwrap" id="gw">${body}</div>
    <div class="bottombar">
      <div class="seg2"><button id="m-data" class="${t.mode === 'data' ? 'on' : ''}">Data</button><button id="m-struct" class="${t.mode === 'structure' ? 'on' : ''}">Structure</button></div>
      ${t.mode === 'data' && t.kind !== 'view' ? `<button id="r-add" title="Add row">+ Row</button><button id="r-del" title="Delete selected row" ${t.sel === null ? 'disabled' : ''}>− Row</button>` : ''}
      ${t.mode === 'data' ? `<button id="r-filter" class="${t.showFilter ? 'on' : ''}">${icon('filter')} Filter${t.filters.some((f) => f.column) ? ' •' : ''}</button>` : ''}
      ${t.mode === 'data' ? '<button id="r-export">Export</button>' : ''}
      ${t.mode === 'structure' && t.kind !== 'view' ? '<button id="s-add">+ Column</button>' : ''}
      <span class="grow"></span>
      ${n ? `<span class="cgroup"><span class="pending">${n} change${n > 1 ? 's' : ''}</span><button id="c-preview">Preview SQL</button><button id="c-discard">Discard</button><button class="primary" id="c-commit">Commit</button></span>` : ''}
      ${t.mode === 'data' && d ? `<button id="p-prev" ${d.page === 0 ? 'disabled' : ''}>‹</button><span>${d.total ? `${from}–${to} of ${d.total}` : '0 rows'}</span><button id="p-next" ${d.page + 1 >= pages ? 'disabled' : ''}>›</button><span style="color:var(--faint)">${d.ms} ms</span>` : ''}
      <button id="r-reload" class="icon-btn" title="Reload">${icon('refresh')}</button>
    </div>`;

  const on = (id, fn) => { const el = $('#' + id, pane); if (el) el.onclick = fn; };
  on('m-data', () => { t.mode = 'data'; if (!t.data) loadTab(t); else renderPane(); });
  on('m-struct', () => { t.mode = 'structure'; if (!t.structure) loadTab(t); else renderPane(); });
  on('r-reload', () => { if (pendingCount(t) && !confirm('Discard all changes?')) return; discard(t, false); loadTab(t); });
  on('p-prev', () => { if (pendingCount(t) && !confirm('Discard all changes?')) return; discard(t, false); t.page -= 1; loadTab(t); });
  on('p-next', () => { if (pendingCount(t) && !confirm('Discard all changes?')) return; discard(t, false); t.page += 1; loadTab(t); });
  on('r-filter', () => { t.showFilter = !t.showFilter; if (t.showFilter && !t.filters.length) t.filters.push({ column: '', op: 'contains', value: '' }); renderPane(); });
  on('r-add', () => { t.added.push({}); renderPane(); renderTabs(); const gw = $('#gw'); gw.scrollTop = gw.scrollHeight; });
  on('r-del', () => deleteSelected(t));
  on('c-discard', () => {
    if (matchMedia('(max-width: 720px)').matches && !confirm('Discard all pending changes?')) return;
    if (t.mode === 'structure') { resetStruct(t); renderPane(); renderTabs(); } else discard(t);
  });
  on('s-add', () => { t.snew.push({ name: '', data_type: defaultType(), nullable: true, default: '' }); renderPane(); renderTabs(); });
  const ex = $('#r-export', pane);
  if (ex) ex.onclick = (e) => exportMenu(e, (fmt) => exportTable(t, fmt));
  on('c-commit', () => (t.mode === 'structure' ? commitStruct(t) : commitTab(t)));
  on('c-preview', () => (t.mode === 'structure' ? commitStruct(t, true) : commitTab(t, true)));
  if (t.mode === 'structure' && t.structure) wireStructure(t);

  const fbar = $('#fbar', pane);
  if (fbar) {
    fbar.oninput = fbar.onchange = (e) => {
      const span = e.target.closest('[data-f]');
      if (!span || !e.target.dataset.k) return;
      const f = t.filters[+span.dataset.f];
      f[e.target.dataset.k] = e.target.value;
      if (e.target.dataset.k === 'op' && e.type === 'change') renderPane();
    };
    fbar.onkeydown = (e) => { if (e.key === 'Enter') { t.page = 0; loadTab(t); } };
    fbar.onclick = (e) => {
      if (e.target.dataset.rm !== undefined) { t.filters.splice(+e.target.dataset.rm, 1); renderPane(); }
    };
    on('f-add', () => { t.filters.push({ column: '', op: 'contains', value: '' }); renderPane(); });
    on('f-apply', () => { t.page = 0; loadTab(t); });
    on('f-clear', () => { t.filters = [{ column: '', op: 'contains', value: '' }]; t.page = 0; loadTab(t); });
  }
  if (t.mode === 'data' && t.data) wireGrid(t);
}

function renderStructure(t) {
  if (!t.structure) return '<div class="qmsg">Loading…</div>';
  if (!t.scols) resetStruct(t);
  const ro = t.kind === 'view';
  const row = (c, key, cls) => {
    const o = c.orig;
    const ed = (f) => o && String(c[f] ?? '') !== String(f === 'default' ? (o.default ?? '') : o[f]) ? 'edited' : '';
    return `<tr data-s="${key}" class="${cls}">
      <td class="rn">${ro ? '' : `<span class="x" data-sdel="${key}" title="${c.drop ? 'Keep column' : 'Drop column'}">${c.drop ? '↺' : '×'}</span>`}</td>
      <td class="${ed('name')}"><input class="cell" data-f="name" value="${h(c.name)}" ${ro ? 'disabled' : ''}></td>
      <td class="${ed('data_type')}"><input class="cell" data-f="data_type" list="types" value="${h(c.data_type)}" ${ro ? 'disabled' : ''}></td>
      <td class="${o && c.nullable !== o.nullable ? 'edited' : ''}"><input type="checkbox" data-f="nullable" ${c.nullable ? 'checked' : ''} ${ro ? 'disabled' : ''}> ${c.nullable ? 'YES' : 'NO'}</td>
      <td class="${ed('default')}"><input class="cell" data-f="default" value="${h(c.default)}" placeholder="NULL" ${ro ? 'disabled' : ''}></td>
      <td>${o && o.primary_key ? 'PRI' : ''}</td></tr>`;
  };
  return `<datalist id="types">${typeList().map((x) => `<option value="${x}">`).join('')}</datalist>
    <table class="grid structure"><thead><tr><th class="rn"></th><th>column_name</th><th>data_type</th><th>is_nullable</th><th>column_default</th><th>primary_key</th></tr></thead><tbody>
    ${t.scols.map((c, i) => row(c, 'c' + i, c.drop ? 'sdrop' : '')).join('')}
    ${t.snew.map((c, i) => row(c, 'n' + i, 'snew')).join('')}
  </tbody></table>`;
}

function cellHtml(v, edited) {
  if (v === null || v === undefined) return `<td class="null ${edited ? 'edited' : ''}">NULL</td>`;
  const s = String(v);
  return `<td class="${edited ? 'edited' : ''}" title="${s.length > 60 ? h(s.slice(0, 1000)) : ''}">${h(s.length > 300 ? s.slice(0, 300) + '…' : s)}</td>`;
}

function renderDataGrid(t) {
  const d = t.data;
  const cols = d.columns;
  const head = `<tr><th class="rn"></th>${cols.map((c) => `<th data-sort="${h(c.name)}">${h(c.name)}${c.primary_key ? '<span class="pk">PK</span>' : ''}<span class="ty">${h(c.data_type)}</span>${t.sort === c.name ? (t.desc ? ' ▼' : ' ▲') : ''}</th>`).join('')}</tr>`;
  const rows = d.rows.map((r, ri) => {
    const ed = t.edits[ri] || {};
    const cls = [t.deleted.has(ri) ? 'deleted' : '', t.sel === 'r' + ri ? 'sel' : ''].join(' ');
    return `<tr data-r="${ri}" class="${cls}"><td class="rn">${d.page * d.page_size + ri + 1}</td>${cols.map((c, ci) => {
      const has = Object.prototype.hasOwnProperty.call(ed, c.name);
      return cellHtml(has ? ed[c.name] : r[ci], has);
    }).join('')}</tr>`;
  }).join('');
  const added = t.added.map((a, ai) => `<tr data-a="${ai}" class="added ${t.sel === 'a' + ai ? 'sel' : ''}"><td class="rn">+</td>${cols.map((c) => Object.prototype.hasOwnProperty.call(a, c.name) ? cellHtml(a[c.name], true) : '<td class="null">DEFAULT</td>').join('')}</tr>`).join('');
  return `<table class="grid"><thead>${head}</thead><tbody>${rows}${added}</tbody></table>${!d.rows.length && !t.added.length ? '<div class="qmsg">No rows</div>' : ''}`;
}

function rowKey(t, ri) {
  const d = t.data;
  const key = {};
  d.columns.forEach((c, ci) => { if (c.primary_key) key[c.name] = d.rows[ri][ci]; });
  return key;
}

function wireGrid(t) {
  const gw = $('#gw');
  const cols = t.data.columns;
  gw.onclick = (e) => {
    const th = e.target.closest('th[data-sort]');
    if (th) {
      if (pendingCount(t) && !confirm('Discard all changes?')) return;
      discard(t, false);
      const c = th.dataset.sort;
      if (t.sort === c) { if (t.desc) { t.sort = ''; t.desc = false; } else t.desc = true; } else { t.sort = c; t.desc = false; }
      t.page = 0; loadTab(t); return;
    }
    const tr = e.target.closest('tr[data-r],tr[data-a]');
    if (tr) { t.sel = tr.dataset.r !== undefined ? 'r' + tr.dataset.r : 'a' + tr.dataset.a; gw.querySelectorAll('tr.sel').forEach((x) => x.classList.remove('sel')); tr.classList.add('sel'); const b = $('#r-del'); if (b) b.disabled = false; }
  };
  gw.ondblclick = (e) => {
    const td = e.target.closest('td');
    const tr = e.target.closest('tr[data-r],tr[data-a]');
    if (!td || !tr || td.classList.contains('rn') || t.kind === 'view') return;
    const ci = td.cellIndex - 1;
    const col = cols[ci];
    let cur;
    if (tr.dataset.a !== undefined) { const a = t.added[+tr.dataset.a]; cur = a[col.name]; }
    else {
      const ri = +tr.dataset.r;
      if (t.deleted.has(ri)) return;
      const ed = t.edits[ri] || {};
      cur = Object.prototype.hasOwnProperty.call(ed, col.name) ? ed[col.name] : t.data.rows[ri][ci];
    }
    td.innerHTML = `<input class="cell" value="${h(cur ?? '')}" placeholder="${cur === null || cur === undefined ? 'NULL' : ''}">`;
    const inp = td.firstElementChild;
    inp.focus(); inp.select();
    let done = false;
    const finish = (save) => {
      if (done) return; done = true;
      if (save) setCell(t, tr, col, inp.value, cur);
      const sl = gw.scrollLeft, st = gw.scrollTop;
      renderPane(); renderTabs();
      const g2 = $('#gw'); if (g2) { g2.scrollLeft = sl; g2.scrollTop = st; }
    };
    inp.onkeydown = (ev) => {
      if (ev.key === 'Enter') { ev.preventDefault(); finish(true); }
      if (ev.key === 'Escape') { ev.preventDefault(); finish(false); }
      ev.stopPropagation();
    };
    inp.onblur = () => finish(true);
  };
  gw.oncontextmenu = (e) => {
    const td = e.target.closest('td');
    const tr = e.target.closest('tr[data-r],tr[data-a]');
    if (!td || !tr) return;
    e.preventDefault();
    const ci = td.cellIndex - 1;
    const col = cols[ci];
    t.sel = tr.dataset.r !== undefined ? 'r' + tr.dataset.r : 'a' + tr.dataset.a;
    const items = [
      { label: 'Copy Cell', run: () => navigator.clipboard.writeText(td.textContent) },
      { label: 'Copy Row as TSV', run: () => navigator.clipboard.writeText([...tr.cells].slice(1).map((c) => c.textContent).join('\t')) },
    ];
    if (t.kind !== 'view' && col) {
      items.push('-',
        { label: 'Set as NULL', run: () => { setCell(t, tr, col, null, undefined); renderPane(); renderTabs(); } },
        { label: 'Set as Empty String', run: () => { setCell(t, tr, col, '', undefined); renderPane(); renderTabs(); } });
      if (tr.dataset.r !== undefined) items.push({ label: 'Duplicate Row', run: () => { const r = t.data.rows[+tr.dataset.r]; const a = {}; cols.forEach((c, i) => { if (!c.primary_key) a[c.name] = r[i]; }); t.added.push(a); renderPane(); renderTabs(); } });
      items.push('-', { label: 'Delete Row', danger: true, run: () => deleteSelected(t) });
    }
    showMenu(e.clientX, e.clientY, items);
  };
}

function setCell(t, tr, col, value, prev) {
  if (tr.dataset.a !== undefined) { t.added[+tr.dataset.a][col.name] = value; return; }
  const ri = +tr.dataset.r;
  const ci = t.data.columns.indexOf(col);
  const orig = t.data.rows[ri][ci];
  if (value === orig || (prev === null && value === '' && orig === null)) {
    if (t.edits[ri]) { delete t.edits[ri][col.name]; if (!Object.keys(t.edits[ri]).length) delete t.edits[ri]; }
    return;
  }
  (t.edits[ri] = t.edits[ri] || {})[col.name] = value;
}

function deleteSelected(t) {
  if (t.sel === null) return;
  const kind = t.sel[0]; const i = +t.sel.slice(1);
  if (kind === 'a') t.added.splice(i, 1);
  else if (t.deleted.has(i)) t.deleted.delete(i); else t.deleted.add(i);
  t.sel = null;
  renderPane(); renderTabs();
}

function discard(t, rerender = true) {
  t.edits = {}; t.added = []; t.deleted = new Set(); t.sel = null;
  if (rerender) { renderPane(); renderTabs(); }
}

async function commitTab(t, preview = false) {
  const changes = [];
  for (const [ri, set] of Object.entries(t.edits)) {
    if (t.deleted.has(+ri)) continue;
    changes.push({ kind: 'update', key: rowKey(t, +ri), set });
  }
  for (const values of t.added) changes.push({ kind: 'insert', values });
  for (const ri of t.deleted) changes.push({ kind: 'delete', key: rowKey(t, ri) });
  try {
    const r = await safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(ws().id)}/commit`, { table: t.table, schema: t.schema || '', changes, preview, confirmed }));
    if (!r) return;
    if (preview) {
      openModal(`<h2>Pending changes</h2><div class="preview-sql">${h(r.sql.join(';\n') + ';')}</div><div class="modal-foot"><span class="grow"></span><button id="pv-close">Close</button><button class="primary" id="pv-commit">Commit</button></div>`, (m) => {
        $('#pv-close', m).onclick = closeModal;
        $('#pv-commit', m).onclick = () => { closeModal(); commitTab(t); };
      });
      return;
    }
    discard(t, false);
    toast(`Committed · ${r.affected} row${r.affected === 1 ? '' : 's'} changed`);
    renderTabs();
    loadTab(t);
  } catch (e) { toast(e.message, true); }
}

// ---------------------------------------------------------------- export
const MYSQL_DDL_NOTE = 'MySQL saves structure changes (CREATE, DROP) at once, so if this fails part-way, tables it created or dropped stay that way. Row changes are rolled back.';
function csvCell(v) {
  if (v === null || v === undefined) return '';
  let s = String(v);
  // A cell a spreadsheet would run as a formula gets a leading quote; plain numbers stay numbers.
  if (/^[=+\-@\t\r]/.test(s) && !/^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/.test(s)) s = "'" + s;
  return /[",\r\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
}
function download(name, text, type) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
function exportRows(name, columns, rows, fmt, truncated, cap) {
  if (fmt === 'json') {
    const objs = rows.map((r) => Object.fromEntries(columns.map((c, i) => [c, r[i]])));
    download(name + '.json', JSON.stringify(objs, null, 2), 'application/json');
  } else {
    const lines = [columns.map(csvCell).join(',')].concat(rows.map((r) => r.map(csvCell).join(',')));
    download(name + '.csv', '\ufeff' + lines.join('\r\n'), 'text/csv');
  }
  toast(`Exported ${rows.length} row${rows.length === 1 ? '' : 's'}${truncated ? ` (first ${(cap || 10000).toLocaleString()})` : ''}`);
}
function exportMenu(e, run) {
  const r = e.target.getBoundingClientRect();
  showMenu(r.left, r.top - 70, [
    { label: 'Export as CSV', run: () => run('csv') },
    { label: 'Export as JSON', run: () => run('json') },
  ]);
  e.stopPropagation();
}
async function exportTable(t, fmt) {
  const qs = new URLSearchParams({ table: t.table, schema: t.schema || '', sort: t.sort, desc: t.desc, filters: JSON.stringify(t.filters.filter((f) => f.column)) });
  try {
    const r = await api('GET', `/sessions/${encodeURIComponent(ws().id)}/export?${qs}`);
    exportRows(t.table, r.columns, r.rows, fmt, r.truncated, r.cap);
  } catch (err) { toast(err.message, true); }
}

// ---------------------------------------------------------------- query pane
function splitStatements(sql) {
  const out = []; let cur = ''; let q = null; let i = 0;
  while (i < sql.length) {
    const ch = sql[i];
    if (q) {
      cur += ch;
      if (ch === q) q = null;
    } else if (ch === "'" || ch === '"' || ch === '`') { q = ch; cur += ch; }
    else if (ch === '-' && sql[i + 1] === '-') { const e = sql.indexOf('\n', i); const end = e < 0 ? sql.length : e; cur += sql.slice(i, end); i = end; continue; }
    else if (ch === ';') { out.push({ text: cur, end: i }); cur = ''; }
    else cur += ch;
    i += 1;
  }
  out.push({ text: cur, end: sql.length });
  return out;
}

function statementAt(sql, pos) {
  let start = 0;
  for (const s of splitStatements(sql)) {
    if (pos <= s.end) { if (s.text.trim()) return s.text; }
    start = s.end + 1;
    if (pos <= s.end) break;
  }
  // Cursor after the last semicolon on an empty statement: run the previous one.
  const all = splitStatements(sql).filter((s) => s.text.trim() && s.end <= pos);
  return all.length ? all[all.length - 1].text : sql.slice(start);
}

function renderQueryPane(t, pane) {
  let res;
  if (t.running) res = '<div class="qmsg">Running…</div>';
  else if (t.error) res = `<div class="qmsg err">${h(t.error)}</div>`;
  else if (!t.results) res = `<div class="qmsg">Run a query with ${isMac ? '⌘' : 'Ctrl'}+Enter (current statement or selection) or ${isMac ? '⌘' : 'Ctrl'}+Shift+Enter (all).</div>`;
  else if (!t.results.length) res = `<div class="qmsg">Done · ${t.ms} ms</div>`;
  else {
    const r = t.results[Math.min(t.ractive, t.results.length - 1)];
    const tabs = t.results.length > 1 ? `<div class="rtabs">${t.results.map((x, i) => `<button data-ri="${i}" class="${i === t.ractive ? 'on' : ''}">Result ${i + 1}</button>`).join('')}</div>` : '';
    const grid = r.columns.length
      ? `<div class="gridwrap"><table class="grid"><thead><tr><th class="rn"></th>${r.columns.map((c) => `<th>${h(c)}</th>`).join('')}</tr></thead><tbody>${r.rows.map((row, i) => `<tr><td class="rn">${i + 1}</td>${row.map((v) => cellHtml(v, false)).join('')}</tr>`).join('')}</tbody></table></div>`
      : `<div class="qmsg">${r.affected} row${r.affected === 1 ? '' : 's'} affected</div>`;
    res = `${tabs}${grid}<div class="bottombar">${r.columns.length ? '<button id="q-export">Export</button>' : ''}<span>${r.columns.length ? `${r.rows.length} row${r.rows.length === 1 ? '' : 's'}${r.truncated ? ' (first 10,000 shown)' : ''}` : ''}</span><span class="grow"></span><span style="color:var(--faint)">${t.ms} ms</span></div>`;
  }
  pane.innerHTML = `
    <div class="editor-wrap">
      <div class="editor-tools"><button class="primary" id="q-run">${icon('play')} Run Current</button><button id="q-all">Run All</button><span class="grow"></span><span>${h(driverName(ws().conn.driver))}</span></div>
      <textarea class="sql" id="sql" spellcheck="false" placeholder="SELECT * FROM ...">${h(t.sql)}</textarea>
    </div>
    <div class="results" id="results">${res}</div>`;
  const ta = $('#sql');
  ta.oninput = () => { t.sql = ta.value; };
  ta.onkeydown = (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); runQuery(t, e.shiftKey); }
    if (e.key === 'Tab') { e.preventDefault(); const s = ta.selectionStart; ta.setRangeText('  ', s, ta.selectionEnd, 'end'); t.sql = ta.value; }
  };
  $('#q-run').onclick = () => runQuery(t, false);
  $('#q-all').onclick = () => runQuery(t, true);
  const qx = $('#q-export', pane);
  if (qx) qx.onclick = (e) => exportMenu(e, (fmt) => { const r = t.results[Math.min(t.ractive, t.results.length - 1)]; exportRows('query-result', r.columns, r.rows, fmt, r.truncated); });
  const rt = $('.rtabs', pane);
  if (rt) rt.onclick = (e) => { if (e.target.dataset.ri !== undefined) { t.ractive = +e.target.dataset.ri; renderPane(); } };
}

async function runQuery(t, all) {
  const ta = $('#sql');
  t.sql = ta.value;
  let sql = t.sql;
  if (!all) {
    const sel = ta.value.slice(ta.selectionStart, ta.selectionEnd);
    sql = sel.trim() ? sel : statementAt(ta.value, ta.selectionStart);
  }
  if (!sql.trim()) return;
  const caret = [ta.selectionStart, ta.selectionEnd];
  t.running = true; t.error = null; renderPane();
  try {
    const r = await safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(ws().id)}/query`, { sql, confirmed }));
    if (!r) { t.running = false; renderPane(); return; }
    t.results = r.results; t.ms = r.ms; t.ractive = 0;
    if (/^\s*(create|drop|alter)\b/im.test(sql)) refreshTables();
  } catch (e) { t.error = e.message; t.results = null; }
  t.running = false;
  if (curTab() === t) { renderPane(); const ta2 = $('#sql'); ta2.focus(); ta2.setSelectionRange(caret[0], caret[1]); }
}

// ------------------------------------------------------------------ shortcuts & routing
document.addEventListener('keydown', (e) => {
  const mod = e.metaKey || e.ctrlKey;
  if (e.key === 'Escape') { hideMenu(); if (!$('#modal').classList.contains('hidden')) closeModal(); }
  if (!S.ws) {
    if (e.key === 'Enter' && S.selected && document.activeElement.tagName !== 'INPUT' && $('#modal').classList.contains('hidden')) location.hash = '#/ws/' + S.selected;
    if (mod && e.key.toLowerCase() === 'n') { e.preventDefault(); connectionDialog(null); }
    return;
  }
  const t = curTab();
  if (mod && e.key.toLowerCase() === 's' && t && pendingCount(t)) { e.preventDefault(); commitTab(t); }
  if (mod && e.key.toLowerCase() === 'e') { e.preventDefault(); newQueryTab(); }
  if ((e.key === 'Delete' || e.key === 'Backspace') && t && t.type === 'table' && t.sel !== null && document.activeElement.tagName !== 'INPUT' && document.activeElement.tagName !== 'TEXTAREA') { e.preventDefault(); deleteSelected(t); }
});
window.addEventListener('beforeunload', (e) => { if (hasPending()) { e.preventDefault(); e.returnValue = ''; } });

async function route() {
  hideMenu();
  const m = location.hash.match(/^#\/ws\/([^/]+)(?:\/t\/([^/]+)(?:\/(structure))?)?$/);
  if (m) {
    await openWorkspace(decodeURIComponent(m[1]));
    if (m[2] && S.ws) {
      const name = decodeURIComponent(m[2]);
      const t = S.ws.tables.find((x) => x.name === name);
      if (t) openTable(t, m[3] || 'data');
    }
    return;
  }
  if (S.ws && hasPending() && !confirm('Discard all changes?')) { location.hash = '#/ws/' + S.ws.id; return; }
  S.ws = null;
  try { await loadConnections(); } catch (e) { toast(e.message, true); }
  renderWelcome();
}
window.addEventListener('hashchange', route);



// ------------------------------------------------------------------ themes
const THEMES = [
  { id: 'frappe', name: 'Catppuccin Frappé', dots: ['#ca9ee6', '#8caaee', '#a6d189'] },
  { id: 'classic', name: 'Classic Dark', dots: ['#f5a524', '#3a3a3a', '#e8e8e8'] },
];
function applyTheme(id) {
  if (!THEMES.some((t) => t.id === id)) id = 'frappe';
  document.documentElement.dataset.theme = id;
  try { localStorage.setItem('kura-theme', id); } catch (_) { /* private mode */ }
}
function themeName() { const id = document.documentElement.dataset.theme; return (THEMES.find((t) => t.id === id) || THEMES[0]).name; }
function themeMenu(e) {
  const r = e.currentTarget.getBoundingClientRect();
  const cur = document.documentElement.dataset.theme;
  showMenu(r.left, r.bottom + 4, THEMES.map((t) => ({ label: (t.id === cur ? '✓ ' : '   ') + t.name, run: () => applyTheme(t.id) })));
  e.stopPropagation();
}

// ------------------------------------------------------------------ windows
function openWindow(id) {
  const w = window.open(`${location.origin}/#/ws/${encodeURIComponent(id)}`, '_blank', 'popup=yes,width=1280,height=820');
  if (!w) toast('The browser blocked the new window. Allow pop-ups for this page.', true);
}

// ------------------------------------------------------------------ safe mode
const SAFE_LEVELS = ['Off', 'Ask before every change', 'Read only'];
const SAFE_SHORT = ['Safe Mode off', 'Ask first', 'Read only'];

async function setSafeMode(level) {
  try {
    const r = await api('POST', `/connections/${encodeURIComponent(ws().id)}/safe-mode`, { level });
    ws().conn.safe_mode = r.safe_mode;
    renderWorkspace();
    toast('Safe Mode: ' + SAFE_LEVELS[r.safe_mode]);
  } catch (e) { toast(e.message, true); }
}

function confirmSql(message, sql) {
  return new Promise((resolve) => {
    openModal(`<h2>${h(message)}</h2><div class="preview-sql">${h((sql || []).join(';\n') + ';')}</div>
      <div class="modal-foot"><span class="grow">Safe Mode is set to ask before changes.</span><button id="cf-no">Cancel</button><button class="primary" id="cf-yes">Run</button></div>`, (m) => {
      $('#cf-no', m).onclick = () => { closeModal(); resolve(false); };
      $('#cf-yes', m).onclick = () => { closeModal(); resolve(true); };
    });
  });
}

/** Run `fn(confirmed)`; when Safe Mode asks, show the SQL and run again once approved. Returns null if cancelled. */
async function safeRun(fn) {
  try { return await fn(false); } catch (e) {
    if (!e.needsConfirm) throw e;
    if (!(await confirmSql(e.message, e.sql))) return null;
    return fn(true);
  }
}

// ------------------------------------------------------------------ structure editing
function typeList() {
  const d = ws() ? ws().conn.driver : 'sqlite';
  if (d === 'postgres') return ['integer', 'bigint', 'serial', 'bigserial', 'smallint', 'numeric(10,2)', 'real', 'double precision', 'boolean', 'text', 'varchar(255)', 'char(1)', 'date', 'timestamp', 'timestamptz', 'time', 'uuid', 'json', 'jsonb', 'bytea'];
  if (d === 'mysql') return ['INT', 'BIGINT', 'TINYINT(1)', 'SMALLINT', 'DECIMAL(10,2)', 'FLOAT', 'DOUBLE', 'VARCHAR(255)', 'CHAR(1)', 'TEXT', 'LONGTEXT', 'DATE', 'DATETIME', 'TIMESTAMP', 'TIME', 'JSON', 'BLOB'];
  return ['INTEGER', 'REAL', 'NUMERIC', 'TEXT', 'BLOB'];
}
function defaultType() { const d = ws().conn.driver; return d === 'postgres' ? 'text' : d === 'mysql' ? 'VARCHAR(255)' : 'TEXT'; }

function resetStruct(t) {
  t.scols = (t.structure || []).map((c) => ({ orig: c, name: c.name, data_type: c.data_type, nullable: c.nullable, default: c.default ?? '', drop: false }));
  t.snew = [];
}
function colChanged(c) {
  const o = c.orig;
  return c.data_type !== o.data_type || c.nullable !== o.nullable || String(c.default) !== String(o.default ?? '');
}
function structPending(t) {
  if (!t || t.type !== 'table' || !t.scols) return 0;
  return t.scols.filter((c) => c.drop || c.name !== c.orig.name || colChanged(c)).length + t.snew.length;
}
function wireStructure(t) {
  const gw = $('#gw');
  const find = (key) => (key[0] === 'c' ? t.scols[+key.slice(1)] : t.snew[+key.slice(1)]);
  gw.onchange = (e) => {
    const tr = e.target.closest('tr[data-s]');
    const f = e.target.dataset.f;
    if (!tr || !f) return;
    const c = find(tr.dataset.s);
    c[f] = e.target.type === 'checkbox' ? e.target.checked : e.target.value;
    renderPane(); renderTabs();
  };
  gw.onclick = (e) => {
    const key = e.target.dataset.sdel;
    if (!key) return;
    if (key[0] === 'n') t.snew.splice(+key.slice(1), 1); else { const c = find(key); c.drop = !c.drop; }
    renderPane(); renderTabs();
  };
}
function structOps(t) {
  const ops = [];
  const col = (c) => ({ name: c.name.trim(), data_type: c.data_type.trim(), nullable: !!c.nullable, default: String(c.default || '').trim() });
  for (const c of t.scols) {
    if (c.drop) continue;
    if (c.name.trim() !== c.orig.name) ops.push({ op: 'rename_column', from: c.orig.name, to: c.name.trim() });
    if (colChanged(c)) ops.push({ op: 'alter_column', name: c.name.trim(), column: col(c) });
  }
  for (const c of t.snew) ops.push({ op: 'add_column', column: col(c) });
  for (const c of t.scols) if (c.drop) ops.push({ op: 'drop_column', name: c.orig.name });
  return ops;
}
async function runDdl(table, schema, ops, preview = false) {
  return safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(ws().id)}/ddl`, { table, schema: schema || '', ops, preview, confirmed }));
}
function showSqlPreview(title, sql, onRun) {
  openModal(`<h2>${h(title)}</h2><div class="preview-sql">${h(sql.join(';\n') + ';')}</div><div class="modal-foot"><span class="grow"></span><button id="pv-close">Close</button>${onRun ? '<button class="primary" id="pv-run">Commit</button>' : ''}</div>`, (m) => {
    $('#pv-close', m).onclick = closeModal;
    if (onRun) $('#pv-run', m).onclick = () => { closeModal(); onRun(); };
  });
}
async function commitStruct(t, preview = false) {
  const ops = structOps(t);
  try {
    const r = await runDdl(t.table, t.schema, ops, preview);
    if (!r) return;
    if (preview) { showSqlPreview('Pending structure changes', r.sql, () => commitStruct(t)); return; }
    if (r.tables) { ws().tables = r.tables; renderTableList(); }
    toast('Structure saved');
    t.data = null; t.edits = {}; t.added = []; t.deleted = new Set();
    loadTab(t);
    renderTabs();
  } catch (e) { toast(e.message, true); }
}
function afterTableChange(r) {
  if (r && r.tables) { ws().tables = r.tables; renderTableList(); }
}
async function renameTable(t) {
  const to = prompt('Rename table', t.name);
  if (!to || to === t.name) return;
  try {
    const r = await runDdl(t.name, t.schema, [{ op: 'rename_table', to }]);
    if (!r) return;
    ws().tabs.forEach((x) => { if (x.type === 'table' && x.table === t.name && x.schema === t.schema) x.table = to; });
    afterTableChange(r); renderTabs(); toast('Renamed');
  } catch (e) { toast(e.message, true); }
}
async function truncateTable(t) {
  if (!confirm(`Delete every row of "${t.name}"? This can't be undone.`)) return;
  try { const r = await runDdl(t.name, t.schema, [{ op: 'truncate_table' }]); if (!r) return; afterTableChange(r); toast('Table emptied'); const tab = ws().tabs.find((x) => x.table === t.name); if (tab) loadTab(tab); } catch (e) { toast(e.message, true); }
}
async function dropTable(t) {
  if (!confirm(`Drop "${t.name}"? The ${t.kind} and its data are deleted. This can't be undone.`)) return;
  try {
    const r = t.kind === 'view'
      ? await safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(ws().id)}/query`, { sql: `DROP VIEW ${qi(t.name)}`, confirmed }))
      : await runDdl(t.name, t.schema, [{ op: 'drop_table' }]);
    if (!r) return;
    const W = ws();
    W.tabs = W.tabs.filter((x) => !(x.type === 'table' && x.table === t.name && x.schema === t.schema));
    W.active = Math.min(W.active, W.tabs.length - 1);
    if (r.tables) afterTableChange(r); else await refreshTables();
    renderTabs(); renderPane(); toast('Dropped');
  } catch (e) { toast(e.message, true); }
}
function newTableDialog() {
  const d = ws().conn.driver;
  const cols = [{ name: 'id', data_type: d === 'postgres' ? 'serial' : d === 'mysql' ? 'INT AUTO_INCREMENT' : 'INTEGER', nullable: false, default: '', primary_key: true },
    { name: 'name', data_type: defaultType(), nullable: true, default: '', primary_key: false }];
  const schema = (ws().tables.find((t) => t.schema) || {}).schema || '';
  const draw = (m) => {
    $('#nt-cols', m).innerHTML = cols.map((c, i) => `<tr data-i="${i}">
      <td><input class="cell" data-f="name" value="${h(c.name)}"></td>
      <td><input class="cell" data-f="data_type" list="types" value="${h(c.data_type)}"></td>
      <td><input type="checkbox" data-f="nullable" ${c.nullable ? 'checked' : ''}></td>
      <td><input class="cell" data-f="default" value="${h(c.default)}" placeholder="NULL"></td>
      <td><input type="checkbox" data-f="primary_key" ${c.primary_key ? 'checked' : ''}></td>
      <td><span class="x" data-rm="${i}">×</span></td></tr>`).join('');
  };
  openModal(`<h2>New table</h2>
    <div class="form"><label>Name</label><input id="nt-name" placeholder="table_name"></div>
    <datalist id="types">${typeList().map((x) => `<option value="${x}">`).join('')}</datalist>
    <div class="gridwrap" style="margin-top:12px;max-height:260px"><table class="grid"><thead><tr><th>column</th><th>type</th><th>null</th><th>default</th><th>PK</th><th></th></tr></thead><tbody id="nt-cols"></tbody></table></div>
    <div class="modal-foot"><button id="nt-add">+ Column</button><span class="grow" id="nt-msg"></span><button id="nt-cancel">Cancel</button><button id="nt-preview">Preview SQL</button><button class="primary" id="nt-create">Create</button></div>`, (m) => {
    draw(m);
    const body = $('#nt-cols', m);
    body.onchange = body.oninput = (e) => { const tr = e.target.closest('tr'); const f = e.target.dataset.f; if (!tr || !f) return; cols[+tr.dataset.i][f] = e.target.type === 'checkbox' ? e.target.checked : e.target.value; };
    body.onclick = (e) => { if (e.target.dataset.rm !== undefined) { cols.splice(+e.target.dataset.rm, 1); draw(m); } };
    $('#nt-add', m).onclick = () => { cols.push({ name: '', data_type: defaultType(), nullable: true, default: '', primary_key: false }); draw(m); };
    $('#nt-cancel', m).onclick = closeModal;
    const go = async (preview) => {
      const name = $('#nt-name', m).value.trim();
      try {
        const r = await runDdl('', schema, [{ op: 'create_table', name, columns: cols }], preview);
        if (!r) return;
        if (preview) { $('#nt-msg', m).innerHTML = `<div class="preview-sql">${h(r.sql.join(';\n') + ';')}</div>`; return; }
        closeModal(); afterTableChange(r); toast('Table created');
        const t = ws().tables.find((x) => x.name === name); if (t) openTable(t, 'structure');
      } catch (e) { $('#nt-msg', m).innerHTML = `<span class="msg-err">${h(e.message)}</span>`; }
    };
    $('#nt-preview', m).onclick = () => go(true);
    $('#nt-create', m).onclick = () => go(false);
    $('#nt-name', m).focus();
  });
}

// ------------------------------------------------------------------ import
function parseCsv(text, delim) {
  if (text.charCodeAt(0) === 0xfeff) text = text.slice(1);
  if (!delim) { const first = text.split('\n')[0]; delim = [',', ';', '\t', '|'].sort((a, b) => first.split(b).length - first.split(a).length)[0]; }
  const rows = []; let row = []; let cell = ''; let q = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (q) {
      if (ch === '"') { if (text[i + 1] === '"') { cell += '"'; i++; } else q = false; } else cell += ch;
    } else if (ch === '"' && cell === '') q = true;
    else if (ch === delim) { row.push(cell); cell = ''; }
    else if (ch === '\n' || ch === '\r') {
      if (ch === '\r' && text[i + 1] === '\n') i++;
      row.push(cell); cell = '';
      if (!(row.length === 1 && row[0] === '')) rows.push(row);
      row = [];
    } else cell += ch;
  }
  if (cell !== '' || row.length) { row.push(cell); rows.push(row); }
  return rows;
}

function importCsvDialog(tableName) {
  const W = ws();
  const tables = W.tables.filter((t) => t.kind !== 'view');
  let parsed = null;
  openModal(`<h2>Import CSV</h2>
    <div class="form">
      <label>File</label><input type="file" id="ic-file" accept=".csv,.tsv,.txt,text/csv">
      <label>Into</label><select id="ic-table"><option value="">New table…</option>${tables.map((t) => `<option ${t.name === tableName ? 'selected' : ''}>${h(t.name)}</option>`).join('')}</select>
      <label>New table</label><input id="ic-new" placeholder="table name">
      <label></label><div><label style="color:var(--text)"><input type="checkbox" id="ic-head" checked> First row is column names</label>
        <label style="color:var(--text);margin-left:12px"><input type="checkbox" id="ic-null" checked> Empty cells as NULL</label></div>
      <div class="full" id="ic-preview"></div>
    </div>
    <div class="modal-foot"><span class="grow" id="ic-msg">${W.conn.driver === 'mysql' ? MYSQL_DDL_NOTE : 'Columns are matched by name; rows go in as one transaction.'}</span><button id="ic-cancel">Cancel</button><button class="primary" id="ic-go">Import</button></div>`, (m) => {
    const sync = () => { const isNew = !$('#ic-table', m).value; $('#ic-new', m).disabled = !isNew; };
    sync();
    $('#ic-table', m).onchange = sync;
    $('#ic-cancel', m).onclick = closeModal;
    const preview = () => {
      if (!parsed) return;
      const head = $('#ic-head', m).checked;
      const cols = head ? parsed[0] : parsed[0].map((_, i) => 'column' + (i + 1));
      const body = (head ? parsed.slice(1) : parsed).slice(0, 5);
      $('#ic-preview', m).innerHTML = `<div class="import-preview"><table class="grid"><thead><tr>${cols.map((c) => `<th>${h(c)}</th>`).join('')}</tr></thead><tbody>${body.map((r) => `<tr>${r.map((v) => `<td>${h(v)}</td>`).join('')}</tr>`).join('')}</tbody></table></div><div style="color:var(--muted);margin-top:4px">${(head ? parsed.length - 1 : parsed.length)} rows</div>`;
    };
    $('#ic-head', m).onchange = preview;
    $('#ic-file', m).onchange = async (e) => {
      const f = e.target.files[0];
      if (!f) return;
      parsed = parseCsv(await f.text(), f.name.endsWith('.tsv') ? '\t' : null);
      if (!$('#ic-new', m).value) $('#ic-new', m).value = f.name.replace(/\.[^.]+$/, '').replace(/[^\w]+/g, '_').toLowerCase();
      preview();
    };
    $('#ic-go', m).onclick = async () => {
      const msg = (t, err) => { const el = $('#ic-msg', m); el.textContent = t; el.className = 'grow ' + (err ? 'msg-err' : ''); };
      if (!parsed || !parsed.length) { msg('Choose a CSV file first', true); return; }
      const head = $('#ic-head', m).checked;
      const emptyNull = $('#ic-null', m).checked;
      let header = head ? parsed[0].map((c) => c.trim()) : null;
      const rows = head ? parsed.slice(1) : parsed;
      const target = $('#ic-table', m).value;
      let columns; let pick;
      if (target) {
        const t = W.tables.find((x) => x.name === target);
        let tcols;
        try { tcols = (await api('GET', `/sessions/${encodeURIComponent(W.id)}/structure?` + new URLSearchParams({ table: t.name, schema: t.schema || '' }))).columns.map((c) => c.name); } catch (e) { msg(e.message, true); return; }
        if (header) {
          pick = []; columns = [];
          header.forEach((hname, i) => { const c = tcols.find((x) => x.toLowerCase() === hname.toLowerCase()); if (c) { columns.push(c); pick.push(i); } });
          if (!columns.length) { msg('No CSV column matches a column of ' + target, true); return; }
        } else { columns = tcols.slice(0, parsed[0].length); pick = columns.map((_, i) => i); }
      } else {
        columns = header || parsed[0].map((_, i) => 'column' + (i + 1));
        pick = columns.map((_, i) => i);
      }
      const data = rows.map((r) => pick.map((i) => { const v = r[i]; return v === undefined || (emptyNull && v === '') ? null : v; }));
      const name = target || $('#ic-new', m).value.trim();
      const tschema = target ? (W.tables.find((x) => x.name === target).schema || '') : ((W.tables.find((x) => x.schema) || {}).schema || '');
      msg('Importing…');
      try {
        const r = await safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(W.id)}/import`, { table: name, schema: tschema, columns, rows: data, create: !target, confirmed }));
        if (!r) return;
        closeModal(); afterTableChange(r);
        toast(`Imported ${r.rows} rows into ${name} (${r.ms} ms)`);
        const tab = W.tabs.find((x) => x.type === 'table' && x.table === name); if (tab) loadTab(tab);
      } catch (e) { msg(e.message, true); }
    };
  });
}

function restoreDialog() {
  const W = ws();
  openModal(`<h2>Restore from SQL file</h2>
    <div class="form"><label>File</label><input type="file" id="rs-file" accept=".sql,.txt"><label>Into</label><div>${h(W.conn.name)}</div></div>
    <div class="modal-foot"><span class="grow" id="rs-msg">${W.conn.driver === 'mysql' ? MYSQL_DDL_NOTE : 'Every statement runs in one transaction: all or nothing.'}</span><button id="rs-cancel">Cancel</button><button class="primary" id="rs-go">Restore</button></div>`, (m) => {
    $('#rs-cancel', m).onclick = closeModal;
    $('#rs-go', m).onclick = async () => {
      const f = $('#rs-file', m).files[0];
      const msg = (t, err) => { const el = $('#rs-msg', m); el.textContent = t; el.className = 'grow ' + (err ? 'msg-err' : ''); };
      if (!f) { msg('Choose a .sql file first', true); return; }
      const sql = await f.text();
      msg('Restoring…');
      try {
        const r = await safeRun((confirmed) => api('POST', `/sessions/${encodeURIComponent(W.id)}/restore`, { sql, confirmed }));
        if (!r) return;
        closeModal(); afterTableChange(r); toast(`Restored · ${r.statements} statements in ${r.ms} ms`);
      } catch (e) { msg(e.message, true); }
    };
  });
}

// ------------------------------------------------------------------ backup & sync
function tableChecks(tables, chosen) {
  return `<div class="check-list" id="tb-list">
    <label><input type="checkbox" id="tb-all" ${!chosen ? 'checked' : ''}> <b>All tables and views</b></label>
    ${tables.map((t) => `<label><input type="checkbox" class="tb" value="${h(t.name)}" ${!chosen || chosen.includes(t.name) ? 'checked' : ''}> ${icon(t.kind === 'view' ? 'view' : 'table')} ${h(t.name)}</label>`).join('')}
  </div>`;
}
function wireChecks(m) {
  const all = $('#tb-all', m);
  all.onchange = () => m.querySelectorAll('.tb').forEach((x) => { x.checked = all.checked; });
  return () => { const boxes = [...m.querySelectorAll('.tb')]; return boxes.every((x) => x.checked) ? [] : boxes.filter((x) => x.checked).map((x) => x.value); };
}

function backupDialog(chosen) {
  const W = ws();
  openModal(`<h2>Backup “${h(W.conn.name)}”</h2>
    ${tableChecks(W.tables, chosen)}
    <div style="display:flex;gap:14px;margin-top:10px">
      <label><input type="checkbox" id="bk-struct" checked> Structure</label>
      <label><input type="checkbox" id="bk-data" checked> Data</label>
      <label><input type="checkbox" id="bk-drop"> Add DROP before CREATE</label>
    </div>
    <div class="modal-foot"><span class="grow" id="bk-msg">Saves a .sql file you can restore into any ${h(driverName(W.conn.driver))} connection.</span><button id="bk-cancel">Cancel</button><button class="primary" id="bk-go">Backup</button></div>`, (m) => {
    const picked = wireChecks(m);
    $('#bk-cancel', m).onclick = closeModal;
    $('#bk-go', m).onclick = async () => {
      const names = picked();
      if (!names.length && ![...m.querySelectorAll('.tb')].some((x) => x.checked)) { $('#bk-msg', m).textContent = 'Choose at least one table'; return; }
      const qs = new URLSearchParams({ tables: names.join(','), structure: $('#bk-struct', m).checked, data: $('#bk-data', m).checked, drop: $('#bk-drop', m).checked });
      $('#bk-msg', m).textContent = 'Backing up…';
      try {
        const res = await fetch(`/api/sessions/${encodeURIComponent(W.id)}/backup?${qs}`);
        if (!res.ok) throw new Error((await res.json()).error || res.statusText);
        const name = (res.headers.get('content-disposition') || '').match(/filename="([^"]+)"/);
        const text = await res.text();
        download(name ? name[1] : 'kura-backup.sql', text, 'application/sql');
        closeModal();
        toast('Backup saved');
      } catch (e) { $('#bk-msg', m).textContent = e.message; $('#bk-msg', m).className = 'grow msg-err'; }
    };
  });
}

function syncNote(targetId) {
  const t = S.conns.find((c) => c.id === targetId);
  return t && t.driver === 'mysql' ? MYSQL_DDL_NOTE : 'Copies the chosen tables into the target in one transaction.';
}

async function syncDialog(sourceId) {
  if (!S.conns.length) await loadConnections().catch(() => {});
  if (S.connError) { toast(S.connError, true); return; }
  if (S.conns.length < 2) { toast('Sync needs two connections: add another one first.', true); return; }
  const opts = (sel) => S.conns.map((c) => `<option value="${h(c.id)}" ${c.id === sel ? 'selected' : ''}>${h(c.name)} · ${h(driverName(c.driver))}</option>`).join('');
  const src = sourceId || S.conns[0].id;
  const dst = (S.conns.find((c) => c.id !== src) || {}).id;
  openModal(`<h2>Sync database</h2>
    <div class="form">
      <label>From</label><select id="sy-src">${opts(src)}</select>
      <label>To</label><select id="sy-dst">${opts(dst)}</select>
      <div class="full" id="sy-tables"><div class="qmsg">Loading tables…</div></div>
      <label></label><div style="display:flex;gap:14px;flex-wrap:wrap">
        <label style="color:var(--text)"><input type="checkbox" id="sy-struct" checked> Structure</label>
        <label style="color:var(--text)"><input type="checkbox" id="sy-data" checked> Data</label>
        <label style="color:var(--text)"><input type="checkbox" id="sy-drop" checked> Replace tables that exist</label></div>
    </div>
    <div class="modal-foot"><span class="grow" id="sy-msg">${syncNote(dst)}</span><button id="sy-cancel">Cancel</button><button id="sy-preview">Preview SQL</button><button class="primary" id="sy-go">Sync</button></div>`, (m) => {
    let picked = () => [];
    const loadTables = async () => {
      const box = $('#sy-tables', m);
      box.innerHTML = '<div class="qmsg">Loading tables…</div>';
      try {
        const d = await api('POST', '/sessions/' + encodeURIComponent($('#sy-src', m).value));
        box.innerHTML = tableChecks(d.tables);
        picked = wireChecks(m);
      } catch (e) { box.innerHTML = `<div class="qmsg err">${h(e.message)}</div>`; }
    };
    loadTables();
    $('#sy-src', m).onchange = loadTables;
    $('#sy-cancel', m).onclick = closeModal;
    const msg = (t, err) => { const el = $('#sy-msg', m); el.textContent = t; el.className = 'grow ' + (err ? 'msg-err' : ''); };
    $('#sy-dst', m).onchange = () => msg(syncNote($('#sy-dst', m).value));
    const body = (preview, confirmed) => ({ source: $('#sy-src', m).value, target: $('#sy-dst', m).value, tables: picked(), structure: $('#sy-struct', m).checked, data: $('#sy-data', m).checked, drop: $('#sy-drop', m).checked, preview, confirmed });
    $('#sy-preview', m).onclick = async () => {
      try { const r = await api('POST', '/sync', body(true, false)); msg(''); $('#sy-msg', m).innerHTML = `<div class="preview-sql">${h(r.sql.slice(0, 60).join(';\n') + ';' + (r.sql.length > 60 ? `\n… ${r.sql.length - 60} more` : ''))}</div>`; } catch (e) { msg(e.message, true); }
    };
    $('#sy-go', m).onclick = async () => {
      msg('Syncing…');
      try {
        const r = await safeRun((confirmed) => api('POST', '/sync', body(false, confirmed)));
        if (!r) { msg('Cancelled'); return; }
        closeModal();
        toast(`Synced ${r.tables} table(s) · ${r.statements} statements · ${r.ms} ms`);
        if (S.ws && S.ws.id === $('#sy-dst', m)?.value) refreshTables();
        else if (S.ws) refreshTables();
      } catch (e) { msg(e.message, true); }
    };
  });
}

(async function boot() {
  await Promise.resolve();
  applyTheme(localStorage.getItem('kura-theme') || 'frappe');
  try { S.info = await api('GET', '/info'); } catch (_) { /* offline */ }
  document.title = S.info.name || 'Kura';
  route();
})();
