'use strict';
(function () {
  // ---------- helpers ----------
  const SVGNS = 'http://www.w3.org/2000/svg';
  const ICONS = {
    folder: 'M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
    file: 'M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9zM14 3v6h6',
    up: 'M15 18l-6-6 6-6',
    chev: 'M9 6l6 6-6 6',
    sun: 'M12 3v2M12 19v2M5 5l1.5 1.5M17.5 17.5L19 19M3 12h2M19 12h2M5 19l1.5-1.5M17.5 6.5L19 5M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z',
    x: 'M6 6l12 12M18 6L6 18',
    search: 'M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM21 21l-5-5',
    changes: 'M6 3v12M6 15a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM18 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM18 9v3a3 3 0 0 1-3 3H9',
    clock: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7v5l3 2',
    link: 'M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1',
    db: 'M4 6c0-1.7 3.6-3 8-3s8 1.3 8 3-3.6 3-8 3-8-1.3-8-3zM4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3'
  };
  function icon(n) {
    const s = document.createElementNS(SVGNS, 'svg');
    s.setAttribute('viewBox', '0 0 24 24'); s.setAttribute('class', 'ic'); s.setAttribute('aria-hidden', 'true');
    const p = document.createElementNS(SVGNS, 'path'); p.setAttribute('d', ICONS[n] || ICONS.file); s.append(p);
    return s;
  }
  function h(tag, props, ...kids) {
    const e = document.createElement(tag);
    if (props) for (const k in props) {
      const v = props[k];
      if (v == null || v === false) continue;
      if (k === 'class') e.className = v;
      else if (k === 'text') e.textContent = v;
      else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
      else if (v === true) e.setAttribute(k, '');
      else e.setAttribute(k, String(v));
    }
    for (const c of kids.flat(Infinity)) { if (c == null || c === false) continue; e.append(c); }
    return e;
  }
  const $ = (s) => document.querySelector(s);
  const enc = (s) => encodeURIComponent(s);
  const encPath = (p) => (p || '').split('/').filter(Boolean).map(enc).join('/');
  function qs(o) {
    const u = new URLSearchParams();
    for (const k in o) { const v = o[k]; if (v !== undefined && v !== null && v !== '' && v !== false) u.set(k, v === true ? '1' : String(v)); }
    const s = u.toString(); return s ? '?' + s : '';
  }
  // ---------- tooltips ----------
  // Every control gets a title: an explicit description (same wording as the desktop tips) when known,
  // else its aria-label, visible text or placeholder (so truncated labels show in full). Never overrides a title set by hand.
  const TIPS = {
    'enable editing': 'Arm write mode: asks for the one-time code shown by the desktop app, then stage, discard, edit and resolve become available',
    'disarm': 'Turn write mode off again; the page becomes read-only',
    'arm': 'Check the arm code and enable write mode',
    'cancel': 'Close this dialog and change nothing',
    'retry': 'Load the page again',
    'changes': 'Changed files in this folder (git status) with their diffs',
    'history': 'Commit history (git log)',
    'search': 'Search text in every file of the open folder',
    'compare files': 'Compare two files side by side',
    'compare branches': 'Compare two branches or commits: what each side changed since they forked',
    'open as page': 'Open this compare on its own page (the link can be shared or bookmarked)',
    'left commit hash': 'Type a commit hash (at least 4 hex characters), then press Enter',
    'right commit hash': 'Type a commit hash (at least 4 hex characters), then press Enter',
    'compare…': 'Compare this file with another file',
    'diff': 'Show the uncommitted changes of this file',
    'edit': 'Edit this file in the browser (needs write mode)',
    'save': 'Save the file to disk',
    'go': 'Jump to the line number typed in the box',
    'preview': 'Show only the rendered preview',
    'source': 'Show only the file text',
    'wrap': 'Wrap long lines instead of scrolling sideways',
    'wrap lines': 'Wrap long lines instead of scrolling sideways',
    'side by side': 'Show old and new text side by side',
    'copy value': 'Copy the value to the clipboard',
    'copy pointer': 'Copy the JSON pointer of this node to the clipboard',
    'copy as json': 'Copy this node as JSON to the clipboard',
    'copy json (loaded part only)': 'Copy the loaded part of this node as JSON to the clipboard',
    'expand all': 'Open every node',
    'collapse all': 'Close every node, keeping only the top level',
    'fit': 'Scale the image to fit the window',
    '100%': 'Show the image at its real pixel size (100%)',
    'show source': 'Show the Mermaid source text',
    'copy source': 'Copy the Mermaid source text to the clipboard',
    'run scripts': 'Allow scripts in this HTML preview to run',
    'simplified view': 'Show a simplified, script-free rendering of this HTML file',
    'previous': 'Show the previous page of rows',
    'next': 'Show the next page of rows',
    'run query': 'Run the query in the box (read-only; Ctrl+Enter)',
    'stage': 'Stage every change in this file (git add)',
    'unstage': 'Unstage every change in this file (git reset)',
    'stage hunk': 'Stage only this hunk (git add)',
    'unstage hunk': 'Move only this hunk back out of the staged changes',
    'discard': 'Discard the changes in this file; asks to confirm, cannot be undone',
    'discard hunk': 'Remove this hunk from the working file; asks to confirm, cannot be undone',
    'commit': 'Commit the staged files with the message above',
    'open file': 'Open this file',
    'show in files': 'Show this file in the file browser',
    'full file': 'Show the whole file with the changes marked',
    'show full diff': 'Show the whole file with the changes marked',
    'ours': 'Resolve this conflict with our side (the current branch)',
    'theirs': 'Resolve this conflict with their side (the incoming branch)',
    'both': 'Keep both sides of this conflict',
    'base': 'Use the common ancestor text for this conflict',
    'all ours': 'Resolve every conflict with our side (the current branch)',
    'all theirs': 'Resolve every conflict with their side (the incoming branch)',
    'next unresolved': 'Scroll to the next conflict that still needs a choice',
    'save & mark resolved': 'Write the result to the file and git add it; every conflict must be resolved first',
    '← previous file': 'Go to the previous changed file',
    'next file →': 'Go to the next changed file',
    'load more': 'Load the next page of commits',
    'regex': 'Use a regular expression',
    'match case': 'Match case',
    'whole word': 'Match whole words only',
    'compare': 'Compare the two files',
    'a−': 'Smaller font', 'a+': 'Larger font', '−': 'Zoom out', '+': 'Zoom in', '↑': 'Previous match', '↓': 'Next match',
    'home': 'Go to the start page', 'folder root': 'Choose which folder root to browse',
    'filter files': 'Type to filter the entries of this folder by name', 'jump to line': 'Type a line number, then press Go',
    'file contents': 'File text', 'commit message': 'Commit message for the staged files',
    'sql query': 'Type a read-only SQL query, e.g. SELECT * FROM table_name LIMIT 100; Ctrl+Enter runs it',
    'include glob': 'Glob patterns, comma-separated, to limit the search: *.rs, src/**',
    'exclude glob': 'Glob patterns, comma-separated, to skip in the search: target/**, *.min.js',
    'search as you type': 'Search as you type (runs 300 ms after the last keystroke). Turn off to search only when you press Enter; the choice is saved in this browser',
    'collapse files': 'Fold every file group of the results',
    'expand files': 'Open every file group of the results',
    'branch': 'Branch whose commits are shown (view only: nothing is checked out)',
    'base branch': 'Left side of the compare: a branch or commit (usually the current branch)',
    'compare branch': 'Right side of the compare: a branch, a commit or the working tree',
    'select for compare': 'Remember this commit, then press Compare on another commit in History',
    'compare with working tree': 'Show what differs between this commit and the files on disk now, including uncommitted changes',
    'clear': 'Forget the remembered commit',
    'search text': 'Text to search for in every file of the open folder. Press Enter to run the search',
    'search keys and values': 'Find nodes whose key or value contains this text', 'expand to level': 'Open the tree down to the chosen depth',
    'filter column': 'Limit the row filter to one column', 'filter loaded rows': 'Show only loaded rows containing this text',
    'jump to file': 'Scroll to the chosen changed file', 'context lines': 'How many unchanged lines to show around each change',
    'back': 'Go up one level', 'close': 'Close this panel', 'sort': 'Click to sort by this column',
  };
  const TIP_PREFIX = [
    ['filter this folder', 'Type to filter the entries of this folder by name'],
    ['load earlier lines', 'Load the lines before the ones shown'],
    ['load more (', 'Load the next lines of this file'],
    ['show in source at line', 'Switch to the source text at the line of the parse error'],
    ['copy link to line', 'Copy a link to this line'],
    ['mark ', 'Mark this file as viewed (this browser session only)'],
    ['expand ', 'Open this node'], ['collapse ', 'Close this node'],
    ['details for ', 'Show the details of this node'],
    ['changes:', 'Changed files in this folder (git status) with their diffs'],
    ['history:', 'Commit history (git log)'],
    ['compare with ', 'List the files that differ between the two sides'],
  ];
  function autoTitle(e) {
    if (e.nodeType !== 1) return;
    const sel = 'button,a,input,select,textarea,summary,label,[role=button]';
    const list = e.matches(sel) ? [e, ...e.querySelectorAll(sel)] : e.querySelectorAll(sel);
    for (const x of list) {
      if (x.title && x.dataset.at !== '1') continue;
      const al = (x.getAttribute('aria-label') || '').trim();
      const tx = /^(INPUT|SELECT|TEXTAREA)$/.test(x.tagName) ? '' : (x.innerText || x.textContent || '').trim().replace(/\s*\n\s*/g, ' · ').replace(/\s+/g, ' ');
      const key = (tx || al || x.getAttribute('placeholder') || '').toLowerCase();
      let t = TIPS[key] || TIPS[al.toLowerCase()];
      if (!t) for (const [p, v] of TIP_PREFIX) if (key.startsWith(p) || al.toLowerCase().startsWith(p)) { t = v; break; }
      if (!t) t = al || tx || x.getAttribute('placeholder') || '';
      if (!t) continue;
      if (x.title !== t) x.title = t;
      x.dataset.at = '1';
    }
  }
  function startTitles() {
    // Only the nodes that were added (or whose aria-label changed) are scanned, so big diffs stay fast.
    let pending = new Set(), q = false;
    const run = () => { q = false; const todo = pending; pending = new Set(); for (const n of todo) if (n.isConnected) autoTitle(n); };
    new MutationObserver(recs => {
      for (const r of recs) { if (r.type === 'attributes') pending.add(r.target); else for (const n of r.addedNodes) if (n.nodeType === 1) pending.add(n); }
      if (!q && pending.size) { q = true; requestAnimationFrame(run); }
    }).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-label'] });
    autoTitle(document.body);
  }
  startTitles();
  const HR = {
    home: () => '#/',
    tree: (r, p, o) => '#/tree/' + r + (p ? '/' + encPath(p) : '') + qs(o || {}),
    // the folder of `p` in Files, with `p` selected and scrolled into view
    reveal: (r, p) => { const i = (p || '').lastIndexOf('/'); return HR.tree(r, i < 0 ? '' : p.slice(0, i), { sel: p.slice(i + 1) }); },
    file: (r, p, o) => '#/file/' + r + '/' + encPath(p) + qs(o || {}),
    diff: (r, p, o) => '#/diff/' + r + '/' + encPath(p) + qs(o || {}),
    conflict: (r, p) => '#/conflict/' + r + '/' + encPath(p),
    changes: (r) => '#/changes/' + r,
    log: (r, p, o) => '#/log/' + r + (p ? '/' + encPath(p) : '') + qs(o || {}),
    compareRef: (r, o) => '#/compare-ref/' + r + qs(o || {}),
    commit: (r, hash) => '#/commit/' + r + '/' + enc(hash),
    search: (r, o) => '#/search/' + r + qs(o || {}),
    compare: (a, b) => '#/compare' + qs({ a: a, b: b }),
    sqlite: (r, p, o) => '#/sqlite/' + r + '/' + encPath(p) + qs(o || {})
  };
  function fmtSize(n) {
    if (typeof n !== 'number') return '';
    if (n < 1024) return n + ' B';
    const u = ['KB', 'MB', 'GB']; let i = -1;
    do { n /= 1024; i++; } while (n >= 1024 && i < 2);
    return n.toFixed(n < 10 ? 1 : 0) + ' ' + u[i];
  }
  function fmtTime(v) {
    if (v == null || v === '') return '';
    let d;
    if (typeof v === 'number') d = new Date(v > 1e12 ? v : v * 1000); else d = new Date(v);
    if (isNaN(d)) return String(v);
    const diff = (Date.now() - d.getTime()) / 1000;
    if (diff >= 0 && diff < 60) return 'just now';
    if (diff >= 0 && diff < 3600) return Math.floor(diff / 60) + ' min ago';
    if (diff >= 0 && diff < 86400) return Math.floor(diff / 3600) + ' h ago';
    return d.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
  }
  async function copyText(t) {
    try { if (navigator.clipboard && window.isSecureContext) { await navigator.clipboard.writeText(t); return true; } } catch (e) { /* fall through */ }
    try {
      const ta = h('textarea', { class: 'offscreen', 'aria-hidden': 'true', readonly: true });
      ta.value = t; document.body.append(ta); ta.select();
      const ok = document.execCommand('copy'); ta.remove(); return ok;
    } catch (e) { return false; }
  }
  async function copyWithFeedback(t, what) {
    if (await copyText(t)) toast((what || 'Text') + ' copied');
    else {
      const ta = h('textarea', { class: 'inp mono', readonly: true, 'aria-label': 'Text to copy' }); ta.value = t;
      openSheet('Copy manually', [h('p', { class: 'note', text: 'Clipboard is not available on this connection. Select and copy:' }), ta]);
      ta.focus(); ta.select();
    }
  }
  let toastTimer = 0;
  function toast(msg) {
    const t = $('#toast'); t.textContent = msg; t.hidden = false;
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.hidden = true; }, 1800);
  }
  let sheetReturn = null;
  function openSheet(title, content) {
    $('#sheet-title').textContent = title;
    const b = $('#sheet-body'); b.replaceChildren(...[].concat(content));
    sheetReturn = document.activeElement; $('#sheet').hidden = false; $('#sheet-close').focus();
  }
  function closeSheet() { $('#sheet').hidden = true; if (sheetReturn && sheetReturn.focus) sheetReturn.focus(); }

  // ---------- state / prefs ----------
  const S = { info: null, root: null, features: {}, diffs: [], recent: [] };
  let ss = {};
  try { ss = JSON.parse(sessionStorage.getItem('nib-s') || '{}') || {}; } catch (e) { ss = {}; }
  function saveSS() { try { sessionStorage.setItem('nib-s', JSON.stringify(ss)); } catch (e) { /* ignore */ } }
  const pref = (k, d) => (ss[k] === undefined ? d : ss[k]);
  function setPref(k, v) { ss[k] = v; saveSS(); }
  function viewedKey(root, kind, path) { return root + '|' + kind + '|' + path; }

  function applyTheme() {
    let t = 'auto'; try { t = localStorage.getItem('nib-theme') || 'auto'; } catch (e) { /* ignore */ }
    if (t === 'auto') document.documentElement.removeAttribute('data-theme'); else document.documentElement.setAttribute('data-theme', t);
    const b = $('#theme'); b.setAttribute('aria-label', 'Colour theme: ' + t + '. Activate to change.'); b.title = 'Theme: ' + t;
    b.replaceChildren(icon('sun'), h('span', { class: 'note', text: t === 'auto' ? 'A' : t === 'dark' ? 'D' : 'L' }));
  }
  function cycleTheme() {
    let t = 'auto'; try { t = localStorage.getItem('nib-theme') || 'auto'; } catch (e) { /* ignore */ }
    const n = t === 'auto' ? 'light' : t === 'light' ? 'dark' : 'auto';
    try { localStorage.setItem('nib-theme', n); } catch (e) { /* ignore */ }
    applyTheme();
  }
  function applyCodePrefs() {
    const c = document.documentElement.classList;
    for (let i = 1; i <= 5; i++) c.remove('fs-' + i);
    c.add('fs-' + pref('fs', 3));
    for (const d of S.diffs) d.render();
    for (const e of document.querySelectorAll('.code')) e.classList.toggle('wrap', !!pref('wrap', false));
  }

  // ---------- api ----------
  async function api(path, params, body, signal) {
    const url = path + (params ? qs(params) : '');
    const init = { credentials: 'same-origin', headers: { Accept: 'application/json' } };
    if (signal) init.signal = signal;
    if (body !== undefined) {
      init.method = 'POST'; init.headers['Content-Type'] = 'application/json'; init.body = JSON.stringify(body);
      const cs = S.info && S.info.edit && S.info.edit.csrf; if (cs) init.headers['X-Nib-CSRF'] = cs;
    }
    let r;
    try { r = await fetch(url, init); } catch (e) { const er = new Error('Network error: server unreachable'); er.status = 0; er.aborted = !!(e && e.name === 'AbortError'); throw er; }
    let data = null;
    try { data = await r.json(); } catch (e) { data = null; }
    if (!r.ok) {
      const er = new Error((data && data.error) || ('HTTP ' + r.status)); er.status = r.status; throw er;
    }
    return data;
  }

  // ---------- edit mode (arm code, except on the owner's own Tailscale devices: codeRequired false) ----------
  const E = { left: 0, timer: null, always: false };
  const edInfo = () => (S.info && S.info.edit) || {};
  const editOn = () => !!edInfo().enabled;
  const armedNow = () => editOn() && (E.always || E.left > 0);
  function applyEdit(ed) {
    if (!S.info) return;
    S.info.edit = ed || { enabled: false };
    E.always = !!(ed && ed.armed && ed.codeRequired === false);
    E.left = ed && ed.armed ? Number(ed.expiresIn) || 0 : 0;
    paintBar();
    if (editOn() && !E.always && !E.timer) E.timer = setInterval(() => { if (E.left > 0) { E.left--; if (E.left === 0) { paintBar(); toast('Editing expired. Read-only again.'); } else paintLeft(); } }, 1000);
  }
  async function refreshEdit() { try { const i = await api('/api/info'); applyEdit(i.edit); } catch (e) { /* keep state */ } }
  const mmss = (s) => Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
  function paintLeft() { const e = $('#editleft'); if (e) e.textContent = mmss(E.left); }
  function paintBar() {
    const bar = $('#editbar'), tag = $('#rotag');
    document.body.classList.toggle('armed', armedNow());
    if (!editOn()) { bar.hidden = true; if (tag) tag.textContent = 'read-only'; return; }
    bar.hidden = false;
    if (tag) tag.textContent = armedNow() ? 'editing' : 'read-only';
    bar.className = 'editbar' + (armedNow() ? ' on' : '');
    if (E.always) { bar.replaceChildren(h('span', { text: 'Editing enabled on this device (your Tailscale device: no code needed; ends after 30 min without a change)' })); return; }
    if (!armedNow()) {
      bar.replaceChildren(h('span', { class: 'note', text: 'Read-only. Editing is available on this server.' }),
        h('button', { class: 'btn sm', type: 'button', onclick: doArm }, 'Enable editing'));
    } else {
      bar.replaceChildren(h('span', { text: 'Editing enabled · expires in ' }), h('strong', { id: 'editleft', text: mmss(E.left) }),
        h('button', { class: 'btn sm', type: 'button', onclick: doDisarm }, 'Disarm'));
    }
  }
  // the arm code lives on the server's console / state folder only; the page just asks for it (no autofill, never stored)
  function askCode() {
    return new Promise((resolve) => {
      const bar = $('#editbar');
      const inp = h('input', { type: 'text', id: 'armcode', class: 'armcode', autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', maxlength: '12', placeholder: 'XXXX-XXXX', 'aria-label': 'Arm code', name: 'nib-arm-' + Math.random().toString(36).slice(2) });
      const go = h('button', { class: 'btn sm', type: 'button', onclick: () => resolve(inp.value) }, 'Arm');
      const no = h('button', { class: 'btn sm', type: 'button', onclick: () => resolve(null) }, 'Cancel');
      inp.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') resolve(inp.value); else if (ev.key === 'Escape') resolve(null); });
      bar.replaceChildren(h('span', { class: 'note', text: 'Arm code (ask your agent or read the console that started the server): ' }), inp, go, no);
      inp.focus();
    });
  }
  async function doArm() {
    if (!window.confirm('Enable editing for this browser session?\n\nThis lets this page change files and git state on the machine running Nib (stage, discard, commit, save). It turns off by itself after 15 minutes without a change, or after 60 minutes at most.')) return;
    const code = await askCode();
    if (!code || !code.trim()) { paintBar(); return; }
    try { applyEdit(await api('/api/arm', null, { code: code.trim() })); toast('Editing enabled'); render(); } catch (e) { paintBar(); toast(e.message); }
  }
  async function doDisarm() { try { applyEdit(await api('/api/disarm', null, {})); } catch (e) { toast(e.message); } render(); }
  // one write call: keeps the countdown in step, shows errors, returns data or null
  async function write(path, body) {
    try { const r = await api(path, null, body); await refreshEdit(); return r; }
    catch (e) { await refreshEdit(); if (e.status === 409) toast('Changed on disk since you looked. Reload and try again.'); else toast(e.message); return null; }
  }
  const wr = (props, ...kids) => h('button', { type: 'button', ...props }, ...kids);
  // a stage / unstage button: runs the write, re-renders on success
  const act = (label, url, body) => wr({ class: 'btn sm', onclick: async () => { if (await write(url, body)) render(); } }, label);
  const confirmTwice = (first, second) => confirm(first) && confirm(second);

  // ---------- routing ----------
  function parseHash() {
    let hs = location.hash.replace(/^#/, '') || '/', q = '';
    const i = hs.indexOf('?');
    if (i >= 0) { q = hs.slice(i + 1); hs = hs.slice(0, i); }
    const seg = hs.split('/').filter(Boolean).map((s) => { try { return decodeURIComponent(s); } catch (e) { return s; } });
    return { name: seg[0] || 'home', root: seg[1] || '', rest: seg.slice(2).join('/'), q: new URLSearchParams(q) };
  }
  const defRoot = () => S.root || (S.info && S.info.roots[0] && S.info.roots[0].id) || 'r0';
  const rootName = (id) => { const r = S.info && S.info.roots.find((x) => x.id === id); return r ? r.name : id; };
  let renderId = 0;
  const VIEWS = { home: vHome, tree: vTree, file: vFile, diff: vDiff, conflict: vConflict, changes: vChanges, log: vLog, commit: vCommit, search: vSearch, compare: vCompare, 'compare-ref': vCompareRef, sqlite: vSqliteRoute };

  async function render() {
    const my = ++renderId;
    const rt = parseHash();
    if (rt.root && /^r\d+$/.test(rt.root)) S.root = rt.root;
    const view = $('#view');
    S.diffs = [];
    $('#sheet').hidden = true;
    if (rt.q.get('split') !== null) { setPref('split', rt.q.get('split') === '1'); }
    view.replaceChildren(h('p', { class: 'muted pad', text: 'Loading…' }));
    let res;
    try {
      if (!S.info) await loadInfo();
      if (my !== renderId) return;
      const fn = VIEWS[rt.name] || vHome;
      res = await fn(rt, () => my === renderId);
    } catch (e) {
      res = { node: errorCard(e), crumbs: [{ label: 'Home', href: HR.home() }] };
    }
    if (my !== renderId || !res) return;
    view.replaceChildren(res.node);
    document.title = (res.title || 'Nib') + ' – Nib';
    setCrumbs(res.crumbs || []);
    setTabs(rt.name);
    applyCodePrefs();
    if (res.after) res.after();
    else if (!rt.q.get('line')) window.scrollTo(0, 0);
  }
  function errorCard(e) {
    const msg = e.status === 401 ? 'Not authorised. Open the full link printed by "nib serve" (it ends with ?t=TOKEN) to sign in.' : e.message;
    return h('div', { class: 'card err', role: 'alert' }, h('strong', { text: e.status === 401 ? 'Access denied' : 'Error' }), h('p', { text: msg }),
      h('button', { class: 'btn', type: 'button', onclick: () => { S.info = null; render(); } }, 'Retry'));
  }
  async function loadInfo() {
    S.info = await api('/api/info');
    S.features = S.info.features || {};
    S.recent = S.info.recent || [];
    applyEdit(S.info.edit);
    if (!S.root && S.info.roots.length) S.root = S.info.roots[0].id;
  }
  function setCrumbs(list) {
    const nav = $('#crumbs'); nav.replaceChildren();
    list.forEach((c, i) => {
      if (i) nav.append(h('span', { class: 'sep', 'aria-hidden': 'true', text: '/' }));
      if (c.href && i < list.length - 1) nav.append(h('a', { href: c.href, text: c.label }));
      else nav.append(h('span', { class: 'cur', 'aria-current': 'page', text: c.label }));
    });
    const back = $('#back');
    if (list.length > 1) {
      const target = list[list.length - 2].href;
      back.hidden = false; back.onclick = () => { location.hash = target; };
    } else back.hidden = true;
  }
  function setTabs(name) {
    const r = defRoot(), f = S.features;
    const map = { home: 'recent', tree: 'files', file: 'files', sqlite: 'files', changes: 'changes', diff: 'changes', log: 'changes', commit: 'changes', compare: 'changes', 'compare-ref': 'changes', search: 'search' };
    const cur = map[name] || 'recent';
    const tabs = [['files', 'Files', HR.tree(r), 'folder'], ['changes', 'Changes', HR.changes(r), 'changes']];
    if (f.search !== false) tabs.push(['search', 'Search', HR.search(r), 'search']);
    tabs.push(['recent', 'Recent', HR.home(), 'clock']);
    $('#tabs').replaceChildren(...tabs.map((t) => h('a', { href: t[2], 'aria-current': t[0] === cur ? 'page' : null }, icon(t[3]), t[1])));
  }
  function rootCrumbs(root, path, kind) {
    const out = [{ label: rootName(root), href: HR.tree(root) }];
    const parts = (path || '').split('/').filter(Boolean);
    let acc = '';
    parts.forEach((p, i) => { acc += (acc ? '/' : '') + p; out.push({ label: p, href: kind === 'file' && i === parts.length - 1 ? null : HR.tree(root, acc) }); });
    return out;
  }
  function rootPicker(cur, mk) {
    const roots = S.info.roots;
    if (roots.length < 2) return null;
    const sel = h('select', { class: 'inp', 'aria-label': 'Folder root' }, roots.map((r) => h('option', { value: r.id, selected: r.id === cur, text: r.name })));
    sel.addEventListener('change', () => { location.hash = mk(sel.value); });
    return sel;
  }
  const featOff = (what) => h('div', { class: 'card' }, 'This feature (' + what + ') is not available on the web view.');

  // ---------- Home ----------
  async function vHome() {
    const roots = S.info.roots, f = S.features;
    const node = h('div', null,
      h('h1', { text: 'Nib web view' }),
      h('p', { class: 'note', text: editOn() ? 'Read-only until you press Enable editing. Terminal is never available here.' : 'Read-only remote review. Editing, terminal and git write operations are turned off on this connection.' }),
      h('h2', null, 'Folders'),
      h('ul', { class: 'list' }, roots.map((r) => h('li', null, h('a', { class: 'row', href: HR.tree(r.id) }, icon('folder'),
        h('span', { class: 't' }, h('span', { class: 'n', text: r.name }), h('span', { class: 'm', text: r.path_display || '' })), icon('chev'))))),
      h('div', { class: 'bar' }, roots.map((r) => h('a', { class: 'btn', href: HR.changes(r.id) }, icon('changes'), 'Changes' + (roots.length > 1 ? ': ' + r.name : ''))),
        roots.map((r) => h('a', { class: 'btn', href: HR.log(r.id) }, icon('clock'), 'History' + (roots.length > 1 ? ': ' + r.name : ''))),
        f.compare !== false ? h('a', { class: 'btn', href: HR.compare('', '') }, 'Compare files') : null),
      h('h2', null, 'Recent', h('span', { class: 'cnt', text: String(S.recent.length) })));
    if (!S.recent.length) node.append(h('p', { class: 'note', text: 'Nothing opened yet. Agents and CLI previews (nib preview) show up here.' }));
    else node.append(h('ul', { class: 'list' }, S.recent.map((x) => {
      const kind = x.kind || 'file';
      const href = kind === 'changes' ? HR.changes(x.root) : kind === 'diff' ? HR.diff(x.root, x.path) : HR.file(x.root, x.path);
      return h('li', null, h('a', { class: 'row', href }, icon(kind === 'file' ? 'file' : 'changes'),
        h('span', { class: 't' }, h('span', { class: 'n', text: x.path || rootName(x.root) }), h('span', { class: 'm', text: kind + (x.at ? ' · ' + fmtTime(x.at) : '') })), icon('chev')));
    })));
    return { node, crumbs: [{ label: 'Home' }], title: 'Home' };
  }

  // ---------- Tree ----------
  const GIT_LABEL = { M: 'modified', A: 'added', D: 'deleted', '?': 'untracked', U: 'conflicted', '!': 'ignored', R: 'renamed' };
  function gitBadge(g) { return g ? h('span', { class: 'gb g' + (g === '?' ? 'Q' : g), title: GIT_LABEL[g] || g, 'aria-label': GIT_LABEL[g] || g, text: g }) : null; }
  async function vTree(rt) {
    const root = rt.root || defRoot(), path = rt.rest, selName = rt.q.get('sel') || '';
    const d = await api('/api/tree', { root, path });
    const entries = d.entries || [];
    const list = h('ul', { class: 'list' });
    const filter = h('input', { class: 'inp', type: 'search', placeholder: 'Filter this folder', 'aria-label': 'Filter files', autocomplete: 'off' });
    const draw = () => {
      const q = filter.value.toLowerCase();
      const rows = entries.filter((e) => !q || e.name.toLowerCase().includes(q)).map((e) => {
        const rel = (path ? path + '/' : '') + e.name;
        const isDir = e.kind === 'dir';
        const href = isDir ? HR.tree(root, rel) : HR.file(root, rel);
        return h('li', { class: selName && e.name === selName ? 'sel' : null }, h('a', { class: 'row', href }, icon(isDir ? 'folder' : 'file'),
          h('span', { class: 't' }, h('span', { class: 'n', text: e.name + (e.link ? '  (link)' : '') }),
            h('span', { class: 'm', text: [isDir ? '' : fmtSize(e.size), fmtTime(e.mtime)].filter(Boolean).join(' · ') })), gitBadge(e.git)));
      });
      list.replaceChildren(...rows);
      if (!rows.length) list.replaceChildren(h('li', { class: 'pad muted', text: entries.length ? 'No matches.' : 'Empty folder.' }));
    };
    filter.addEventListener('input', draw); draw();
    const picker = rootPicker(root, (r) => HR.tree(r));
    const node = h('div', null,
      h('div', { class: 'bar' }, picker, filter,
        h('a', { class: 'btn', href: HR.changes(root) }, icon('changes'), 'Changes'),
        h('a', { class: 'btn', href: HR.log(root, path) }, icon('clock'), 'History'),
        S.features.search !== false ? h('a', { class: 'btn', href: HR.search(root) }, icon('search'), 'Search') : null),
      list, d.truncated ? h('p', { class: 'note', text: 'Listing truncated: too many entries.' }) : null);
    const after = () => { const s = list.querySelector('li.sel'); if (s) { s.scrollIntoView({ block: 'center' }); const a = s.querySelector('a'); if (a) a.focus({ preventScroll: true }); } };
    return { node, crumbs: rootCrumbs(root, path), title: path || rootName(root), after };
  }

  // ---------- File ----------
  // Syntax colours come from the server (crate nib-hl, the same highlighter as the desktop editor): `spans` is a list of
  // [start, end, class] in UTF-16 offsets of `line`; class -> CSS `t-<class>` (colours in app.css match the desktop).
  function paint(line, spans) {
    if (!spans || !spans.length) return [line];
    const out = []; let last = 0;
    for (const [a, b, c] of spans) {
      if (a < last || b <= a || b > line.length) continue;
      if (a > last) out.push(line.slice(last, a));
      out.push(h('span', { class: 't-' + c, text: line.slice(a, b) })); last = b;
    }
    if (last < line.length) out.push(line.slice(last));
    return out;
  }
  function deepLink(root, path, n) { return location.origin + location.pathname + HR.file(root, path, { line: n }); }

  async function vFile(rt, alive) {
    const root = rt.root, path = rt.rest, f = S.features;
    const want = parseInt(rt.q.get('line') || '0', 10) || 0;
    const first = want > 0 ? Math.max(1, want - 100) : 1;
    const d = await api('/api/file', { root, path, from: first, count: 500 });
    const crumbs = rootCrumbs(root, path, 'file');
    const name = d.name || path.split('/').pop();
    const info = [d.kind, d.language, fmtSize(d.size), d.lineCount != null ? d.lineCount + ' lines' : '', d.eol, d.encoding, fmtTime(d.mtime)].filter(Boolean).join(' · ');
    const body = h('div');
    const actions = h('div', { class: 'bar' });
    const node = h('div', null, h('h1', { text: name }), h('p', { class: 'note', text: info }), actions, body);
    const act = (label, href, ic) => h('a', { class: 'btn', href }, ic ? icon(ic) : null, label);
    actions.append(act('Diff', HR.diff(root, path), 'changes'), act('History', HR.log(root, path), 'clock'));
    if (f.compare !== false) actions.append(act('Compare…', HR.compare(root + ':' + path, ''), null));
    let kind = d.kind;
    if (kind === 'sqlite' && f.sqlite === false) kind = 'binary';
    if (kind === 'image' && f.images === false) kind = 'binary';
    if (kind === 'markdown' && f.markdown === false) kind = 'text';
    if (kind === 'html' && f.html === false) kind = 'text';

    if (kind === 'image') {
      actions.append(...imageControls(body, root, path));
    } else if (kind === 'sqlite') {
      body.append(await sqliteUI(root, path, rt.q.get('table'), alive));
    } else if (kind === 'binary' || !d.lines) {
      body.append(h('div', { class: 'card' }, 'Binary file – no preview available (' + fmtSize(d.size) + ').'));
    } else {
      const src = h('div'); const prev = h('div', { class: 'md' });
      const wrapBtn = h('button', { class: 'btn', type: 'button', 'aria-pressed': String(!!pref('wrap', false)), onclick: () => { setPref('wrap', !pref('wrap', false)); wrapBtn.setAttribute('aria-pressed', String(!!pref('wrap', false))); applyCodePrefs(); } }, 'Wrap');
      const jump = h('input', { class: 'inp', type: 'number', min: '1', placeholder: 'Line #', 'aria-label': 'Jump to line', inputmode: 'numeric', size: '6' });
      const go = h('button', { class: 'btn', type: 'button' }, 'Go');
      actions.append(wrapBtn, jump, go);
      if (editOn() && (d.size || 0) <= 1048576) actions.append(editToggle(root, path, body, node));
      const cv = codeView(src, root, path, d, want);
      const doJump = () => { const n = parseInt(jump.value, 10); if (n > 0) cv.goto(n); };
      go.addEventListener('click', doJump); jump.addEventListener('keydown', (e) => { if (e.key === 'Enter') doJump(); });
      const isMmd = kind === 'text' && /\.(mmd|mermaid)$/i.test(path);
      const isPage = kind === 'html' && /\.html?$/i.test(path);
      const isStruct = kind === 'csv' || kind === 'tree';
      if (isStruct) prev.className = 'sp';
      if (kind === 'markdown' || kind === 'html' || isMmd || isStruct) {
        const tabs = h('div', { class: 'bar', role: 'group', 'aria-label': 'View mode' });
        const bP = h('button', { class: 'btn', type: 'button' }, 'Preview'), bS = h('button', { class: 'btn', type: 'button' }, 'Source');
        let loaded = false;
        const show = async (p) => {
          bP.setAttribute('aria-pressed', String(p)); bS.setAttribute('aria-pressed', String(!p));
          src.hidden = p; prev.hidden = !p; wrapBtn.hidden = p; jump.hidden = p; go.hidden = p;
          if (p && !loaded) {
            loaded = true; prev.replaceChildren(h('p', { class: 'muted', text: 'Rendering…' }));
            try {
              const simpleDoc = async () => renderDoc(await api('/api/render', { root, path }));
              if (isStruct) prev.replaceChildren(await structuredView(root, path, d, (line) => { show(false); cv.goto(line); }));
              else if (isPage) prev.replaceChildren(htmlPreview(root, path, simpleDoc));
              else if (isMmd) {
                const full = await api('/api/file', { root, path, from: 1, count: 2000 });
                if (!full.lines || (full.lineCount || 0) > 2000) throw new Error('Diagram file is too large to preview');
                prev.replaceChildren(mermaidBlock(full.lines.join('\n'), name));
              } else prev.replaceChildren(await simpleDoc());
            } catch (e) { loaded = false; prev.replaceChildren(errorCard(e)); }
          }
        };
        bP.addEventListener('click', () => show(true)); bS.addEventListener('click', () => show(false));
        tabs.append(bP, bS); body.append(tabs, prev, src);
        await show(!want);
      } else body.append(src);
    }
    return { node, crumbs, title: name, after: () => cvAfter(node) };
  }
  function cvAfter(node) { const hl = node.querySelector('.cl.hl'); if (hl) hl.scrollIntoView({ block: 'center' }); }

  function editToggle(root, path, body, node) {
    const btn = wr({ class: 'btn wr', onclick: open }, 'Edit');
    let box = null;
    async function open() {
      if (box) return;
      let r; try { r = await api('/api/edit/read', { root, path }); } catch (e) { toast(e.message); await refreshEdit(); return; }
      const ta = h('textarea', { class: 'inp mono editor', spellcheck: 'false', autocapitalize: 'off', 'aria-label': 'File contents' }); ta.value = r.content;
      const dirty = h('span', { class: 'note dirty', text: '' }), msg = h('div', { class: 'note', role: 'alert' });
      const isDirty = () => ta.value !== r.content;
      let raf = 0;
      ta.addEventListener('input', () => { if (raf) return; raf = requestAnimationFrame(() => { raf = 0; dirty.textContent = isDirty() ? '● unsaved changes' : ''; }); });
      const close = () => { box.remove(); box = null; body.hidden = false; };
      const cancel = wr({ class: 'btn', onclick: () => { if (isDirty() && !confirm('Discard your unsaved edits?')) return; close(); } }, 'Cancel');
      const save = wr({ class: 'btn pri', onclick: async () => {
        if (!isDirty()) { close(); return; }
        save.disabled = true; msg.textContent = '';
        try { await api('/api/save', null, { root, path, content: ta.value, expect_hash: r.hash }); await refreshEdit(); toast('Saved'); render(); }
        catch (e) {
          await refreshEdit(); save.disabled = false;
          msg.textContent = e.status === 409 ? 'The file changed on disk since you opened it. Your text is kept here: copy it, Cancel, reload and redo the edit.' : e.message;
        }
      } }, 'Save');
      box = h('div', { class: 'card wr' }, h('div', { class: 'bar' }, save, cancel, dirty, r.eol === 'crlf' ? h('span', { class: 'note', text: 'CRLF kept' }) : null, r.bom ? h('span', { class: 'note', text: 'BOM kept' }) : null), msg, ta);
      body.hidden = true; node.append(box); ta.focus();
    }
    return btn;
  }

  function codeView(host, root, path, d, want) {
    const code = h('div', { class: 'code' + (pref('wrap', false) ? ' wrap' : ''), role: 'region', 'aria-label': 'File contents' });
    const top = h('div', { class: 'more' }), bottom = h('div', { class: 'more' });
    host.append(top, code, bottom);
    let from = d.from || 1, to = from - 1;
    const total = d.lineCount != null ? d.lineCount : Infinity;
    function mkRow(txt, n, sp) {
      const b = h('button', { class: 'ln', type: 'button', 'aria-label': 'Copy link to line ' + n, text: String(n),
        onclick: () => { history.replaceState(null, '', HR.file(root, path, { line: n })); mark(n); copyWithFeedback(deepLink(root, path, n), 'Link'); } });
      return h('div', { class: 'cl', id: 'L' + n }, b, h('span', { class: 'lt' }, paint(txt, sp)));
    }
    function mark(n) { for (const e of code.querySelectorAll('.cl.hl')) e.classList.remove('hl'); const r = code.querySelector('#L' + n); if (r) r.classList.add('hl'); return r; }
    function addLines(lines, start, atTop, hl) {
      const rows = lines.map((t, i) => mkRow(t, start + i, hl && hl[i]));
      if (atTop) code.prepend(...rows); else code.append(...rows);
    }
    function buttons() {
      top.replaceChildren(); bottom.replaceChildren();
      if (from > 1) top.append(h('button', { class: 'btn', type: 'button', onclick: loadBefore }, 'Load earlier lines (1–' + (from - 1) + ')'));
      if (to < total) bottom.append(h('button', { class: 'btn', type: 'button', onclick: loadAfter }, 'Load more (' + (to + 1) + '–' + (isFinite(total) ? total : '…') + ')'));
      else if (d.truncated && to >= total) bottom.append(h('span', { class: 'note', text: 'End of preview (file truncated).' }));
    }
    async function loadAfter() {
      const r = await api('/api/file', { root, path, from: to + 1, count: 500 });
      if (r.lines && r.lines.length) { addLines(r.lines, to + 1, false, r.hl); to += r.lines.length; } else to = total;
      buttons();
    }
    async function loadBefore() {
      const nf = Math.max(1, from - 500);
      const r = await api('/api/file', { root, path, from: nf, count: from - nf });
      if (r.lines) { addLines(r.lines, nf, true, r.hl); from = nf; }
      buttons();
    }
    async function goto(n) {
      if (n > total) n = total;
      if (n < from || n > to) {
        const r = await api('/api/file', { root, path, from: Math.max(1, n - 100), count: 500 });
        code.replaceChildren(); from = r.from || 1; to = from - 1;
        addLines(r.lines || [], from, false, r.hl); to = from + (r.lines || []).length - 1; buttons();
      }
      const row = mark(n); if (row) row.scrollIntoView({ block: 'center' });
      history.replaceState(null, '', HR.file(root, path, { line: n }));
    }
    addLines(d.lines || [], from, false, d.hl); to = from + (d.lines || []).length - 1;
    if (!(d.lines || []).length) code.append(h('div', { class: 'pad muted', text: 'Empty file.' }));
    if (want) mark(want);
    buttons();
    return { goto };
  }

  // ---------- structured previews: CSV/TSV table and JSON/YAML/TOML tree ----------
  const sapi = (root, path, extra) => '/api/structured?root=' + enc(root) + '&path=' + enc(path) + (extra || '');
  async function sfetch(url) {
    let r;
    try { r = await fetch(url, { credentials: 'same-origin', headers: { Accept: 'application/json' } }); } catch (e) { throw new Error('Network error: server unreachable'); }
    let data = null; try { data = await r.json(); } catch (e) { data = null; }
    if (!r.ok) throw new Error((data && data.error) || ('HTTP ' + r.status));
    return data;
  }
  const DELIMS = { ',': 'comma', '\t': 'tab', ';': 'semicolon', '|': 'pipe' };
  function valueSheet(title, value, extra) {
    openSheet(title, [
      ...(extra || []),
      h('pre', { text: value === '' ? '(empty)' : value }),
      h('div', { class: 'bar' }, h('button', { class: 'btn pri', type: 'button', onclick: () => copyWithFeedback(value, 'Value') }, 'Copy value'))
    ]);
  }

  async function csvView(root, path, d) {
    const wrap = h('div', { class: 'sv' });
    let first = await sfetch(sapi(root, path));
    const headers = first.headers && first.headers.length ? first.headers : null;
    const cols = first.cols || 0;
    const names = [];
    for (let i = 0; i < cols; i++) names.push(headers && headers[i] != null && headers[i] !== '' ? headers[i] : 'Col ' + (i + 1));
    const rows = [];
    let wrapCells = !!pref('csvwrap', false);
    const tbody = h('tbody'), thead = h('thead');
    thead.append(h('tr', null, h('th', { class: 'rn', scope: 'col', text: '#' }), names.map((n) => h('th', { scope: 'col', text: n }))));
    const table = h('table', { class: 'grid csv' + (wrapCells ? ' wrapc' : '') }, thead, tbody);
    const box = h('div', { class: 'gridw', role: 'region', 'aria-label': 'Table, scrollable', tabindex: '0' }, table);
    const info = h('span', { class: 'note', 'aria-live': 'polite' });
    const sel = h('select', { class: 'inp', 'aria-label': 'Filter column' }, h('option', { value: '-1', text: 'All columns' }), names.map((n, i) => h('option', { value: String(i), text: n.length > 30 ? n.slice(0, 29) + '…' : n })));
    const q = h('input', { class: 'inp', type: 'search', placeholder: 'Filter rows', 'aria-label': 'Filter loaded rows', size: '14' });
    const wrapBtn = h('button', { class: 'btn', type: 'button', 'aria-pressed': String(wrapCells), onclick: () => { wrapCells = !wrapCells; setPref('csvwrap', wrapCells); wrapBtn.setAttribute('aria-pressed', String(wrapCells)); table.classList.toggle('wrapc', wrapCells); } }, 'Wrap cells');
    const moreBox = h('div', { class: 'more' });
    const tr = [];
    function addRows(list, start) {
      list.forEach((r, k) => {
        const n = start + k;
        const cells = [];
        for (let c = 0; c < cols; c++) {
          const v = r[c] == null ? '' : r[c];
          cells.push(h('td', null, h('button', { type: 'button', class: 'cell', 'aria-label': names[c] + ', row ' + (n + 1) + ': ' + (v.length > 60 ? v.slice(0, 60) + '…' : v),
            onclick: () => valueSheet('Row ' + (n + 1) + ' · ' + names[c], v), text: v })));
        }
        const row = h('tr', null, h('td', { class: 'rn', text: String(n + 1) }), cells);
        tr.push(row); rows.push(r); tbody.append(row);
      });
    }
    function applyFilter() {
      const t = q.value.trim().toLowerCase(), ci = parseInt(sel.value, 10);
      let shown = 0;
      rows.forEach((r, i) => {
        let ok = true;
        if (t) ok = ci >= 0 ? String(r[ci] == null ? '' : r[ci]).toLowerCase().includes(t) : r.some((c) => String(c).toLowerCase().includes(t));
        tr[i].hidden = !ok; if (ok) shown++;
      });
      status(t ? shown + ' of ' + rows.length + ' loaded rows match' : '');
    }
    function status(extra) {
      const total = first.total;
      info.textContent = total + ' row' + (total === 1 ? '' : 's') + ' · ' + cols + ' col' + (cols === 1 ? '' : 's') + ' · delimiter: ' + (DELIMS[first.delim] || JSON.stringify(first.delim)) + (headers ? '' : ' · no header row') + (first.truncated ? ' · truncated' : '') + (extra ? ' · ' + extra : '');
    }
    function buttons() {
      moreBox.replaceChildren();
      if (rows.length < first.total) {
        const b = h('button', { class: 'btn', type: 'button', onclick: async () => {
          b.disabled = true;
          try { const r = await sfetch(sapi(root, path, '&from=' + rows.length)); if (!r.rows.length) first.total = rows.length; else addRows(r.rows, rows.length); }
          catch (e) { toast(e.message); }
          applyFilter(); buttons();
        } }, 'Load more (' + rows.length + ' of ' + first.total + ' rows loaded)');
        moreBox.append(b);
      } else if (first.truncated) moreBox.append(h('span', { class: 'note', text: 'Only the first part of this file is shown (size or row limit).' }));
    }
    q.addEventListener('input', applyFilter); sel.addEventListener('change', applyFilter);
    wrap.append(h('div', { class: 'bar' }, info), h('div', { class: 'bar' }, q, sel, wrapBtn));
    if (!cols) wrap.append(h('div', { class: 'card', text: 'No data rows.' }));
    else wrap.append(box, moreBox);
    addRows(first.rows, 0); status(''); buttons();
    return wrap;
  }

  const TYPE_LABEL = { null: 'null', bool: 'bool', num: 'num', str: 'str', array: 'arr', object: 'obj' };
  const STR_CUT = 160, MAX_LAZY_FETCH = 60;

  async function treeView(root, path, d, toSource) {
    const data = await sfetch(sapi(root, path));
    const wrap = h('div', { class: 'sv' });
    const top = h('div', { class: 'bar' });
    if (data.error) {
      const e = data.error;
      wrap.append(h('div', { class: 'card err', role: 'alert' },
        h('strong', { text: 'Parse error' + (e.line ? ' at line ' + e.line + ', col ' + e.col : '') }),
        h('p', { text: e.msg }),
        e.line ? h('button', { class: 'btn', type: 'button', onclick: () => toSource(e.line) }, 'Show in Source at line ' + e.line) : null,
        h('p', { class: 'note', text: 'Showing what could be read before the error.' })));
    }
    if (data.truncated) wrap.append(h('p', { class: 'note', text: 'Preview truncated: the file or tree exceeds the preview limits.' }));
    const rootNode = data.root;
    const treeBox = h('div', { class: 'tree', role: 'tree', 'aria-label': 'Structure' });
    let loads = 0, hits = [], hitAt = -1;
    const nodes = []; // every rendered-or-known node record
    function rec(n, parent, depth) {
      n.parent = parent; n.depth = depth; n.open = false; n.done = false; nodes.push(n);
      if (n.c) for (const c of n.c) rec(c, n, depth + 1);
      return n;
    }
    function toPlain(n) {
      if (n.t === 'object') { if (n.lazy || !n.c) return n.n ? '…' : {}; const o = {}; for (const c of n.c) o[c.k] = toPlain(c); return o; }
      if (n.t === 'array') { if (n.lazy || !n.c) return n.n ? ['…'] : []; return n.c.map(toPlain); }
      if (n.t === 'null') return null;
      if (n.t === 'bool') return n.v === 'true';
      if (n.t === 'num') { const x = Number(n.v); return isFinite(x) && String(x) === n.v ? x : n.v; }
      return n.v;
    }
    function partial(n) { return !!(n.lazy || (n.n && !n.c) || (n.c && (n.c.length < n.n || n.c.some(partial)))); }
    function label(n) { return n.k == null ? (n.parent ? '' : '(root)') : n.k; }
    function sheetFor(n) {
      const isC = n.t === 'array' || n.t === 'object';
      const ptr = n.p === '' ? '(root)' : n.p;
      const items = [
        h('p', { class: 'note', text: 'Type: ' + n.t + (isC ? ' · ' + n.n + ' item' + (n.n === 1 ? '' : 's') : '') }),
        h('div', { class: 'note', text: 'Path (JSON pointer)' }),
        h('pre', { text: ptr }),
        h('div', { class: 'bar' }, h('button', { class: 'btn', type: 'button', onclick: () => copyWithFeedback(n.p, 'Pointer') }, 'Copy pointer'))
      ];
      if (!isC) {
        items.push(h('div', { class: 'note', text: 'Value' }), h('pre', { text: n.v === '' ? '(empty)' : n.v }),
          h('div', { class: 'bar' }, h('button', { class: 'btn pri', type: 'button', onclick: () => copyWithFeedback(n.v, 'Value') }, 'Copy value')));
      } else {
        const p = partial(n);
        items.push(h('div', { class: 'bar' }, h('button', { class: 'btn pri', type: 'button', onclick: () => copyWithFeedback(JSON.stringify(toPlain(n), null, 2), 'JSON') }, p ? 'Copy JSON (loaded part only)' : 'Copy as JSON')));
      }
      openSheet(label(n) || ('Item ' + (n.p.split('/').pop())), items);
    }
    function valueEl(n) {
      if (n.t === 'array' || n.t === 'object') return h('span', { class: 'tv v-' + n.t, text: n.t === 'array' ? '[' + n.n + ']' : '{' + n.n + '}' });
      const s = n.t === 'str' ? n.v : n.t === 'null' ? 'null' : n.v;
      const el = h('span', { class: 'tv v-' + n.t });
      if (n.t === 'str' && s.length > STR_CUT) {
        const txt = h('span', { text: '"' + s.slice(0, STR_CUT) + '…"' });
        const more = h('span', { class: 'showmore', role: 'button', tabindex: '0', text: ' show more' });
        let full = false;
        const tog = (ev) => { ev.stopPropagation(); ev.preventDefault(); full = !full; txt.textContent = full ? '"' + s + '"' : '"' + s.slice(0, STR_CUT) + '…"'; more.textContent = full ? ' show less' : ' show more'; };
        more.addEventListener('click', tog); more.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') tog(e); });
        el.append(txt, more);
      } else el.textContent = n.t === 'str' ? '"' + s + '"' : s;
      return el;
    }
    function mk(n) {
      const isC = n.t === 'array' || n.t === 'object';
      const expandable = isC && n.n > 0;
      const li = h('div', { class: 'tn', role: 'treeitem', 'aria-expanded': expandable ? 'false' : null });
      const chev = expandable
        ? h('button', { class: 'tchev', type: 'button', 'aria-label': 'Expand ' + (label(n) || 'item'), onclick: () => setOpen(n, !n.open) }, icon('chev'))
        : h('span', { class: 'tchev blank', 'aria-hidden': 'true' });
      const body = h('button', { class: 'tb', type: 'button', onclick: () => sheetFor(n), 'aria-label': 'Details for ' + (label(n) || 'item') },
        h('span', { class: 'tt tt-' + n.t, text: TYPE_LABEL[n.t] }),
        n.k != null || !n.parent ? h('span', { class: 'tk', text: label(n) }) : h('span', { class: 'tk idx', text: n.p.split('/').pop() }),
        valueEl(n));
      const kids = h('div', { class: 'tc', role: 'group', hidden: true });
      const row = h('div', { class: 'tr' }, chev, body);
      li.append(row, kids);
      n.el = li; n.kids = kids; n.chev = chev; n.rowEl = row; n.body = body;
      return li;
    }
    function moreRow(n) {
      const have = n.c ? n.c.length : 0;
      if (!n.c || have >= n.n) return null;
      const b = h('button', { class: 'btn sm tmore', type: 'button', onclick: async () => {
        b.disabled = true;
        try {
          const r = await sfetch(sapi(root, path, '&node=' + enc(n.p) + '&from=' + have));
          if (!r.c.length) n.n = have;
          else for (const c of r.c) { n.c.push(rec(c, n, n.depth + 1)); }
          n.n = Math.max(r.total, n.c.length) > n.c.length ? n.n : n.c.length;
          fill(n);
        } catch (e) { toast(e.message); b.disabled = false; }
      } }, 'Load more (' + have + ' of ' + n.n + ')');
      return b;
    }
    function fill(n) {
      n.kids.replaceChildren();
      for (const c of n.c || []) n.kids.append(c.el || mk(c));
      const m = moreRow(n); if (m) n.kids.append(m);
    }
    async function ensureLoaded(n) {
      if (n.done) return true;
      if (n.lazy || (!n.c && n.n)) {
        if (loads >= MAX_LAZY_FETCH && n.depth > 0 && autoMode) return false;
        loads++;
        n.kids.replaceChildren(h('p', { class: 'note pad', text: 'Loading…' }));
        try {
          const r = await sfetch(sapi(root, path, '&node=' + enc(n.p)));
          n.c = []; for (const c of r.c) n.c.push(rec(c, n, n.depth + 1));
          n.lazy = false; if (typeof r.total === 'number' && r.total < n.n) n.n = r.total;
        } catch (e) { toast(e.message); n.kids.replaceChildren(h('p', { class: 'note pad err', text: e.message })); return false; }
      }
      fill(n); n.done = true; return true;
    }
    let autoMode = false;
    async function setOpen(n, open) {
      if (!n.el || !n.chev) return;
      if (open && !(await ensureLoaded(n))) return;
      n.open = open; n.kids.hidden = !open; n.el.setAttribute('aria-expanded', String(open));
      n.chev.setAttribute('aria-label', (open ? 'Collapse ' : 'Expand ') + (label(n) || 'item'));
    }
    function ensureEl(n) { if (!n.el) mk(n); }
    async function expandTo(level) {
      autoMode = true; loads = 0;
      const walk = async (n) => {
        if (!(n.t === 'array' || n.t === 'object') || !n.n) return;
        if (n.depth < level) { if (!n.open) await setOpen(n, true); if (n.open) for (const c of (n.c || [])) { ensureEl(c); await walk(c); } }
      };
      await walk(rootNode);
      if (loads >= MAX_LAZY_FETCH) toast('Stopped after ' + MAX_LAZY_FETCH + ' lazy loads; expand deeper nodes by hand');
      autoMode = false;
    }
    function collapseAll() {
      for (const n of nodes) if (n.open && n.depth > 0) { n.open = false; n.kids.hidden = true; n.el.setAttribute('aria-expanded', 'false'); n.chev.setAttribute('aria-label', 'Expand ' + (label(n) || 'item')); }
    }
    rec(rootNode, null, 0);
    const rootEl = mk(rootNode);
    treeBox.append(rootEl);

    // controls
    const q = h('input', { class: 'inp', type: 'search', placeholder: 'Search loaded keys & values', 'aria-label': 'Search keys and values', size: '16' });
    const sInfo = h('span', { class: 'note', 'aria-live': 'polite' });
    const prevB = h('button', { class: 'btn sm', type: 'button', 'aria-label': 'Previous match', hidden: true, onclick: () => step(-1) }, '↑');
    const nextB = h('button', { class: 'btn sm', type: 'button', 'aria-label': 'Next match', hidden: true, onclick: () => step(1) }, '↓');
    function clearHits() { for (const n of hits) if (n.rowEl) n.rowEl.classList.remove('hit-n', 'cur'); hits = []; hitAt = -1; }
    async function step(dir) {
      if (!hits.length) return;
      hitAt = (hitAt + dir + hits.length) % hits.length;
      const n = hits[hitAt];
      for (const x of hits) x.rowEl.classList.remove('cur');
      n.rowEl.classList.add('cur'); n.rowEl.scrollIntoView({ block: 'center' });
      sInfo.textContent = (hitAt + 1) + ' of ' + hits.length;
    }
    async function runSearch() {
      clearHits();
      const t = q.value.trim().toLowerCase();
      prevB.hidden = nextB.hidden = !t;
      if (!t) { sInfo.textContent = ''; return; }
      const found = nodes.filter((n) => ((n.k != null && String(n.k).toLowerCase().includes(t)) || (!(n.t === 'array' || n.t === 'object') && String(n.v).toLowerCase().includes(t))));
      const capped = found.slice(0, 300);
      for (const n of capped) {
        let a = n.parent; const chain = [];
        while (a) { chain.unshift(a); a = a.parent; }
        for (const a2 of chain) { if (!a2.open) { ensureEl(a2); await setOpen(a2, true); } }
        if (!n.el) continue;
        n.rowEl.classList.add('hit-n'); hits.push(n);
      }
      sInfo.textContent = found.length ? found.length + ' match' + (found.length === 1 ? '' : 'es') + (found.length > capped.length ? ' (first 300 shown)' : '') + ' in loaded nodes' : 'No matches in loaded nodes';
      if (hits.length) step(1);
    }
    let st = 0; q.addEventListener('input', () => { clearTimeout(st); st = setTimeout(runSearch, 250); });
    q.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); if (hits.length) step(1); else runSearch(); } });
    const lvl = h('select', { class: 'inp', 'aria-label': 'Expand to level' }, h('option', { value: '', text: 'Expand to level…' }), [1, 2, 3, 4, 5, 6].map((i) => h('option', { value: String(i), text: 'Level ' + i })));
    lvl.addEventListener('change', async () => { const v = parseInt(lvl.value, 10); lvl.value = ''; if (v) { collapseAll(); await expandTo(v); } });
    top.append(
      h('button', { class: 'btn', type: 'button', onclick: () => expandTo(Infinity) }, 'Expand all'),
      h('button', { class: 'btn', type: 'button', onclick: collapseAll }, 'Collapse all'), lvl);
    wrap.append(top, h('div', { class: 'bar' }, q, prevB, nextB, sInfo), treeBox);
    rootNode.depth = 0;
    expandTo(nodes.length <= 300 ? 2 : 1);
    return wrap;
  }

  function structuredView(root, path, d, toSource) {
    return d.kind === 'csv' ? csvView(root, path, d) : treeView(root, path, d, toSource);
  }

  function imageControls(body, root, path) {
    const box = h('div', { class: 'imgbox fit' });
    const img = h('img', { src: '/raw' + qs({ root, path }), alt: path.split('/').pop() });
    const dim = h('span', { class: 'note', 'aria-live': 'polite' });
    let scale = 0; // 0 = fit
    const apply = () => {
      if (!img.naturalWidth) return;
      box.classList.toggle('fit', scale === 0);
      if (scale) img.setAttribute('width', String(Math.round(img.naturalWidth * scale))); else img.removeAttribute('width');
      dim.textContent = img.naturalWidth + ' × ' + img.naturalHeight + ' px · ' + (scale ? Math.round(scale * 100) + '%' : 'fit');
    };
    img.addEventListener('load', apply);
    img.addEventListener('error', () => { dim.textContent = 'Image could not be loaded.'; });
    const step = (f) => () => { scale = Math.min(8, Math.max(0.1, (scale || Math.min(1, box.clientWidth / (img.naturalWidth || 1))) * f)); apply(); };
    box.append(img); body.append(h('div', { class: 'bar' }, dim), box);
    return [
      h('button', { class: 'btn', type: 'button', 'aria-label': 'Zoom out', onclick: step(0.8) }, '−'),
      h('button', { class: 'btn', type: 'button', onclick: () => { scale = 0; apply(); } }, 'Fit'),
      h('button', { class: 'btn', type: 'button', onclick: () => { scale = 1; apply(); } }, '100%'),
      h('button', { class: 'btn', type: 'button', 'aria-label': 'Zoom in', onclick: step(1.25) }, '+')
    ];
  }

  // ---------- Markdown / HTML doc ----------
  function variant(n) {
    if (typeof n === 'string') return [n.toLowerCase(), {}];
    if (!n || typeof n !== 'object') return ['', {}];
    if (Array.isArray(n)) return ['', n];
    const t = n.type || n.t || n.kind;
    if (typeof t === 'string') return [t.toLowerCase(), n];
    const ks = Object.keys(n);
    if (ks.length === 1) return [ks[0].toLowerCase(), n[ks[0]]];
    return ['', n];
  }
  const kidsOf = (b) => (Array.isArray(b) ? b : (b && (b.children || b.inlines || b.content || b.blocks)) || []);
  function inlines(list, parent) {
    for (const n of (list || [])) {
      if (typeof n === 'string' && n.toLowerCase() !== 'break') { parent.append(n); continue; }
      const [k, b] = variant(n);
      if (k === 'text') parent.append(typeof b === 'string' ? b : (b.text || b.value || ''));
      else if (k === 'break') parent.append(h('br'));
      else if (k === 'code') parent.append(h('code', { text: typeof b === 'string' ? b : (b.text || '') }));
      else if (k === 'emph' || k === 'em') parent.append(inlines(kidsOf(b), h('em')));
      else if (k === 'strong') parent.append(inlines(kidsOf(b), h('strong')));
      else if (k === 'strike') parent.append(inlines(kidsOf(b), h('del')));
      else if (k === 'link') {
        const href = b.href || '', kids = kidsOf(b);
        if (/^https?:\/\//i.test(href)) parent.append(inlines(kids, h('a', { href, rel: 'noopener noreferrer', target: '_blank' })));
        else parent.append(inlines(kids, h('span')));
      } else if (k === 'image') parent.append(imgNode(b));
    }
    return parent;
  }
  function imgNode(b) {
    if (typeof b.src === 'string' && b.src.startsWith('/raw?')) return h('img', { src: b.src, alt: b.alt || '', loading: 'lazy' });
    const label = 'Image' + (b.alt ? ': ' + b.alt : '') + (b.remote ? ' (remote, not loaded)' : '');
    if (b.remote && /^https?:\/\//i.test(b.remote)) return h('a', { class: 'ph-img', href: b.remote, rel: 'noopener noreferrer', target: '_blank' }, label + ' – open');
    return h('span', { class: 'ph-img', text: label });
  }
  function blocks(list, parent) {
    for (const n of (list || [])) {
      const [k, b] = variant(n);
      if (k === 'heading') { const l = Math.min(6, Math.max(1, b.level || 1)); parent.append(inlines(b.inlines || b.children, h('h' + l))); }
      else if (k === 'para' || k === 'paragraph') parent.append(inlines(b.inlines || b.children, h('p')));
      else if (k === 'code') parent.append(String(b.lang || '').trim().split(/\s+/)[0].toLowerCase() === 'mermaid' ? mermaidBlock(b.text || '') : h('pre', null, h('code', { text: b.text || '' })));
      else if (k === 'quote') parent.append(blocks(Array.isArray(b) ? b : (b.blocks || b.children), h('blockquote')));
      else if (k === 'list') {
        const ol = b.ordered; const l = h(ol ? 'ol' : 'ul'); if (ol && b.start > 1) l.setAttribute('start', String(b.start));
        for (const it of (b.items || [])) {
          const li = h('li'); if (it.checked !== null && it.checked !== undefined) li.append(h('input', { type: 'checkbox', disabled: true, checked: it.checked ? true : null, 'aria-label': it.checked ? 'done' : 'not done' }), ' ');
          blocks(it.blocks, li); l.append(li);
        }
        parent.append(l);
      } else if (k === 'table') {
        const t = h('table'); const al = b.align || [];
        const cell = (tag, c, i) => { const e = inlines(c, h(tag)); const a = String(al[i] || '').toLowerCase(); if (a === 'center' || a === 'right') e.setAttribute('align', a); return e; };
        t.append(h('thead', null, h('tr', null, (b.head || []).map((c, i) => cell('th', c, i)))));
        t.append(h('tbody', null, (b.rows || []).map((r) => h('tr', null, r.map((c, i) => cell('td', c, i))))));
        parent.append(t);
      } else if (k === 'rule') parent.append(h('hr'));
      else if (k === 'image') parent.append(h('p', null, imgNode(b)));
    }
    return parent;
  }
  function renderDoc(d) {
    const root = h('div');
    if (d.title) root.append(h('p', { class: 'note', text: 'Title: ' + d.title }));
    blocks(d.blocks, root);
    if (d.truncated) root.append(h('p', { class: 'note', text: 'Preview truncated (document too large).' }));
    return root;
  }


  // ---------- sandboxed frames (mermaid diagrams, HTML preview) ----------
  // The frames run in iframes with an opaque origin (no same-origin grant, so no cookie): the server authorises
  // them through short-lived capability URLs minted by /api/frame-cap.
  function curTheme() {
    let t = 'auto'; try { t = localStorage.getItem('nib-theme') || 'auto'; } catch (e) { /* ignore */ }
    if (t === 'auto') return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'default';
    return t === 'dark' ? 'dark' : 'default';
  }
  const mmWait = new Map(); let mmSeq = 0, mmCap = null;
  window.addEventListener('message', (ev) => {
    const d = ev.data;
    if (!d || typeof d !== 'object' || typeof d.id !== 'number' || typeof d.ok !== 'boolean') return;
    const w = mmWait.get(d.id);
    if (!w || ev.source !== w.win()) return; // only the iframe we created, only for an id we are waiting on
    mmWait.delete(d.id); clearTimeout(w.timer);
    w.done(d.ok, Math.max(0, Math.min(20000, Number(d.height) || 0)), typeof d.error === 'string' ? d.error.slice(0, 2000) : '');
  });
  async function mermaidFrameUrl() {
    // one capability serves every diagram on the page (cached as a promise, renewed after 8 of its 10 minutes)
    if (!mmCap || Date.now() - mmCap.at > 8 * 60 * 1000) {
      const p = api('/api/frame-cap', null, { kind: 'mermaid' }).then((r) => r.url);
      mmCap = { p, at: Date.now() };
      p.catch(() => { if (mmCap && mmCap.p === p) mmCap = null; });
    }
    return mmCap.p;
  }
  function mermaidBlock(text, label) {
    const view = h('div', { class: 'mmd-view' });
    const status = h('p', { class: 'note muted', text: 'Rendering diagram…' });
    const src = h('pre', { class: 'mmd-src', hidden: true }, h('code', { text }));
    const err = h('p', { class: 'note mmd-err', role: 'alert', hidden: true });
    const bSrc = h('button', { class: 'btn', type: 'button', 'aria-pressed': 'false' }, 'Show source');
    const bCopy = h('button', { class: 'btn', type: 'button' }, 'Copy source');
    bSrc.addEventListener('click', () => { src.hidden = !src.hidden; bSrc.setAttribute('aria-pressed', String(!src.hidden)); bSrc.textContent = src.hidden ? 'Show source' : 'Hide source'; });
    bCopy.addEventListener('click', () => copyWithFeedback(text, 'Diagram source'));
    const node = h('div', { class: 'mmd', role: 'group', 'aria-label': label || 'Mermaid diagram' }, h('div', { class: 'bar' }, bSrc, bCopy), status, err, view, src);
    const fail = (m) => { status.hidden = true; view.replaceChildren(); err.textContent = 'Diagram error: ' + m; err.hidden = false; src.hidden = false; bSrc.setAttribute('aria-pressed', 'true'); bSrc.textContent = 'Hide source'; };
    let started = false;
    const start = async () => {
      if (started) return; started = true;
      if (text.length > 100 * 1024) { fail('source is larger than 100 KB'); return; }
      let url;
      try { url = await mermaidFrameUrl(); } catch (e) { fail(e.message); return; }
      const id = ++mmSeq;
      const fr = h('iframe', { class: 'mmd-frame', sandbox: 'allow-scripts', referrerpolicy: 'no-referrer', loading: 'lazy', title: label || 'Mermaid diagram', src: url });
      const timer = setTimeout(() => { if (mmWait.delete(id)) { fr.remove(); fail('the renderer did not answer in time'); } }, 15000);
      mmWait.set(id, { win: () => fr.contentWindow, timer, done: (ok, ht, em) => {
        if (!ok) { fr.remove(); fail(em || 'render failed'); return; }
        status.hidden = true; fr.style.height = Math.max(40, ht) + 'px'; fr.classList.remove('pending');
      } });
      const theme = curTheme(); fr.style.colorScheme = theme === 'dark' ? 'dark' : 'light'; // same scheme as the frame => transparent canvas
      fr.classList.add('pending'); // not display:none (a hidden lazy iframe never loads)
      fr.addEventListener('load', () => { try { fr.contentWindow.postMessage({ id, src: text, theme }, '*'); } catch (e) { /* ignore */ } }, { once: true });
      view.append(fr);
    };
    if ('IntersectionObserver' in window) {
      const io = new IntersectionObserver((es) => { if (es.some((e) => e.isIntersecting)) { io.disconnect(); start(); } }, { rootMargin: '300px' });
      io.observe(node);
    } else start();
    return node;
  }
  function htmlPreview(root, path, simplified) {
    let js = false, simple = false;
    const stage = h('div', { class: 'hp-stage' });
    const bJs = h('button', { class: 'btn', type: 'button', 'aria-pressed': 'false' }, 'Run scripts');
    const bSimple = h('button', { class: 'btn', type: 'button', 'aria-pressed': 'false' }, 'Simplified view');
    const note = h('p', { class: 'note', text: 'Shown in an isolated sandbox with no access to your files or session. Scripts are off.' });
    const node = h('div', { class: 'hp' }, h('div', { class: 'bar' }, bJs, bSimple), note, stage);
    let gen = 0;
    async function draw() {
      const my = ++gen;
      bJs.setAttribute('aria-pressed', String(js)); bSimple.setAttribute('aria-pressed', String(simple));
      bJs.hidden = simple; note.hidden = simple;
      note.textContent = js ? 'Scripts run in an isolated sandbox with no access to your files or session. Outbound traffic (navigation, WebRTC, DNS prefetch) cannot be ruled out.' : 'Shown in an isolated sandbox with no access to your files or session. Scripts are off.';
      if (simple) { stage.replaceChildren(h('p', { class: 'muted', text: 'Rendering…' })); try { const n = await simplified(); if (my === gen) stage.replaceChildren(n); } catch (e) { if (my === gen) stage.replaceChildren(errorCard(e)); } return; }
      stage.replaceChildren(h('p', { class: 'muted', text: 'Loading preview…' }));
      let r;
      try { r = await api('/api/frame-cap', { kind: 'html', root, path, js: js ? 1 : 0 }); } catch (e) { if (my === gen) stage.replaceChildren(errorCard(e)); return; }
      if (my !== gen) return;
      const fr = h('iframe', { class: 'hframe', sandbox: js ? 'allow-scripts' : '', referrerpolicy: 'no-referrer', title: 'HTML preview', src: r.url });
      let loads = 0;
      // a second load = the page navigated away: tear the frame down
      fr.addEventListener('load', () => { if (++loads > 1) { fr.remove(); stage.replaceChildren(h('p', { class: 'muted', text: 'The page tried to navigate away; the preview was closed.' })); } });
      stage.replaceChildren(fr);
    }
    bJs.addEventListener('click', () => {
      if (js) { js = false; draw(); return; }
      const ok = h('button', { class: 'btn', type: 'button' }, 'Run scripts'), no = h('button', { class: 'btn', type: 'button' }, 'Cancel');
      ok.addEventListener('click', () => { closeSheet(); js = true; draw(); });
      no.addEventListener('click', closeSheet);
      openSheet('Run scripts?', [h('p', { text: 'This runs the page’s JavaScript inside an isolated sandbox with no access to your files or session. It cannot be guaranteed to be free of outbound traffic (navigation, WebRTC, DNS prefetch), and the page can display anything it likes. Only continue for files you trust.' }), h('div', { class: 'bar' }, ok, no)]);
    });
    bSimple.addEventListener('click', () => { simple = !simple; draw(); });
    draw();
    return node;
  }

  // ---------- SQLite ----------
  async function vSqliteRoute(rt, alive) {
    const body = h('div');
    const name = rt.rest.split('/').pop();
    body.append(h('h1', { text: name }), await sqliteUI(rt.root, rt.rest, rt.q.get('table'), alive));
    return { node: body, crumbs: rootCrumbs(rt.root, rt.rest, 'file'), title: name };
  }
  const cellText = (v) => (v === null || v === undefined ? null : (typeof v === 'object' && v && 'blob' in v) ? '‹blob ' + v.blob + ' B›' : String(v));
  function gridView(cols, rows, onSort, sortCol, asc) {
    const t = h('table', { class: 'grid' });
    t.append(h('thead', null, h('tr', null, cols.map((c) => h('th', { scope: 'col', 'aria-sort': sortCol === c ? (asc ? 'ascending' : 'descending') : null },
      onSort ? h('button', { type: 'button', onclick: () => onSort(c), title: 'Sort by ' + c }, c + (sortCol === c ? (asc ? ' ▲' : ' ▼') : '')) : h('button', { type: 'button', text: c }))))));
    t.append(h('tbody', null, rows.map((r) => h('tr', null, r.map((v, i) => {
      const s = cellText(v);
      return h('td', null, h('button', { type: 'button', onclick: () => cellSheet(cols[i], s) }, s === null ? h('span', { class: 'nul', text: 'NULL' }) : s));
    })))));
    return h('div', { class: 'gridw', role: 'region', 'aria-label': 'Result grid', tabindex: '0' }, t);
  }
  function cellSheet(col, s) {
    const txt = s === null ? 'NULL' : s;
    openSheet('Cell: ' + col, [h('pre', { text: txt }), h('button', { class: 'btn pri', type: 'button', onclick: () => copyWithFeedback(txt, 'Value') }, icon('link'), 'Copy value')]);
  }
  const colNames = (c) => (c || []).map((x) => (typeof x === 'string' ? x : (x && x.name) || ''));
  async function sqliteUI(root, path, wantTable, alive) {
    const wrap = h('div');
    const td = await api('/api/sqlite/tables', { root, path });
    const tables = (Array.isArray(td) ? td : (td.tables || [])).map((t) => (typeof t === 'string' ? { name: t } : t));
    const chips = h('div', { class: 'chips', role: 'group', 'aria-label': 'Tables' });
    const grid = h('div'), pager = h('div', { class: 'bar' });
    const LIM = 100; let cur = null, offset = 0, order = '', asc = true;
    async function load() {
      grid.replaceChildren(h('p', { class: 'muted', text: 'Loading…' }));
      try {
        const d = await api('/api/sqlite/page', { root, path, table: cur, offset, limit: LIM, order, asc: asc ? 1 : 0 });
        const cols = colNames(d.cols || d.columns), rows = d.rows || [];
        grid.replaceChildren(gridView(cols, rows, (c) => { if (order === c) asc = !asc; else { order = c; asc = true; } offset = 0; load(); }, order, asc));
        const total = d.total != null ? d.total : (d.total_rows != null ? d.total_rows : null);
        const info = h('span', { class: 'note', text: 'Rows ' + (rows.length ? offset + 1 : 0) + '–' + (offset + rows.length) + (total != null ? ' of ' + total : '') });
        pager.replaceChildren(
          h('button', { class: 'btn', type: 'button', disabled: offset === 0 ? true : null, onclick: () => { offset = Math.max(0, offset - LIM); load(); } }, 'Previous'), info,
          h('button', { class: 'btn', type: 'button', disabled: rows.length < LIM || (total != null && offset + rows.length >= total) ? true : null, onclick: () => { offset += LIM; load(); } }, 'Next'));
      } catch (e) { grid.replaceChildren(errorCard(e)); }
    }
    function pick(name) {
      cur = name; offset = 0; order = ''; asc = true;
      for (const c of chips.children) c.setAttribute('aria-pressed', String(c.dataset.n === name));
      load();
    }
    if (!tables.length) wrap.append(h('p', { class: 'note', text: 'No tables.' }));
    for (const t of tables) chips.append(h('button', { class: 'chip', type: 'button', 'data-n': t.name, 'aria-pressed': 'false', onclick: () => pick(t.name) },
      t.name + (t.rows != null ? ' (' + t.rows + ')' : t.row_count != null ? ' (' + t.row_count + ')' : '')));
    const sql = h('textarea', { class: 'inp mono', placeholder: 'SELECT * FROM table LIMIT 50', 'aria-label': 'SQL query', spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off' });
    const res = h('div'); const run = h('button', { class: 'btn pri', type: 'button' }, 'Run query');
    const exec = async () => {
      if (!sql.value.trim()) return;
      res.replaceChildren(h('p', { class: 'muted', text: 'Running…' }));
      try {
        const d = await api('/api/sqlite/query', null, { root, path, sql: sql.value });
        res.replaceChildren(h('p', { class: 'note', text: (d.rows || []).length + ' row(s)' + (d.truncated ? ' (truncated)' : '') + (d.ms != null ? ' · ' + d.ms + ' ms' : '') }), gridView(colNames(d.cols), d.rows || []));
      } catch (e) { res.replaceChildren(h('div', { class: 'card err', role: 'alert', text: e.message })); }
    };
    run.addEventListener('click', exec);
    sql.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); exec(); } });
    wrap.append(chips, pager, grid, h('h2', null, icon('db'), 'SQL'), h('p', { class: 'note', text: 'Read-only: statements that write are rejected. Ctrl/Cmd+Enter runs.' }), sql, h('div', { class: 'bar' }, run), res);
    if (tables.length) pick(wantTable && tables.some((t) => t.name === wantTable) ? wantTable : tables[0].name);
    return wrap;
  }

  // ---------- Diff rendering ----------
  function parseDiff(u, hl) {
    const files = []; let f = null, hk = null, o = 0, n = 0; let li = -1;
    for (const raw of String(u || '').split('\n')) {
      li++; const s = hl ? hl[li] : null;
      if (raw.startsWith('diff --git ') || raw.startsWith('diff --cc ')) {
        const m = /^diff --git a\/(.*) b\/(.*)$/.exec(raw);
        f = { name: m ? m[2] : raw, oldName: m ? m[1] : '', meta: [], hunks: [], add: 0, del: 0 }; files.push(f); hk = null; continue;
      }
      if (!f) {
        if (raw.startsWith('@@') || raw.startsWith('--- ') || raw.startsWith('Binary files')) { f = { name: '', meta: [], hunks: [], add: 0, del: 0 }; files.push(f); } else continue;
      }
      if (raw.startsWith('@@')) {
        const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@ ?(.*)/.exec(raw);
        hk = { head: raw, ctx: m ? m[3] : '', lines: [] }; o = m ? +m[1] : 0; n = m ? +m[2] : 0; f.hunks.push(hk); continue;
      }
      if (!hk) { f.meta.push(raw); continue; }
      const c = raw.charAt(0);
      if (c === '+') { hk.lines.push({ t: '+', x: raw.slice(1), n: n++, s }); f.add++; }
      else if (c === '-') { hk.lines.push({ t: '-', x: raw.slice(1), o: o++, s }); f.del++; }
      else if (c === '\\') hk.lines.push({ t: '\\', x: raw.slice(1) });
      else if (c === ' ') hk.lines.push({ t: ' ', x: raw.slice(1), o: o++, n: n++, s });
    }
    for (const x of files) if (!x.name) { const p = x.meta.find((l) => l.startsWith('+++ ')); x.name = p ? p.slice(4).replace(/^b\//, '') : 'diff'; }
    return files;
  }
  // ---------- write actions (visible only while armed) ----------
  const hunkRef = (ctx, hi) => ({ path: ctx.path, index: hi, hash: ctx.hashes[hi] });
  function hunkActions(ctx, hi) {
    const box = h('span', { class: 'wr hact' });
    if (ctx.staged) box.append(act('Unstage hunk', '/api/unstage', { root: ctx.root, hunk: hunkRef(ctx, hi) }));
    else box.append(
      act('Stage hunk', '/api/stage', { root: ctx.root, hunk: hunkRef(ctx, hi) }),
      wr({ class: 'btn sm danger', onclick: async () => {
        if (!confirmTwice('Discard this change in ' + ctx.path + '?\nThe lines go back to the last committed version. This cannot be undone.', 'Really discard it? There is no undo.')) return;
        if (await write('/api/discard', { root: ctx.root, hunk: hunkRef(ctx, hi), confirm: true, expect: ctx.fileHash })) render();
      } }, 'Discard hunk'));
    return box;
  }
  async function discardFile(root, it) {
    let r; try { r = await api('/api/diff', { root, path: it.path, staged: 0, context: 3 }); } catch (e) { toast(e.message); return; }
    if (!r.fileHash) { toast('Cannot discard this file here'); return; }
    if (!confirmTwice((it.status === '?' ? 'Delete the untracked file ' : 'Discard ALL unstaged changes in ') + it.path + '?\nThis cannot be undone.', 'Really? There is no undo.')) return;
    if (await write('/api/discard', { root, path: it.path, confirm: true, expect: r.fileHash })) render();
  }
  function fileActions(root, it) {
    const box = h('span', { class: 'wr hact' });
    if (it.staged) box.append(act('Unstage', '/api/unstage', { root, paths: [it.path] }));
    else box.append(
      act('Stage', '/api/stage', { root, paths: [it.path] }),
      it.status === 'U' ? null : wr({ class: 'btn sm danger', onclick: () => discardFile(root, it) }, 'Discard'));
    return box;
  }
  function commitBox(root, stagedCount) {
    const msg = h('textarea', { class: 'inp', rows: '3', maxlength: '5000', placeholder: 'Commit message', 'aria-label': 'Commit message' });
    const btn = wr({ class: 'btn pri', onclick: async () => {
      if (!msg.value.trim()) { toast('Write a commit message first'); return; }
      if (!stagedCount) { toast('Nothing staged'); return; }
      if (!confirm('Commit ' + stagedCount + ' staged file(s)?')) return;
      if (await write('/api/commit', { root, message: msg.value })) { toast('Committed'); render(); }
    } }, 'Commit');
    return h('div', { class: 'card wr' }, h('strong', { text: 'Commit' }), h('span', { class: 'note', text: '  ' + stagedCount + ' file(s) staged' }), msg, h('div', { class: 'bar' }, btn));
  }

  function splitOn() { return !!pref('split', false) && window.matchMedia('(min-width:900px)').matches; }
  function mkDiff(file, ctx) {
    const box = h('div', { class: 'diff' });
    const render = () => {
      box.classList.toggle('wrap', !!pref('wrap', false) || splitOn());
      const out = [];
      file.hunks.forEach((hk, hi) => {
        out.push(ctx && ctx.hashes && ctx.hashes[hi] ? h('div', { class: 'dh dhx' }, h('span', { class: 'ht', text: hk.head }), hunkActions(ctx, hi)) : h('div', { class: 'dh', text: hk.head }));
        if (!splitOn()) {
          for (const l of hk.lines) {
            if (l.t === '\\') { out.push(h('div', { class: 'nl', text: l.x.trim() })); continue; }
            out.push(h('div', { class: 'dr ' + (l.t === '+' ? 'add' : l.t === '-' ? 'del' : '') },
              h('span', { class: 'no', text: l.o != null ? String(l.o) : '' }), h('span', { class: 'no', text: l.n != null ? String(l.n) : '' }),
              h('span', { class: 'sg', 'aria-label': l.t === '+' ? 'added' : l.t === '-' ? 'removed' : 'unchanged', text: l.t === ' ' ? '' : l.t }), h('span', { class: 'tx' }, paint(l.x, l.s))));
          }
        } else {
          const half = (l, side) => l ? h('div', { class: 'half ' + (l.t === '+' ? 'add' : l.t === '-' ? 'del' : '') }, h('span', { class: 'no', text: String(side === 'l' ? l.o : l.n) }), h('span', { class: 'sg', text: l.t === ' ' ? '' : l.t }), h('span', { class: 'tx' }, paint(l.x, l.s))) : h('div', { class: 'half empty' });
          let i = 0; const ls = hk.lines;
          while (i < ls.length) {
            if (ls[i].t === ' ') { out.push(h('div', { class: 'sr' }, half(ls[i], 'l'), half({ t: ' ', n: ls[i].n, x: ls[i].x, s: ls[i].s }, 'r'))); i++; continue; }
            if (ls[i].t === '\\') { i++; continue; }
            const dels = [], adds = [];
            while (i < ls.length && ls[i].t === '-') dels.push(ls[i++]);
            while (i < ls.length && ls[i].t === '+') adds.push(ls[i++]);
            const m = Math.max(dels.length, adds.length);
            for (let k = 0; k < m; k++) out.push(h('div', { class: 'sr' }, half(dels[k], 'l'), half(adds[k], 'r')));
          }
        }
      });
      if (!file.hunks.length) out.push(h('p', { class: 'pad muted', text: file.meta.filter((m) => /^(Binary|rename|new file|deleted|old mode|new mode|similarity)/.test(m)).join(' · ') || 'No textual changes.' }));
      box.replaceChildren(...out);
    };
    render(); S.diffs.push({ render });
    return box;
  }
  function diffControls(extra) {
    const wrap = h('button', { class: 'btn sm', type: 'button', 'aria-pressed': String(!!pref('wrap', false)), onclick: () => { setPref('wrap', !pref('wrap', false)); wrap.setAttribute('aria-pressed', String(!!pref('wrap', false))); applyCodePrefs(); } }, 'Wrap lines');
    const sp = h('button', { class: 'btn sm wide-only', type: 'button', 'aria-pressed': String(!!pref('split', false)), onclick: () => { setPref('split', !pref('split', false)); sp.setAttribute('aria-pressed', String(!!pref('split', false))); applyCodePrefs(); } }, 'Side by side');
    const fs = (dlt) => () => { setPref('fs', Math.min(5, Math.max(1, pref('fs', 3) + dlt))); applyCodePrefs(); };
    return h('div', { class: 'diffbar', role: 'toolbar', 'aria-label': 'Diff options' }, wrap, sp,
      h('button', { class: 'btn sm', type: 'button', 'aria-label': 'Smaller font', onclick: fs(-1) }, 'A−'),
      h('button', { class: 'btn sm', type: 'button', 'aria-label': 'Larger font', onclick: fs(1) }, 'A+'), extra);
  }
  function statEl(a, d) { return h('span', { class: 'stat' }, h('span', { class: 'a', text: '+' + a }), ' ', h('span', { class: 'd', text: '−' + d })); }
  function filesBlock(unified, hl) {
    const files = parseDiff(unified, hl); const wrap = h('div');
    if (!files.length) return h('p', { class: 'note', text: 'No differences.' });
    for (const f of files) {
      const body = h('div', { class: 'fb' }, mkDiff(f));
      const btn = h('button', { class: 'fh', type: 'button', 'aria-expanded': 'true' }, icon('chev'), h('span', { class: 'nm', text: f.name }), statEl(f.add, f.del));
      btn.firstChild.classList.add('chev');
      btn.addEventListener('click', () => { const o = btn.getAttribute('aria-expanded') !== 'true'; btn.setAttribute('aria-expanded', String(o)); body.hidden = !o; card.classList.toggle('open', o); });
      const card = h('div', { class: 'fc open' }, h('div', { class: 'fhd' }, btn), body);
      wrap.append(card);
    }
    return wrap;
  }
  function diffNotes(d) { return h('div', null, d.binary ? h('p', { class: 'note', text: 'Binary content: not shown.' }) : null, d.truncated ? h('p', { class: 'note', text: 'Diff truncated: too large to show completely.' }) : null,
    d.fullTooLarge ? h('p', { class: 'note', text: 'The file is too large to show whole: only the changes are shown.' }) : null); }

  async function vDiff(rt) {
    const root = rt.root, path = rt.rest, staged = rt.q.get('staged') === '1', commit = rt.q.get('commit') || '';
    const base = rt.q.get('base') || '', head = rt.q.get('head') || '', mode = rt.q.get('mode') === 'fork' ? 'fork' : '';
    const CTX = ['3', '10', '25', '100', 'all'];
    const ctxN = CTX.includes(rt.q.get('context')) ? rt.q.get('context') : (CTX.includes(pref('dctx', '3')) ? pref('dctx', '3') : '3');
    const d = await api('/api/diff', { root, path, staged: staged ? 1 : 0, commit, base, head, mode, context: ctxN });
    const sel = h('select', { class: 'inp', 'aria-label': 'Context lines' }, CTX.map((v) => h('option', { value: v, selected: v === ctxN, text: v === 'all' ? 'Full file' : v + ' context' })));
    sel.addEventListener('change', () => { setPref('dctx', sel.value); location.hash = HR.diff(root, path, { staged: staged ? 1 : 0, commit, base, head, mode, context: sel.value }); });
    const node = h('div', null, h('h1', { text: path.split('/').pop() || 'Diff' }),
      h('p', { class: 'note' }, (base && head ? sideName(base) + (mode ? ' ... ' : ' → ') + sideName(head) + ' · ' : commit ? 'Commit ' + commit.slice(0, 8) + ' · ' : staged ? 'Staged · ' : 'Working tree · '), statEl(d.additions || 0, d.deletions || 0)),
      h('div', { class: 'bar' }, h('a', { class: 'btn', href: HR.file(root, path) }, icon('file'), 'Open file'), h('a', { class: 'btn', href: HR.reveal(root, path) }, icon('folder'), 'Show in Files'), h('a', { class: 'btn', href: HR.log(root, path) }, icon('clock'), 'History')),
      diffControls(sel), diffNotes(d), filesBlock(d.unified, d.hl));
    const back = base && head ? [{ label: 'Compare', href: HR.compareRef(root, { base, head, mode }) }] : [{ label: 'Changes', href: HR.changes(root) }];
    return { node, crumbs: back.concat([{ label: path || 'Diff' }]), title: 'Diff ' + path };
  }

  // ---------- merge conflicts ----------
  // Same model as the desktop merge view (crate nib-web merge3): ours / base / theirs from the index, cleanly merged
  // lines in between; the server rebuilds the merge and writes the result (POST /api/resolve), then `git add`.
  const SIDE = { ours: 'Ours (current branch)', base: 'Base (common ancestor)', theirs: 'Theirs (incoming)' };
  const CHOICES = [['ours', 'Ours'], ['theirs', 'Theirs'], ['both', 'Both'], ['base', 'Base']];
  const KEEP = { ours: ['ours'], theirs: ['theirs'], both: ['ours', 'theirs'], base: ['base'] };
  async function conflictView(root, path, onDone) {
    const d = await api('/api/conflict', { root, path });
    const hl = d.hl || [], segs = d.segs || [], count = d.count || 0;
    const choice = new Array(count).fill(null);
    const wrapCls = () => 'diff' + (pref('wrap', false) ? ' wrap' : '');
    const rows = (lines, spans, cls, first) => lines.map((x, i) => h('div', { class: 'dr ' + cls },
      h('span', { class: 'no', text: first == null ? '' : String(first + i) }), h('span', { class: 'tx' }, paint(x, spans && spans[i]))));
    const status = h('span', { class: 'note' });
    const cards = [];
    let saveBtn = null;
    const upd = () => {
      const n = choice.filter((c) => c).length;
      status.textContent = count + (count === 1 ? ' conflict' : ' conflicts') + ' · ' + n + ' chosen';
      if (saveBtn) saveBtn.disabled = n !== count;
    };
    const choose = (k, c) => {
      choice[k] = c; const cd = cards[k]; if (!cd) return;
      for (const [name, b] of cd.btns) b.setAttribute('aria-pressed', String(name === c));
      for (const [side, el] of cd.sides) el.classList.toggle('off', !!c && !KEEP[c].includes(side));
      cd.el.classList.toggle('done', !!c); upd();
    };
    async function doSave() {
      if (choice.some((c) => !c)) { toast('Choose a side for every conflict first.'); return; }
      if (!confirm('Write the merged result to ' + path + ' and mark it resolved (git add)?')) return;
      const r = await write('/api/resolve', { root, path, choices: choice, stages: d.stages, expect: d.fileHash });
      if (r) { toast('Resolved: ' + path); onDone && onDone(); }
    }
    const out = []; let ln = 1, k = 0;
    segs.forEach((s, si) => {
      if (s.c) {
        const sp = hl[si] || [], n = s.c.length, before = si > 0, after = si < segs.length - 1;
        const head = before ? Math.min(3, n) : 0, tail = after ? Math.min(3, n - head) : 0, hidden = n - head - tail;
        if (hidden <= 1) { out.push(h('div', { class: wrapCls() }, rows(s.c, sp, '', ln))); }
        else {
          const first = ln;
          const fold = h('button', { class: 'cfold', type: 'button', text: '⋯ ' + hidden + ' unchanged lines' });
          const mid = h('div', { hidden: true }, rows(s.c.slice(head, n - tail), sp.slice(head, n - tail), '', first + head));
          fold.addEventListener('click', () => { mid.hidden = false; fold.remove(); });
          out.push(h('div', { class: wrapCls() }, rows(s.c.slice(0, head), sp.slice(0, head), '', first), fold, mid, rows(s.c.slice(n - tail), sp.slice(n - tail), '', first + n - tail)));
        }
        ln += n; return;
      }
      const sp = hl[si] || {}, idx = k++;
      const part = (side, first) => h('div', { class: 'cfs cf-' + side },
        h('div', { class: 'cfl', text: SIDE[side] + (s[side].length ? '' : ' · empty') }), h('div', { class: wrapCls() }, rows(s[side], sp[side], 'cl-' + side, first)));
      const ours = part('ours', ln), theirs = part('theirs', null);
      const baseIn = part('base', null);
      const base = h('details', { class: 'cfb' }, h('summary', { text: 'Base (common ancestor) · ' + s.base.length + ' lines' }), baseIn);
      const btns = editOn() ? CHOICES.map(([name, label]) => [name, h('button', { class: 'btn sm', type: 'button', 'aria-pressed': 'false', onclick: () => choose(idx, choice[idx] === name ? null : name) }, label)]) : [];
      const el = h('div', { class: 'cf', id: 'cf' + idx },
        h('div', { class: 'cfh' }, h('strong', { text: 'Conflict ' + (idx + 1) + ' / ' + count }), h('span', { class: 'grow' }), ...btns.map((b) => b[1])),
        ours, base, theirs);
      cards.push({ el, btns, sides: [['ours', ours], ['base', baseIn], ['theirs', theirs]] });
      out.push(el);
      ln += s.ours.length;
    });
    const go = () => { const i = choice.findIndex((c) => !c); const c = cards[i < 0 ? 0 : i]; if (c) c.el.scrollIntoView({ block: 'start' }); };
    let bar;
    if (editOn()) {
      saveBtn = h('button', { class: 'btn sm', type: 'button', onclick: doSave }, 'Save & mark resolved');
      bar = h('div', { class: 'diffbar cfbar', role: 'toolbar', 'aria-label': 'Conflict actions' }, status,
        h('button', { class: 'btn sm', type: 'button', onclick: go }, 'Next unresolved'),
        h('button', { class: 'btn sm', type: 'button', onclick: () => choice.forEach((_, i) => choose(i, 'ours')) }, 'All ours'),
        h('button', { class: 'btn sm', type: 'button', onclick: () => choice.forEach((_, i) => choose(i, 'theirs')) }, 'All theirs'), saveBtn);
    } else {
      bar = h('div', { class: 'diffbar cfbar' }, status, h('span', { class: 'note', text: 'Read-only server: resolve in the desktop app or with git.' }));
    }
    upd();
    return h('div', { class: 'cfv' }, bar, count ? null : h('p', { class: 'pad muted', text: 'No conflict blocks left in the merge: mark it resolved with git add.' }), ...out);
  }
  async function vConflict(rt) {
    const root = rt.root, path = rt.rest;
    const node = h('div', null, h('h1', { text: path.split('/').pop() || 'Conflict' }),
      h('div', { class: 'bar' }, h('a', { class: 'btn', href: HR.file(root, path) }, icon('file'), 'Open file'), h('a', { class: 'btn', href: HR.changes(root) }, 'Changes')),
      await conflictView(root, path, () => { location.hash = HR.changes(root); }));
    return { node, crumbs: [{ label: 'Changes', href: HR.changes(root) }, { label: path || 'Conflict' }], title: 'Conflict ' + path };
  }

  // ---------- Changes ----------
  async function vChanges(rt) {
    const root = rt.root || defRoot();
    const d = await api('/api/changes', { root });
    const groups = [
      ['Staged', (d.staged || []).map((x) => ({ path: x.path, status: x.status, old: x.oldPath, staged: true })), 'staged'],
      ['Unstaged', (d.unstaged || []).map((x) => ({ path: x.path, status: x.status, old: x.oldPath, staged: false })), 'unstaged'],
      ['Untracked', (d.untracked || []).map((p) => ({ path: p, status: '?', nodiff: true })), 'untracked'],
      ['Conflicted', (d.conflicted || []).map((p) => ({ path: p, status: 'U', nodiff: true })), 'conflicted']
    ];
    const cards = []; let total = 0;
    const viewedCount = h('span', { class: 'note' });
    const upd = () => { const v = cards.filter((c) => c.isViewed()).length; viewedCount.textContent = v + ' / ' + cards.length + ' viewed'; };
    const body = h('div');
    function mkCard(it, kind) {
      const vk = viewedKey(root, kind, it.path);
      const st = String(it.status || '?').replace(/\./g, '').charAt(0) || '?';
      const diffBox = h('div', { class: 'fb', hidden: true });
      const i = cards.length;
      const btn = h('button', { class: 'fh', type: 'button', 'aria-expanded': 'false' }, icon('chev'), gitBadge(st),
        h('span', { class: 'nm' }, (it.path.includes('/') ? h('span', { class: 'dir', text: it.path.slice(0, it.path.lastIndexOf('/') + 1) }) : null), it.path.slice(it.path.lastIndexOf('/') + 1)));
      btn.firstChild.classList.add('chev');
      const stat = h('span', { class: 'stat' });
      btn.append(stat);
      const chk = h('input', { type: 'checkbox', 'aria-label': 'Mark ' + it.path + ' as viewed' });
      chk.checked = !!ss.viewed && !!ss.viewed[vk];
      const viewedLbl = h('label', { class: 'chk', title: 'Mark as viewed (this browser session only)' }, chk, h('span', { class: 'note', text: 'Viewed' }));
      const card = h('div', { class: 'fc', id: 'fc' + i }, h('div', { class: 'fhd' }, btn, viewedLbl), editOn() && it.status !== 'U' ? fileActions(root, it) : null, diffBox);
      let loaded = false;
      const go = (j) => { const c = cards[j]; if (c) { c.open(true); c.el.scrollIntoView({ block: 'start' }); } };
      const tools = () => h('div', { class: 'ftools' },
        it.nodiff || it.status === 'U' ? null : h('a', { class: 'btn sm', href: HR.diff(root, it.path, { staged: it.staged ? 1 : 0, context: 'all' }) }, 'Full file'),
        it.status === 'D' ? null : h('a', { class: 'btn sm', href: HR.file(root, it.path) }, icon('file'), 'Open file'),
        h('a', { class: 'btn sm', href: HR.reveal(root, it.path) }, icon('folder'), 'Show in Files'));
      const nav = h('div', { class: 'fnav' },
        h('button', { class: 'btn sm', type: 'button', onclick: () => go(i - 1) }, '← Previous file'),
        h('button', { class: 'btn sm', type: 'button', onclick: () => go(i + 1) }, 'Next file →'));
      async function open(o) {
        btn.setAttribute('aria-expanded', String(o)); card.classList.toggle('open', o); diffBox.hidden = !o;
        if (o && !loaded) {
          loaded = true;
          if (it.status === 'U') {
            const links = h('div', { class: 'pad' }, h('a', { href: HR.file(root, it.path), text: 'Open file' }), ' · ', h('a', { href: HR.conflict(root, it.path), text: 'Full page' }));
            diffBox.replaceChildren(h('p', { class: 'pad muted', text: 'Loading conflict…' }));
            try { diffBox.replaceChildren(tools(), await conflictView(root, it.path, () => render()), links, nav); applyCodePrefs(); }
            catch (e) { loaded = false; diffBox.replaceChildren(errorCard(e), links, nav); }
            return;
          }
          if (it.nodiff) {
            diffBox.replaceChildren(tools(), h('div', { class: 'pad' }, it.status === '?' ? 'New file not yet tracked by git. ' : 'Merge conflict. ', h('a', { href: HR.file(root, it.path), text: 'Open file' })), nav); return;
          }
          diffBox.replaceChildren(h('p', { class: 'pad muted', text: 'Loading diff…' }));
          try {
            const r = await api('/api/diff', { root, path: it.path, staged: it.staged ? 1 : 0, context: 3 });
            stat.replaceChildren(statEl(r.additions || 0, r.deletions || 0));
            const files = parseDiff(r.unified, r.hl);
            const dctx = editOn() && r.hunkHashes ? { root, path: it.path, staged: !!it.staged, hashes: r.hunkHashes, fileHash: r.fileHash } : null;
            diffBox.replaceChildren(tools(), h('div', { class: 'meta', hidden: it.old ? null : true, text: it.old ? 'renamed from ' + it.old : '' }), diffNotes(r), h('div', null, files.length ? files.map((f) => mkDiff(f, files.length === 1 ? dctx : null)) : h('p', { class: 'pad muted', text: r.binary ? '' : 'No differences.' })), nav);
            applyCodePrefs();
          } catch (e) { loaded = false; diffBox.replaceChildren(errorCard(e), nav); }
        }
      }
      btn.addEventListener('click', () => open(btn.getAttribute('aria-expanded') !== 'true'));
      const setViewed = (v) => { card.classList.toggle('viewed', v); ss.viewed = ss.viewed || {}; if (v) ss.viewed[vk] = 1; else delete ss.viewed[vk]; saveSS(); upd(); };
      chk.addEventListener('change', () => { setViewed(chk.checked); if (chk.checked) open(false); });
      card.classList.toggle('viewed', chk.checked);
      cards.push({ el: card, open, path: it.path, isViewed: () => chk.checked });
      total++;
      return card;
    }
    for (const [label, items, kind] of groups) {
      if (!items.length) continue;
      body.append(h('h2', null, label, h('span', { class: 'cnt', text: String(items.length) })), ...items.map((it) => mkCard(it, kind)));
    }
    const jump = h('select', { class: 'inp', 'aria-label': 'Jump to file' }, h('option', { value: '', text: 'Jump to file…' }), cards.map((c, i) => h('option', { value: String(i), text: c.path })));
    jump.addEventListener('change', () => { if (jump.value !== '') { const c = cards[+jump.value]; c.open(true); c.el.scrollIntoView({ block: 'start' }); jump.value = ''; } });
    const expand = (o) => () => cards.forEach((c) => c.open(o));
    const picker = rootPicker(root, HR.changes);
    const head = h('div', null,
      h('h1', { text: 'Changes' }),
      h('p', { class: 'note' }, h('strong', { text: d.branch || '(detached)' }), (d.ahead || d.behind) ? '  ↑' + (d.ahead || 0) + ' ↓' + (d.behind || 0) : '', '  ·  ', viewedCount),
      h('div', { class: 'bar' }, picker, h('a', { class: 'btn', href: HR.log(root) }, icon('clock'), 'History'),
        h('a', { class: 'btn', href: HR.compareRef(root) }, icon('changes'), 'Compare branches'),
        S.features.compare !== false ? h('a', { class: 'btn', href: HR.compare('', '') }, 'Compare files') : null));
    const node = h('div', null, head);
    if (editOn()) node.append(commitBox(root, (d.staged || []).length));
    if (!total) {
      node.append(h('div', { class: 'card' }, 'Working tree clean. Nothing to review.'));
      // nothing local to review: compare two branches or commits right here
      const br = await loadBranches(root);
      if (br) {
        const out = h('div');
        const show = (base, head) => {
          out.replaceChildren(h('p', { class: 'muted', role: 'status', text: 'Comparing…' }));
          compareResults(root, br, base, head).then((n) => out.replaceChildren(h('div', { class: 'bar' }, h('a', { class: 'btn sm', href: HR.compareRef(root, { base, head }) }, 'Open as page')), n));
        };
        node.append(h('h2', { text: 'Compare branches or commits' }),
          h('p', { class: 'note', text: 'Pick a branch, a recent commit or type a commit hash on each side.' }),
          await comparePicker(root, br, br.current || 'HEAD', '', show), out);
      }
    }
    else node.append(diffControls(null), h('div', { class: 'bar' }, jump,
      h('button', { class: 'btn sm', type: 'button', onclick: expand(true) }, 'Expand all'), h('button', { class: 'btn sm', type: 'button', onclick: expand(false) }, 'Collapse all')), body);
    upd();
    return { node, crumbs: [{ label: rootName(root), href: HR.tree(root) }, { label: 'Changes' }], title: 'Changes', after: () => { const c = cards.find((x) => !x.isViewed()); if (c) c.open(true); window.scrollTo(0, 0); } };
  }

  // ---------- Log / Commit ----------
  // branch list (local + remote); null when the folder is not a git repository
  async function loadBranches(root) { try { return await api('/api/branches', { root }); } catch (e) { return null; } }
  // as the desktop branch list: Local (checked-out branch first, marked), then one group per remote (full names: a closed select shows only the option text)
  function branchSelect(label, br, cur) {
    const opt = (b, text) => h('option', { value: b.name, selected: b.name === cur, text });
    const local = (br.local || []).slice().sort((a, b) => (b.name === br.current) - (a.name === br.current));
    const remotes = [];
    for (const b of br.remote || []) { const r = b.name.split('/')[0]; if (!remotes.includes(r)) remotes.push(r); }
    return h('select', { class: 'inp', 'aria-label': label },
      local.length ? h('optgroup', { label: 'Local' }, local.map((b) => opt(b, b.name + (b.name === br.current ? ' (checked out)' : '')))) : null,
      remotes.map((r) => h('optgroup', { label: r }, br.remote.filter((b) => b.name.split('/')[0] === r).map((b) => opt(b, b.name)))));
  }
  // full ref name for a branch shown by its short name (the API only resolves HEAD, hashes and refs/heads|remotes/...)
  function fullRef(br, name) {
    if (!br || !name) return name;
    if (br.local.some((b) => b.name === name)) return 'refs/heads/' + name;
    if (br.remote.some((b) => b.name === name)) return 'refs/remotes/' + name;
    return name;
  }
  async function vLog(rt) {
    const root = rt.root || defRoot(), path = rt.rest, N = 50, ref = rt.q.get('ref') || '';
    const br = await loadBranches(root);
    const list = h('ul', { class: 'list' }), more = h('div', { class: 'more' });
    let skip = 0;
    async function load() {
      const d = await api('/api/log', { root, path, ref: fullRef(br, ref), n: N, skip });
      const cs = d.commits || [];
      list.append(...cs.map((c) => h('li', { class: 'rowx' }, h('a', { class: 'row', href: HR.commit(root, c.hash) },
        h('span', { class: 't' }, h('span', { class: 'n', text: c.subject }), h('span', { class: 'm', text: (c.short || c.hash.slice(0, 8)) + ' · ' + c.author + ' · ' + fmtTime(c.date) + (c.files != null ? ' · ' + c.files + ' files' : '') })), icon('chev')),
        h('button', { class: 'btn sm cpk', type: 'button', 'data-hash': c.hash, 'data-sub': c.subject || '', onclick: (e) => pickClick(e.currentTarget) }))));
      paintPicks();
      skip += cs.length;
      more.replaceChildren(cs.length >= N ? h('button', { class: 'btn', type: 'button', onclick: () => load().catch((e) => toast(e.message)) }, 'Load more') : h('span', { class: 'note', text: skip ? 'End of history.' : 'No commits.' }));
    }
    // Select one commit, then Compare on another: opens the compare of the two (remembered for this browser tab)
    const pickBar = h('div', { class: 'bar' });
    function pickClick(b) {
      const p = cmpPick(), mine = p && p.root === root ? p : null;
      if (mine && mine.hash === b.dataset.hash) setCmpPick(null);
      else if (mine) { location.hash = HR.compareRef(root, { base: mine.hash, head: b.dataset.hash }); return; }
      else setCmpPick({ root, hash: b.dataset.hash, subject: b.dataset.sub.slice(0, 60) });
      paintPicks();
    }
    function paintPicks() {
      const p = cmpPick(), mine = p && p.root === root ? p : null;
      for (const b of list.querySelectorAll('.cpk')) {
        const me = !!mine && mine.hash === b.dataset.hash;
        b.textContent = me ? 'Selected' : mine ? 'Compare' : 'Select';
        b.setAttribute('aria-pressed', String(me));
        b.title = me ? 'This commit is remembered for compare; press to forget it' : mine ? 'Compare the selected commit ' + mine.hash.slice(0, 8) + ' (left) with this one (right)' : 'Remember this commit, then press Compare on another commit';
      }
      pickBar.replaceChildren(...(mine ? [h('span', { class: 'note', text: 'Selected ' + mine.hash.slice(0, 8) + ' ' + (mine.subject || '') + ' – press Compare on another commit' }),
        h('a', { class: 'btn sm', href: HR.compareRef(root, { base: mine.hash, head: 'worktree' }) }, 'Compare with working tree'),
        h('button', { class: 'btn sm', type: 'button', onclick: () => { setCmpPick(null); paintPicks(); } }, 'Clear')] : []));
      pickBar.hidden = !mine;
    }
    await load();
    let pick = null, cmp = null;
    if (br && (br.local.length || br.remote.length)) {
      const cur = br.current || '';
      pick = branchSelect('Branch', br, ref || cur);
      pick.addEventListener('change', () => { location.hash = HR.log(root, path, { ref: pick.value === cur ? '' : pick.value }); });
      if (ref && ref !== cur) cmp = h('a', { class: 'btn', href: HR.compareRef(root, { base: cur || 'HEAD', head: ref }) }, icon('changes'), 'Compare with ' + (cur || 'HEAD'));
    }
    const title = path ? 'History: ' + path.split('/').pop() : 'Commit history';
    const node = h('div', null, h('h1', { text: ref ? title + ' · ' + ref : title }), h('div', { class: 'bar' }, rootPicker(root, (r) => HR.log(r)), pick, cmp), pickBar, list, more);
    return { node, crumbs: path ? rootCrumbs(root, path, 'file').concat([{ label: 'History' }]).map((c, i, a) => (i === a.length - 2 ? { label: c.label, href: HR.file(root, path) } : c)) : [{ label: rootName(root), href: HR.tree(root) }, { label: 'History' }], title: 'History' };
  }
  // a compare side for display: branch name as is, a commit hash shortened, `worktree` spelled out
  function sideName(v) { return v === 'worktree' ? 'Working tree' : /^[0-9a-f]{40,64}$/i.test(v || '') ? v.slice(0, 7) : v; }
  // commit remembered by "Select" (this tab only), for comparing two commits
  function cmpPick() { return pref('cmpPick', null); }
  function setCmpPick(v) { setPref('cmpPick', v); }
  // what differs between two branches / commits (or a commit and the working tree), as on the desktop Git tab:
  // "Only on <right>" (commits the right side has, since they forked) and "Only on <left>"; each file opens that diff
  // recent commits of the checked-out branch, offered as compare sides next to the branches
  async function recentCommits(root) { try { return (await api('/api/log', { root, n: 30 })).commits || []; } catch (e) { return []; } }
  // Left / Right selects: branches, recent commits, "Commit hash…" (typed), and Working tree on the right;
  // onPick(base, head) once both sides are set
  async function comparePicker(root, br, base, head, onPick) {
    const commits = await recentCommits(root);
    const known = new Set(br.local.concat(br.remote).map((b) => b.name).concat(commits.map((c) => c.hash)));
    const cut = (t) => (t.length > 48 ? t.slice(0, 47) + '…' : t);
    const side = (lbl, aria, v, wt) => {
      const s = branchSelect(aria, br, v);
      if (v && !known.has(v) && v !== 'worktree') s.prepend(h('option', { value: v, selected: true, text: sideName(v) }));
      if (!v) s.prepend(h('option', { value: '', selected: true, text: 'Choose…' }));
      if (commits.length) s.append(h('optgroup', { label: 'Recent commits' }, commits.map((c) => h('option', { value: c.hash, selected: c.hash === v, text: c.short + ' ' + cut(c.subject || '') }))));
      s.append(h('optgroup', { label: 'Other' }, wt ? h('option', { value: 'worktree', selected: v === 'worktree', text: 'Working tree' }) : null, h('option', { value: '?', text: 'Commit hash…' })));
      const inp = h('input', { class: 'inp', placeholder: 'Commit hash', 'aria-label': lbl + ' commit hash', autocapitalize: 'off', autocomplete: 'off', spellcheck: 'false', size: 12, hidden: true });
      return { s, inp, el: h('label', { class: 'cmps' }, h('span', { text: lbl }), s, inp) };
    };
    const L = side('Left', 'Base branch', base, false), R = side('Right', 'Compare branch', head, true);
    const val = (x) => (x.s.value === '?' ? x.inp.value.trim() : x.s.value);
    const go = () => { const a = val(L), b = val(R); if (a && b && a !== '?' && b !== '?') onPick(a, b); };
    for (const x of [L, R]) {
      x.s.addEventListener('change', () => {
        x.inp.hidden = x.s.value !== '?';
        if (x.s.value === '?') { x.inp.focus(); return; }
        go();
      });
      x.inp.addEventListener('keydown', (e) => {
        if (e.key !== 'Enter') return;
        e.preventDefault();
        if (/^[0-9a-f]{4,64}$/i.test(x.inp.value.trim())) go(); else toast('Type a commit hash (4 to 40 hex characters)');
      });
    }
    return h('div', { class: 'cmpp' }, L.el, R.el);
  }
  // what differs between two branches / commits (or a commit and the working tree), as on the desktop Git tab:
  // "Only on <right>" (commits the right side has, since they forked) and "Only on <left>"; each file opens that diff
  async function compareResults(root, br, base, head) {
    const out = h('div');
    const fileList = (d) => h('ul', { class: 'list' }, d.files.map((f) => h('li', null, h('a', { class: 'row', href: HR.diff(root, f.path, { base: d.base, head: d.head, mode: d.fork ? 'fork' : '' }) }, gitBadge(String(f.status || 'M').charAt(0)),
      h('span', { class: 't' }, h('span', { class: 'n', text: f.path })), statEl(f.additions || 0, f.deletions || 0)))));
    // one list: a heading (title, "n commits, m files"), folded when long or empty
    const group = (title, d, tip) => {
      const n = d.files.length, sub = !n && !d.commits ? 'No differences' : (d.commits != null ? d.commits + ' commit' + (d.commits === 1 ? '' : 's') + ' · ' : '') + n + ' file' + (n === 1 ? '' : 's') + (d.truncated ? ' (list truncated)' : '');
      return h('details', { class: 'cmpg', open: n > 0 && n <= 12 }, h('summary', { title: tip }, h('span', { class: 'n', text: title }), h('span', { class: 'note', text: sub })),
        n ? fileList(d) : h('p', { class: 'note', text: 'Nothing here.' }));
    };
    const L = sideName(base), R = sideName(head), q = (b, hd, mode) => api('/api/range', { root, base: b, head: hd, mode });
    const bf = fullRef(br, base), hf = head === 'worktree' ? 'worktree' : fullRef(br, head);
    try {
      if (head === 'worktree') {
        const d = await q(bf, 'worktree', '');
        out.append(d.files.length ? group('Changed since ' + L, d, 'Files on disk now (committed or not) that differ from ' + L) : h('p', { class: 'note', role: 'status', text: 'The working tree matches ' + L + ': nothing differs.' }));
      } else {
        // both directions at once; the reverse list is unused when the two share no history or are the same commit
        const [d, e] = await Promise.all([q(bf, hf, 'fork'), q(hf, bf, 'fork')]);
        if (d.base === d.head) out.append(h('p', { class: 'note', role: 'status', text: 'Both point to the same commit: nothing differs.' }));
        else if (d.fell) {
          const a = await q(bf, hf, '');
          out.append(h('p', { class: 'note', role: 'status', text: 'No common history' }), group('All differences (' + L + ' → ' + R + ')', a, 'These two share no history, so this lists every file that differs'));
        } else {
          out.append(group('Only on ' + R, d, 'What ' + R + ' changed since it forked from ' + L),
            group('Only on ' + L, e, 'What ' + L + ' changed since it forked from ' + R));
        }
      }
    } catch (e) { out.append(errorCard(e)); }
    return out;
  }
  async function vCompareRef(rt) {
    const root = rt.root || defRoot();
    const br = (await loadBranches(root)) || { local: [], remote: [], current: '' };
    const base = rt.q.get('base') || br.current || 'HEAD', head = rt.q.get('head') || '';
    const picker = await comparePicker(root, br, base, head, (b, hd) => { location.hash = HR.compareRef(root, { base: b, head: hd }); });
    const node = h('div', null, h('h1', { text: 'Compare' }),
      h('div', { class: 'bar' }, rootPicker(root, (r) => HR.compareRef(r))), picker, head ? await compareResults(root, br, base, head) : null);
    return { node, crumbs: [{ label: rootName(root), href: HR.tree(root) }, { label: 'History', href: HR.log(root) }, { label: 'Compare' }], title: 'Compare' };
  }
  async function vCommit(rt) {
    const root = rt.root, hash = rt.rest;
    const d = await api('/api/commit', { root, hash });
    const full = h('div');
    const fullBtn = h('button', { class: 'btn', type: 'button' }, 'Show full diff');
    fullBtn.addEventListener('click', async () => {
      fullBtn.disabled = true; full.replaceChildren(h('p', { class: 'muted', text: 'Loading…' }));
      try { const r = await api('/api/diff', { root, commit: hash, context: 3 }); full.replaceChildren(diffControls(null), diffNotes(r), filesBlock(r.unified, r.hl)); applyCodePrefs(); }
      catch (e) { full.replaceChildren(errorCard(e)); fullBtn.disabled = false; }
    });
    const node = h('div', null, h('h1', { text: 'Commit ' + (d.hash || hash).slice(0, 10) }),
      h('p', { class: 'note', text: (d.author || '') + ' · ' + fmtTime(d.date) }),
      h('div', { class: 'card' }, h('pre', { class: 'mono', text: d.message || '' })),
      h('h2', null, 'Files', h('span', { class: 'cnt', text: String((d.files || []).length) })),
      h('ul', { class: 'list' }, (d.files || []).map((f) => h('li', null, h('a', { class: 'row', href: HR.diff(root, f.path, { commit: hash }) }, gitBadge(String(f.status || 'M').charAt(0)),
        h('span', { class: 't' }, h('span', { class: 'n', text: f.path })), statEl(f.additions || 0, f.deletions || 0))))),
      h('div', { class: 'bar' }, fullBtn), full);
    const full40 = d.hash || hash, br = await loadBranches(root), cur = (br && br.current) || 'HEAD';
    node.querySelector('.card').before(h('div', { class: 'bar' },
      h('a', { class: 'btn sm', href: HR.compareRef(root, { base: full40, head: cur }) }, 'Compare with ' + cur),
      h('a', { class: 'btn sm', href: HR.compareRef(root, { base: full40, head: 'worktree' }) }, 'Compare with working tree'),
      h('button', { class: 'btn sm', type: 'button', onclick: (e) => { setCmpPick({ root, hash: full40, subject: (d.message || '').split('\n')[0].slice(0, 60) }); e.target.textContent = 'Selected'; toast('Commit remembered: press Compare on another commit in History'); } }, 'Select for compare')));
    return { node, crumbs: [{ label: rootName(root), href: HR.tree(root) }, { label: 'History', href: HR.log(root) }, { label: (d.hash || hash).slice(0, 8) }], title: 'Commit' };
  }

  // ---------- Search ----------
  async function vSearch(rt) {
    if (S.features.search === false) return { node: featOff('search'), crumbs: [{ label: 'Search' }] };
    const root = rt.root || defRoot(), q = rt.q;
    const query = h('input', { class: 'inp grow', type: 'search', name: 'q', placeholder: 'Search text', 'aria-label': 'Search text', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false' });
    query.value = q.get('q') || '';
    const opt = (k, label) => { const c = h('input', { type: 'checkbox' }); c.checked = q.get(k) === '1'; return [c, h('label', { class: 'chk' }, c, label)]; };
    const [reC, reL] = opt('regex', 'Regex'), [caC, caL] = opt('case', 'Match case'), [woC, woL] = opt('word', 'Whole word');
    const liveC = h('input', { type: 'checkbox' }); try { liveC.checked = localStorage.getItem('nib-search-live') !== '0'; } catch (e) { liveC.checked = true; }
    const liveL = h('label', { class: 'chk' }, liveC, 'Search as you type');
    const inc = h('input', { class: 'inp', placeholder: 'Include glob (e.g. *.rs)', 'aria-label': 'Include glob', autocapitalize: 'off' }); inc.value = q.get('include') || '';
    const exc = h('input', { class: 'inp', placeholder: 'Exclude glob', 'aria-label': 'Exclude glob', autocapitalize: 'off' }); exc.value = q.get('exclude') || '';
    const picker = rootPicker(root, (r) => HR.search(r));
    const out = h('div');
    let ctl = null, timer = 0;
    const params = () => ({ q: query.value, regex: reC.checked, case: caC.checked, word: woC.checked, include: inc.value, exclude: exc.value });
    async function run() {
      clearTimeout(timer);
      if (ctl) ctl.abort();
      const p = params();
      if (!node.isConnected) return;
      history.replaceState(null, '', HR.search(picker ? picker.value : root, p));
      if (!p.q) { out.replaceChildren(); return; }
      const my = (ctl = new AbortController());
      out.replaceChildren(h('p', { class: 'muted', role: 'status', text: 'Searching…' }));
      try {
        const d = await api('/api/search', { root, q: p.q, regex: p.regex ? 1 : 0, case: p.case ? 1 : 0, word: p.word ? 1 : 0, include: p.include, exclude: p.exclude }, undefined, my.signal);
        if (ctl === my) out.replaceChildren(...searchResults(root, d));
      } catch (e) { if (!e.aborted && ctl === my) out.replaceChildren(errorCard(e)); }
    }
    const later = () => { if (liveC.checked) { clearTimeout(timer); timer = setTimeout(run, 300); } };
    liveC.addEventListener('change', () => { try { localStorage.setItem('nib-search-live', liveC.checked ? '1' : '0'); } catch (e) { /* ignore */ } if (liveC.checked) later(); });
    for (const el of [query, inc, exc]) el.addEventListener('input', later);
    for (const el of [reC, caC, woC]) el.addEventListener('change', later);
    const form = h('form', { role: 'search', onsubmit: (e) => { e.preventDefault(); run(); } },
      h('div', { class: 'bar' }, picker, query, h('button', { class: 'btn pri', type: 'submit' }, icon('search'), 'Search')),
      h('div', { class: 'bar' }, reL, caL, woL, liveL), h('div', { class: 'cols2' }, inc, exc));
    const node = h('div', null, h('h1', { text: 'Search' }), form, out);
    if (q.get('q')) setTimeout(run, 0);
    return { node, crumbs: [{ label: rootName(root), href: HR.tree(root) }, { label: 'Search' }], title: 'Search' };
  }
  // results grouped by file: collapsible group (file name, dim folder, match count) with the hit rows below
  function searchResults(root, d) {
    const hits = d.hits || [], by = new Map();
    for (const x of hits) { if (!by.has(x.path)) by.set(x.path, []); by.get(x.path).push(x); }
    const groups = [...by].map(([p, hs]) => {
      const i = p.lastIndexOf('/');
      return h('details', { class: 'sgrp list', open: true },
        h('summary', { class: 'fhead', title: p }, h('span', { class: 'nm' }, i >= 0 ? h('span', { class: 'dir', text: p.slice(0, i + 1) }) : null, p.slice(i + 1)), h('span', { class: 'cnt', text: String(hs.reduce((a, x) => a + ((x.ms && x.ms.length) || 1), 0)) })),
        hs.map((x) => hitRow(root, x)));
    });
    const all = (open) => () => { for (const g of groups) g.open = open; };
    const nm = hits.reduce((a, x) => a + ((x.ms && x.ms.length) || 1), 0);
    const head = h('p', { class: 'note', role: 'status', text: nm + ' match(es) in ' + by.size + ' of ' + (d.files != null ? d.files : by.size) + ' file(s)' + (d.truncated ? ' – results truncated, refine your search' : '') });
    const bar = groups.length > 1 ? h('div', { class: 'bar' }, h('button', { class: 'btn sm', type: 'button', onclick: all(false) }, 'Collapse files'), h('button', { class: 'btn sm', type: 'button', onclick: all(true) }, 'Expand files')) : null;
    return [head, bar, ...groups].filter(Boolean);
  }
  // offsets from the server count characters (code points), so index by code point, not UTF-16 unit
  function hitRow(root, x) {
    const t = Array.from(String(x.text || '')), line = [];
    let at = 0;
    for (const [c1, n] of (x.ms || [[x.col || 1, x.mlen || 0]])) {
      const c = Math.max(at, Math.min(t.length, c1 - 1)), l = Math.min(n, t.length - c);
      if (l <= 0) continue;
      line.push(t.slice(at, c).join(''), h('mark', { text: t.slice(c, c + l).join('') })); at = c + l;
    }
    line.push(t.slice(at).join(''));
    return h('a', { class: 'hit', href: HR.file(root, x.path, { line: x.line }) }, h('span', { class: 'ln2', text: String(x.line) }), line);
  }

  // ---------- Compare ----------
  async function vCompare(rt) {
    if (S.features.compare === false) return { node: featOff('compare'), crumbs: [{ label: 'Compare' }] };
    const split = (v) => { const m = /^(r\d+):(.*)$/.exec(v || ''); return m ? { r: m[1], p: m[2] } : { r: defRoot(), p: v || '' }; };
    const a = split(rt.q.get('a')), b = split(rt.q.get('b'));
    const roots = S.info.roots;
    const side = (lbl, s) => {
      const sel = h('select', { class: 'inp', 'aria-label': lbl + ' root' }, roots.map((r) => h('option', { value: r.id, selected: r.id === s.r, text: r.name })));
      const inp = h('input', { class: 'inp grow', placeholder: 'path/relative/to/root', 'aria-label': lbl + ' file path', autocapitalize: 'off', spellcheck: 'false' }); inp.value = s.p;
      return { sel, inp, el: h('div', { class: 'card' }, h('strong', { text: lbl }), h('div', { class: 'bar' }, roots.length > 1 ? sel : null, inp)) };
    };
    const A = side('File A', a), B = side('File B', b);
    const out = h('div');
    const form = h('form', { onsubmit: (e) => { e.preventDefault(); location.hash = HR.compare(A.sel.value + ':' + A.inp.value, B.sel.value + ':' + B.inp.value); } },
      h('div', { class: 'cols2' }, A.el, B.el), h('div', { class: 'bar' }, h('button', { class: 'btn pri', type: 'submit' }, 'Compare')));
    if (a.p && b.p) {
      try {
        const d = await api('/api/compare', { rootA: a.r, pathA: a.p, rootB: b.r, pathB: b.p });
        out.append(h('p', { class: 'note' }, 'Result: ', statEl(d.additions || 0, d.deletions || 0)), diffControls(null), diffNotes(d), d.unified ? filesBlock(d.unified, d.hl) : h('p', { class: 'note', text: 'Files are identical.' }));
      } catch (e) { out.append(errorCard(e)); }
    }
    return { node: h('div', null, h('h1', { text: 'Compare two files' }), form, out), crumbs: [{ label: 'Home', href: HR.home() }, { label: 'Compare' }], title: 'Compare' };
  }

  // ---------- init ----------
  function init() {
    $('#back').append(icon('up'));
    $('#sheet-close').append(icon('x'));
    $('#sheet-close').addEventListener('click', closeSheet);
    $('#scrim').addEventListener('click', closeSheet);
    document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !$('#sheet').hidden) closeSheet(); });
    $('#theme').addEventListener('click', cycleTheme);
    window.addEventListener('hashchange', render);
    window.matchMedia('(min-width:900px)').addEventListener('change', applyCodePrefs);
    applyTheme();
    render();
  }
  init();
})();
