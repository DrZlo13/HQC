(() => {
  var values = {};
  var live = true;
  var subs = [];
  var waiting = {};
  var lastH = -1;
  var framePending = false;
  var up = (m) => parent.postMessage(Object.assign({ hqc: 1 }, m), "*");
  var esc = (k) => CSS.escape(String(k));
  var hqc = (window.hqc = {
    get values() { return values; },
    onSet(fn) { if (typeof fn === "function") subs.push(fn); },
    send(id) { up({ type: "press", id: String(id) }); },
  });
  function put(el, v) {
    if (el.tagName === "IMG") {
      if (typeof v === "string" && v) el.src = v; else el.removeAttribute("src");
    } else if (el.classList.contains("hqc-progress")) {
      var i = el.firstElementChild || el.appendChild(document.createElement("i"));
      el.style.setProperty("--hqc-p", Math.max(0, Math.min(1, +v || 0)) * 100 + "%");
      i.style.width = "";
    } else if (el.classList.contains("hqc-mark")) {
      el.dataset.state = v == null ? "" : String(v);
    } else if (el.classList.contains("hqc-log")) {
      var lines = Array.isArray(v) ? v : v == null ? [] : [v];
      var max = +el.dataset.hqcMax || lines.length;
      el.textContent = "";
      lines.slice(-max).forEach((t) => {
        var d = document.createElement("div");
        d.textContent = typeof t === "string" ? t : JSON.stringify(t);
        el.append(d);
      });
    } else {
      el.textContent = v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v);
    }
  }
  function render(keys) {
    keys.forEach((k) => {
      document.querySelectorAll('[data-hqc="' + esc(k) + '"]').forEach((el) => put(el, values[k]));
      document.querySelectorAll('[data-hqc-show="' + esc(k) + '"]').forEach((el) => { el.hidden = !values[k]; });
    });
  }
  function buttons() {
    document.querySelectorAll("[data-hqc-send]").forEach((b) => {
      b.disabled = !live || waiting[b.dataset.hqcSend] > 0;
    });
  }
  function apply(changes, full) {
    var keys = Object.keys(changes);
    if (full) {
      keys = Object.keys(values).concat(keys);
      values = {};
    }
    Object.keys(changes).forEach((k) => {
      if (changes[k] === null) delete values[k]; else values[k] = changes[k];
    });
    render(keys);
    subs.forEach((fn) => { try { fn(changes, values); } catch (e) { console.error(e); } });
    schedule();
  }
  function theme(vars) {
    var r = document.documentElement;
    Object.keys(vars || {}).forEach((k) => {
      if (k === "color-scheme") r.style.colorScheme = vars[k]; else r.style.setProperty(k, vars[k]);
    });
  }
  // The height of what the page draws, not of the document: a body with `min-height: 100vh`
  // would grow with every height it reports.
  function measure() {
    framePending = false;
    var top = Infinity, bottom = 0;
    Array.from(document.body.children).forEach((el) => {
      if (/^(SCRIPT|STYLE)$/.test(el.tagName)) return;
      var r = el.getBoundingClientRect();
      if (!r.height && !r.width) return;
      top = Math.min(top, r.top);
      bottom = Math.max(bottom, r.bottom);
    });
    var cs = getComputedStyle(document.body);
    var h = bottom > top ? Math.ceil(bottom - top + parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom)) : 0;
    if (h !== lastH) { lastH = h; up({ type: "height", h: h }); }
  }
  function schedule() {
    if (framePending) return;
    framePending = true;
    requestAnimationFrame(measure);
  }
  function handle(m) {
    if (m.type === "init") {
      live = m.live !== false;
      theme(m.theme && m.theme.vars ? m.theme.vars : m.theme);
      values = {};
      apply(m.values || {}, true);
      document.body.classList.add("hqc-ready");
      buttons();
    } else if (m.type === "set") {
      apply(m.values || {}, !!m.full);
    } else if (m.type === "theme") {
      theme(m.vars);
    } else if (m.type === "pressed") {
      if (waiting[m.id] > 0) waiting[m.id]--;
      buttons();
    }
    schedule();
  }
  addEventListener("message", (e) => {
    var m = e.data;
    if (e.source !== parent || !m || m.hqc !== 1) return;
    if (!/^(init|set|theme|pressed)$/.test(m.type)) return;
    // One ack per message taken, after the page's own handlers ran, also when one throws: a page
    // that hangs in one never sends it, which is how the client tells a hung frame from a slow
    // one.
    try { handle(m); } finally { up({ type: "ack" }); }
  });
  document.addEventListener("click", (e) => {
    var b = e.target.closest && e.target.closest("[data-hqc-send]");
    if (!b || b.disabled) return;
    var id = b.dataset.hqcSend;
    waiting[id] = (waiting[id] || 0) + 1;
    buttons();
    hqc.send(id);
  });
  document.addEventListener("DOMContentLoaded", () => {
    new ResizeObserver(schedule).observe(document.body);
    schedule();
  });
})();
