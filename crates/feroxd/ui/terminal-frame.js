// The terminal (xterm.js) on a shell of the machine, run as the Linux account of the person. The browser sends what is
// typed and asks, in a request that waits, for what the shell wrote after the last byte it has (see terminal.rs).
// This page is shown in a frame of the interface (see pages/terminal.js).

import { h } from "./dom.js";
import { t, initLanguage } from "./i18n.js";

const KEPT = "feroxd.terminal";
// a session opened by the window that holds this frame (an SSH connection): that window ends it too
const GIVEN = (new URLSearchParams(location.search).get("session") || "").match(/^[0-9a-f]{32}$/)?.[0] || null;
const XTERM = "/vendor/xterm.mjs.gz";
const FIT = "/vendor/addon-fit.mjs";

initLanguage();
// the theme of the interface, as the person chose it
try {
  const theme = localStorage.getItem("feroxd.theme");
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
} catch {
  // the system's own
}

async function call(method, path, body, raw = false) {
  const init = { method, credentials: "same-origin", headers: {} };
  if (body !== undefined) {
    init.headers["content-type"] = raw ? "application/octet-stream" : "application/json";
    init.body = raw ? body : JSON.stringify(body);
  }
  const r = await fetch(path, init);
  if (r.status === 401) parent.dispatchEvent(new Event("feroxd:unauthorized"));
  return r;
}

const screen = document.getElementById("term-screen");
const bar = document.getElementById("term-bar");
const keys = document.getElementById("term-keys");
const ctrlKey = h("button", { type: "button", class: "btn", "aria-pressed": "false" }, "Ctrl");

let term = null;
let fit = null;
let id = null;
let from = 0;
let sticky = false;
let chain = Promise.resolve();
let generation = 0;

const say = (text, colour = 33) => term?.write(`\r\n\x1b[${colour}m[${text}]\x1b[0m\r\n`);

function send(text) {
  const bytes = typeof text === "string" ? new TextEncoder().encode(text) : text;
  const mine = id;
  chain = chain.then(() => call("POST", `/api/terminal/${mine}/input`, bytes, true).catch(() => {}));
}

function type(text) {
  if (sticky && text.length === 1) {
    const code = text.toUpperCase().charCodeAt(0);
    if (code >= 64 && code <= 95) text = String.fromCharCode(code - 64);
    sticky = false;
    ctrlKey.setAttribute("aria-pressed", "false");
  }
  if (id) send(text);
}

function forget() {
  if (GIVEN) {
    id = null;
    window.frameElement?.dispatchEvent(new Event("feroxd:ended"));
    return;
  }
  try {
    sessionStorage.removeItem(KEPT);
  } catch {
    // nothing was kept
  }
  id = null;
}

async function pump(mine) {
  let failures = 0;
  while (mine === generation) {
    try {
      const r = await call("GET", `/api/terminal/${id}?from=${from}`);
      if (r.status === 404) {
        say(t("terminal.ended"));
        forget();
        return;
      }
      if (!r.ok) throw new Error(String(r.status));
      failures = 0;
      const start = Number(r.headers.get("x-from") || from);
      const data = new Uint8Array(await r.arrayBuffer());
      if (mine !== generation) return;
      if (start > from) term.write("\r\n\x1b[33m[…]\x1b[0m\r\n");
      from = start + data.length;
      if (data.length) term.write(data);
      if (r.headers.get("x-closed") === "1") {
        say(t("terminal.ended"));
        forget();
        return;
      }
    } catch {
      failures += 1;
      if (failures > 6) {
        say(t("terminal.lost"), 31);
        return;
      }
      await new Promise((ok) => setTimeout(ok, 1000 * failures));
    }
  }
}

async function resize() {
  if (!fit) return;
  fit.fit();
  if (id) await call("POST", `/api/terminal/${id}/size`, { cols: term.cols, rows: term.rows }).catch(() => {});
}

async function start() {
  if (!term) {
    const [{ Terminal }, { FitAddon }] = await Promise.all([import(XTERM), import(FIT)]);
    term = new Terminal({ cursorBlink: true, fontSize: 14, fontFamily: "Consolas, Menlo, 'DejaVu Sans Mono', monospace", scrollback: 5000, theme: { background: "#1b1d1f", foreground: "#e6e6e6" } });
    fit = new FitAddon();
    term.loadAddon(fit);
    term.open(screen);
    term.onData(type);
    term.onBinary((s) => id && send(Uint8Array.from(s, (c) => c.charCodeAt(0))));
    new ResizeObserver(() => resize()).observe(screen);
  }
  fit.fit();
  const mine = ++generation;
  from = 0;
  let kept = null;
  if (GIVEN) id = GIVEN;
  else try {
    kept = sessionStorage.getItem(KEPT);
  } catch {
    // not kept
  }
  if (kept) {
    // the page was reloaded: the shell is still there
    const r = await call("GET", `/api/terminal/${kept}?from=0`);
    if (r.ok) id = kept;
  }
  if (!id) {
    const r = await call("POST", "/api/terminal", { cols: term.cols, rows: term.rows });
    const body = await r.json().catch(() => ({}));
    if (!r.ok) {
      say(body.error || t("err.generic"), 31);
      return;
    }
    id = body.id;
    try {
      sessionStorage.setItem(KEPT, id);
    } catch {
      // not kept
    }
  }
  await resize();
  term.focus();
  pump(mine);
}

async function stop() {
  generation += 1;
  if (id) await call("DELETE", `/api/terminal/${id}`).catch(() => {});
  forget();
  say(t("terminal.ended"));
}

// a path dropped on the terminal is typed there; nothing presses Enter
window.frameElement?.addEventListener("feroxd:insert", (e) => {
  type(e.detail);
  term?.focus();
});

if (GIVEN) bar.remove();
bar.append(
  h("button", { type: "button", class: "btn", onclick: async () => { await stop(); term?.reset(); await start(); } }, t("terminal.new")),
  h("button", { type: "button", class: "btn", onclick: () => stop() }, t("terminal.close")),
  h("button", { type: "button", class: "btn", onclick: () => window.frameElement?.dispatchEvent(new Event("feroxd:window", { bubbles: true })) }, t("terminal.window")),
);
ctrlKey.addEventListener("click", () => {
  sticky = !sticky;
  ctrlKey.setAttribute("aria-pressed", String(sticky));
  term?.focus();
});
keys.append(ctrlKey);
for (const [label, text] of [["Esc", "\x1b"], ["Tab", "\t"], ["↑", "\x1b[A"], ["↓", "\x1b[B"], ["←", "\x1b[D"], ["→", "\x1b[C"], ["|", "|"], ["~", "~"], ["/", "/"], ["-", "-"]]) {
  keys.append(h("button", { type: "button", class: "btn", onclick: () => { type(text); term?.focus(); } }, label));
}

start();
