// Mermaid frame (runs in a sandboxed, opaque-origin iframe; no network, CSP script-src 'self').
// Protocol: parent -> {id, src, theme}; frame -> {id, ok, height, error?}. Only messages from window.parent.
(function () {
  'use strict';
  var MAX_SRC = 100 * 1024, WATCHDOG_MS = 10000;
  var parentWin = window.parent, out = document.getElementById('out'), seq = 0, queue = Promise.resolve();
  function post(m) { try { parentWin.postMessage(m, '*'); } catch (e) { /* parent gone */ } }
  function height() { return Math.ceil(out.getBoundingClientRect().height) + (document.documentElement.scrollWidth > document.documentElement.clientWidth ? 16 : 0); }
  function clean(rid) {
    var n = document.getElementById(rid); if (n && n.parentNode) n.parentNode.removeChild(n);
    n = document.getElementById('d' + rid); if (n && n.parentNode) n.parentNode.removeChild(n);
  }
  function msg(e) { var s = String((e && e.message) || e || 'render failed'); return s.length > 2000 ? s.slice(0, 2000) + '…' : s; }
  async function run(id, src, theme) {
    var rid = 'mmd' + (++seq), timer = 0;
    try {
      if (typeof mermaid === 'undefined') throw new Error('mermaid library did not load');
      mermaid.initialize({ startOnLoad: false, securityLevel: 'strict', theme: theme });
      var timeout = new Promise(function (_, rej) { timer = setTimeout(function () { rej(new Error('render timed out after 10 s')); }, WATCHDOG_MS); });
      var r = await Promise.race([mermaid.render(rid, src), timeout]);
      clearTimeout(timer);
      out.innerHTML = r.svg; // SVG produced and sanitised by mermaid (strict); inert here: no scripts allowed by CSP, no network
      post({ id: id, ok: true, height: height() });
    } catch (e) {
      clearTimeout(timer); clean(rid);
      out.textContent = '';
      post({ id: id, ok: false, height: 0, error: msg(e) });
    }
  }
  window.addEventListener('message', function (ev) {
    if (ev.source !== parentWin) return; // opaque origin: identity of the sender window is the check
    var d = ev.data;
    if (!d || typeof d !== 'object') return;
    var id = d.id;
    if (typeof id !== 'number' && !(typeof id === 'string' && id.length <= 64)) return;
    if (typeof d.src !== 'string') { post({ id: id, ok: false, height: 0, error: 'invalid message' }); return; }
    if (d.src.length > MAX_SRC) { post({ id: id, ok: false, height: 0, error: 'diagram source is larger than 100 KB' }); return; }
    var theme = d.theme === 'dark' ? 'dark' : 'default';
    document.documentElement.style.colorScheme = theme === 'dark' ? 'dark' : 'light';
    queue = queue.then(function () { return run(id, d.src, theme); });
  });
})();
