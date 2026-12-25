// The interface of the NAS: login window, frame (header bar, navigation, page, log panel) and routing. It only shows
// what the person logged in may use; the server checks every request anyway.

import { h, icon, clear, movable } from "./dom.js";
import { api, ApiError } from "./api.js";
import { initLanguage, t, lang, setLanguage } from "./i18n.js";
import * as fmt from "./format.js";
import { grid, button, dropdown, openDialog, notice, toast, pageBar, field } from "./components.js";
import { can, canAny, setMe, whoAmI } from "./perm.js";
import { splitter } from "./splitter.js";
import { totpSetup } from "./totp.js";
import * as home from "./pages/home.js";
import * as disks from "./pages/disks.js";
import * as shares from "./pages/shares.js";
import * as certs from "./pages/certs.js";
import * as users from "./pages/users.js";
import * as journal from "./pages/journal.js";
import * as settings from "./pages/settings.js";
import * as account from "./pages/account.js";
import * as terminal from "./pages/terminal.js";
import * as backups from "./pages/backups.js";
import * as schedule from "./pages/schedule.js";
import * as devices from "./pages/devices.js";
import * as firewall from "./pages/firewall.js";
import * as vpn from "./pages/vpn.js";
import * as ups from "./pages/ups.js";
import * as clock from "./pages/time.js";
import * as iscsi from "./pages/iscsi.js";
import * as links from "./pages/links.js";
import * as files from "./pages/files.js";
import { transfersButton } from "./explorer/transfers.js";
import { openExplorerWindow } from "./explorer/explorer.js";
import { openShellWindow } from "./term-window.js";
import { openPalette, refreshPalette } from "./palette.js";

const root = document.getElementById("app");

/**
 * Pages: what to fetch, how to show it, how often to refresh it by itself (ms, 0 = only on request), and what the
 * person needs to see it (any one of the permissions; none listed = everybody).
 */
const ROUTES = {
  "/": { label: "nav.home", icon: "home", need: ["home.view", "shares.stats"], load: home.load, render: home.render, refresh: 5000 },
  // the explorer keeps where it is after its name: #/files/Share/Folder/…
  "/files": { label: "nav.files", icon: "pc", need: ["files.browse"], load: files.load, render: files.render, refresh: 0, prefix: true },
  "/disks": { label: "nav.disks", icon: "disk", need: ["disks.view"], load: disks.load, render: disks.render, refresh: 5000 },
  "/shares": { label: "nav.shares", icon: "folder", need: ["shares.view"], load: shares.load, render: shares.render, refresh: 0 },
  "/users": { label: "nav.users", icon: "users", need: ["users.view"], load: users.load, render: users.render, refresh: 0 },
  "/devices": { label: "nav.devices", icon: "router", need: ["devices.view"], load: devices.load, render: devices.render, refresh: 10000 },
  "/links": { label: "nav.links", icon: "network", need: ["links.use"], load: links.load, render: links.render, refresh: 0 },
  "/backups": { label: "nav.backups", icon: "disk", need: ["backups.view"], load: backups.load, render: backups.render, refresh: 0 },
  "/schedule": { label: "nav.schedule", icon: "clock", need: ["schedule.view"], load: schedule.load, render: schedule.render, refresh: 0 },
  "/firewall": { label: "nav.firewall", icon: "block", need: ["firewall.view"], load: firewall.load, render: firewall.render, refresh: 0 },
  "/vpn": { label: "nav.vpn", icon: "network", need: ["vpn.view"], load: vpn.load, render: vpn.render, refresh: 10000 },
  "/ups": { label: "nav.ups", icon: "power", need: ["ups.view"], load: ups.load, render: ups.render, refresh: 15000 },
  "/time": { label: "nav.time", icon: "clock", need: ["time.view", "snmp.manage"], load: clock.load, render: clock.render, refresh: 0 },
  "/iscsi": { label: "nav.iscsi", icon: "disk", need: ["iscsi.view"], load: iscsi.load, render: iscsi.render, refresh: 0 },
  "/certs": { label: "nav.certs", icon: "lock", need: ["settings.view"], load: certs.load, render: certs.render, refresh: 0 },
  "/logs": { label: "nav.journal", icon: "list", need: ["logs.view"], load: journal.load, render: journal.render, refresh: 0 },
  "/settings": { label: "nav.settings", icon: "gear", need: ["settings.view"], load: settings.load, render: settings.render, refresh: 0 },
  "/terminal": { label: "nav.terminal", icon: "terminal", need: ["terminal.use"], load: terminal.load, render: terminal.render, refresh: 0 },
  "/account": { label: "nav.account", icon: "user", need: [], load: account.load, render: account.render, refresh: 0 },
};

const app = { health: null, hostname: "", timers: [], logOpen: readLogOpen(), logTab: "tasks" };

/** Is the tasks and logs panel unfolded? Remembered by this browser. */
function readLogOpen() {
  // on a phone it starts folded: it would take a third of the screen
  const narrow = typeof matchMedia === "function" && matchMedia("(max-width: 800px)").matches;
  try {
    const kept = localStorage.getItem("feroxd.log.open");
    return kept === null ? !narrow : kept !== "0";
  } catch {
    return !narrow;
  }
}

function setLogOpen(open) {
  app.logOpen = open;
  try {
    localStorage.setItem("feroxd.log.open", open ? "1" : "0");
  } catch {
    // the choice only lasts until the page is closed
  }
  const log = document.getElementById("log");
  if (log) drawLog(log);
}

function stopTimers() {
  app.shell = false;
  document.querySelector("dialog.palette")?.close();
  app.timers.forEach(clearInterval);
  app.timers = [];
}

function allowed(route) {
  return route.need.length === 0 || canAny(route.need);
}

/** What Ctrl+K finds: the pages, the shares and new windows. */
function search() {
  if (!app.shell) return;
  let shares = [];
  const entries = () => [
    ...Object.entries(ROUTES)
      .filter(([, route]) => allowed(route))
      .map(([path, route]) => ({ label: t(route.label), iconName: route.icon, run: () => (location.hash = `#${path}`) })),
    ...shares.flatMap((s) => [
      { label: s.name, iconName: "folder", run: () => (location.hash = `#/files/${encodeURIComponent(s.name)}`) },
      { label: `${s.name} – ${t("files.open_window")}`, iconName: "maximize", run: () => openExplorerWindow(s.name) },
    ]),
    ...(can("terminal.use") ? [{ label: `${t("nav.terminal")} – ${t("terminal.window")}`, iconName: "terminal", run: openShellWindow }] : []),
  ];
  openPalette(entries);
  if (can("files.browse")) api.myShares().then((list) => ((shares = list), refreshPalette()), () => {});
}

document.addEventListener("keydown", (e) => {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k" && app.shell) {
    e.preventDefault();
    search();
  }
});

function firstAllowedPath() {
  const entry = Object.entries(ROUTES).find(([, route]) => allowed(route));
  return entry ? entry[0] : "/account";
}

// -------------------------------------------------------------------------------------------------- boot

async function boot() {
  initLanguage();
  document.title = "Feroxd";
  clear(root).append(h("p", { class: "boot" }, t("app.connecting")));
  try {
    app.health = await api.health();
  } catch {
    showUnreachable();
    return;
  }
  // a one-time link (#/link/TOKEN) is answered whatever the state of the login
  const link = location.hash.match(/^#\/link\/([0-9a-f]{64})$/);
  if (link) {
    showRedeem(link[1]);
    return;
  }
  try {
    // anybody logged in can ask who they are; without a login everybody is the administrator
    const [me, catalog] = await Promise.all([api.me(), api.permissions()]);
    setMe(me, catalog);
    app.hostname = me.hostname || "";
    if (me.must_enroll) showEnrollment();
    else showApp();
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) showLogin();
    else showUnreachable();
  }
}

function showUnreachable() {
  stopTimers();
  clear(root).append(
    h("div", { class: "center" }, h("p", {}, t("app.unreachable")), button(t("app.retry"), { kind: "primary", onClick: boot })),
  );
}

document.addEventListener("feroxd:unauthorized", () => {
  if (app.health && app.health.auth === "password") showLogin();
});

const LANGUAGES = [
  ["en", "English"],
  ["fr", "Français"],
];

function languageMenu() {
  return dropdown(
    [lang().toUpperCase()],
    LANGUAGES.map(([code, name]) => ({
      label: name,
      checked: code === lang(),
      onClick: () => {
        if (code === lang()) return;
        setLanguage(code);
        boot();
      },
    })),
    { label: t("login.language") },
  );
}

// ------------------------------------------------------------------------------------------------- theme
// Light, dark, or as the system says. Remembered by this browser only; nothing is sent to the NAS.

const THEMES = [
  ["auto", "contrast"],
  ["light", "sun"],
  ["dark", "moon"],
];

function readTheme() {
  try {
    const saved = localStorage.getItem("feroxd.theme");
    return THEMES.some(([id]) => id === saved) ? saved : "auto";
  } catch {
    return "auto";
  }
}

function applyTheme(theme) {
  if (theme === "auto") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.setAttribute("data-theme", theme);
}

applyTheme(readTheme());

function themeMenu() {
  const current = readTheme();
  const shown = THEMES.find(([id]) => id === current)[1];
  return dropdown(
    [icon(shown)],
    THEMES.map(([id, iconName]) => ({
      label: t(`theme.${id}`),
      iconName,
      checked: id === current,
      onClick: () => {
        try {
          localStorage.setItem("feroxd.theme", id);
        } catch {
          // the choice still applies until the page is reloaded
        }
        applyTheme(id);
        // the button shows the new choice
        document.querySelector(".top .theme-slot")?.replaceChildren(themeMenu());
      },
    })),
    { label: t("theme.menu") },
  );
}

const POWER_ICON = { poweroff: "power", reboot: "refresh", suspend: "moon" };

/** The power menu: turn off, restart, sleep. Only for who may; each asks to confirm. */
function powerMenu(abilities) {
  if (!abilities.length) return null;
  const ask = (action) =>
    openDialog({
      title: t(`power.${action}.title`),
      body: notice("warn", "", t(`power.${action}.text`)),
      actions: [
        {
          label: t(`power.${action}`),
          kind: "danger",
          run: async () => {
            await api.power(action);
            toast(t(`power.${action}.sent`));
          },
        },
      ],
    });
  return dropdown(
    [icon("power")],
    abilities.map((action) => ({ label: t(`power.${action}`), iconName: POWER_ICON[action], onClick: () => ask(action) })),
    { label: t("power.menu") },
  );
}

// ------------------------------------------------------------------------------------------------- login

function showLogin(message = "") {
  stopTimers();
  const username = h("input", { id: "username", type: "text", autocomplete: "username", placeholder: "admin", autocapitalize: "none", spellcheck: "false" });
  const password = h("input", { id: "password", type: "password", autocomplete: "current-password", required: true });
  // asked only once the password is right, for an account that set up an authenticator
  const code = h("input", { id: "login-code", type: "text", inputmode: "numeric", autocomplete: "one-time-code", maxlength: "11", spellcheck: "false" });
  const codeRow = h("div", { class: "frow" }, h("label", { for: "login-code" }, t("login.code")), h("div", { class: "fcontrol" }, code));
  codeRow.hidden = true;
  const error = h("p", { class: "win-error", role: "alert" }, message);
  error.hidden = !message;
  const submit = h("button", { type: "submit", class: "btn primary" }, t("login.submit"));
  const language = h("select", { id: "language", "aria-label": t("login.language") }, [["en", "English"], ["fr", "Français"]].map(([code, name]) => h("option", { value: code }, name)));
  language.value = lang();
  language.addEventListener("change", () => {
    setLanguage(language.value);
    showLogin();
  });
  const form = h(
    "form",
    {
      class: "login-win",
      onsubmit: async (event) => {
        event.preventDefault();
        submit.disabled = true;
        error.hidden = true;
        try {
          const answer = await api.login(username.value.trim(), password.value, code.value.trim());
          if (answer && answer.totp) {
            codeRow.hidden = false;
            submit.disabled = false;
            code.focus();
            return;
          }
          boot();
        } catch (e) {
          error.textContent = e.status === 401 ? t("login.wrong") : e.status === 429 ? t("login.wait", { seconds: e.retryAfter || 60 }) : e.message;
          error.hidden = false;
          submit.disabled = false;
          if (codeRow.hidden) password.select();
          else code.select();
        }
      },
    },
    h("header", {}, h("img", { src: "/logo.svg", alt: "", width: "20", height: "20" }), h("h1", {}, `Feroxd – ${t("login.title")}`)),
    h(
      "div",
      { class: "win-body" },
      h("div", { class: "frow" }, h("label", { for: "username" }, t("login.username")), h("div", { class: "fcontrol" }, username)),
      h("div", { class: "frow" }, h("label", { for: "password" }, t("login.password")), h("div", { class: "fcontrol" }, password)),
      codeRow,
      h("div", { class: "frow" }, h("label", { for: "language" }, t("login.language")), h("div", { class: "fcontrol" }, language)),
      h("p", { class: "help" }, t("login.hint")),
    ),
    error,
    h("footer", {}, submit),
  );
  clear(root).append(h("div", { class: "login-bg" }, form));
  movable(form, form.querySelector("header"));
  username.focus();
}

/** Choosing a new password with a one-time link, without logging in. */
async function showRedeem(token) {
  stopTimers();
  const leave = (message) => {
    location.hash = "";
    if (message) toast(message);
    boot();
  };
  let info;
  try {
    info = await api.linkLook(token);
  } catch (e) {
    clear(root).append(h("div", { class: "login-bg" }, h("div", { class: "login-win" }, h("header", {}, h("h1", {}, `Feroxd – ${t("link.page_title")}`)), h("div", { class: "win-body" }, notice("error", "", e.status === 404 ? t("link.invalid") : e.message)), h("footer", {}, button(t("link.to_login"), { kind: "primary", onClick: () => leave() })))));
    return;
  }
  const first = h("input", { id: "link-pw1", type: "password", autocomplete: "new-password", required: true });
  const second = h("input", { id: "link-pw2", type: "password", autocomplete: "new-password", required: true });
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const submit = h("button", { type: "submit", class: "btn primary" }, t("link.choose"));
  const form = h(
    "form",
    {
      class: "login-win",
      onsubmit: async (event) => {
        event.preventDefault();
        error.hidden = true;
        if (first.value !== second.value) {
          error.textContent = t("account.password.differ");
          error.hidden = false;
          return;
        }
        submit.disabled = true;
        try {
          await api.linkRedeem(token, first.value);
          leave(t("link.done"));
        } catch (e) {
          error.textContent = e.message;
          error.hidden = false;
          submit.disabled = false;
        }
      },
    },
    h("header", {}, h("img", { src: "/logo.svg", alt: "", width: "20", height: "20" }), h("h1", {}, `Feroxd – ${t("link.page_title")}`)),
    h(
      "div",
      { class: "win-body" },
      h("div", { class: "frow" }, h("label", {}, t("login.username")), h("div", { class: "fcontrol" }, h("strong", {}, info.user))),
      field("link-pw1", t("account.password.new"), first, t("account.password.help", { min: info.password_min_length, max: info.password_max_length })),
      field("link-pw2", t("account.password.repeat"), second),
    ),
    error,
    h("footer", {}, submit),
  );
  clear(root).append(h("div", { class: "login-bg" }, form));
  movable(form, form.querySelector("header"));
  first.focus();
}

/** The one-time code is required of this account and not set up: nothing else is open until it is. */
function showEnrollment() {
  stopTimers();
  const form = h(
    "div",
    { class: "login-win" },
    h("header", {}, h("img", { src: "/logo.svg", alt: "", width: "20", height: "20" }), h("h1", {}, `Feroxd – ${t("totp.title")}`)),
    h("div", { class: "win-body" }, totpSetup(() => boot())),
    h("footer", {}, button(t("app.logout"), { onClick: logout })),
  );
  clear(root).append(h("div", { class: "login-bg" }, form));
  movable(form, form.querySelector("header"));
}

// ------------------------------------------------------------------------------------------------ frame

function userMenu() {
  const me = whoAmI();
  if (app.health.auth !== "password") return h("span", { class: "top-note" }, me.user);
  return dropdown(
    [icon("user"), h("span", { class: "who" }, me.user)],
    [
      { label: t("nav.account"), iconName: "user", href: "#/account" },
      { label: t("app.logout"), iconName: "logout", onClick: logout },
    ],
  );
}

async function logout() {
  try {
    await api.logout();
  } catch {
    // the session is dropped on screen anyway
  }
  showLogin();
}

/** The page the address asks for: its exact name, or a page that keeps more after its name (the explorer). */
/** Where the menu of the browser stays (selectors kept in a name: a call like closest("…") looks like a text). */
const BROWSER_MENU_PLACES = "input, textarea, select, [contenteditable], a[href], pre, code";

function routeKey(path) {
  if (ROUTES[path]) return path;
  return Object.keys(ROUTES).find((key) => ROUTES[key].prefix && path.startsWith(`${key}/`)) || null;
}

function currentRoute() {
  const path = (location.hash || "#/").slice(1) || "/";
  const key = routeKey(path);
  return key && allowed(ROUTES[key]) ? key : firstAllowedPath();
}

function showApp() {
  stopTimers();
  const top = h(
    "header",
    { class: "top" },
    h("a", { class: "brand", href: `#${firstAllowedPath()}` }, h("img", { src: "/logo.svg", alt: "", width: "24", height: "24" }), "Feroxd"),
    h("span", { class: "spacer" }),
    h("button", { type: "button", class: "btn", "aria-label": t("search.placeholder"), title: `${t("search.placeholder")} (Ctrl+K)`, onclick: search }, icon("search")),
    transfersButton(),
    languageMenu(),
    h("span", { class: "theme-slot" }, themeMenu()),
    userMenu(),
    h("span", { id: "power-slot" }),
  );
  const nav = h(
    "nav",
    { class: "nav", "aria-label": t("nav.server") },
    h(
      "ul",
      {},
      Object.entries(ROUTES)
        .filter(([, route]) => allowed(route))
        .map(([path, route]) => h("li", {}, h("a", { href: `#${path}`, dataset: { path } }, icon(route.icon), t(route.label)))),
    ),
  );
  const view = h("main", { class: "view", id: "page", tabindex: "-1" });
  // a right click on the page opens the menu of what was clicked (rows, the explorer, the disks), or nothing: the menu
  // of the browser only where it is useful (a field, a link, a selected text)
  view.addEventListener("contextmenu", (e) => {
    if (e.defaultPrevented) return;
    if (e.target.closest(BROWSER_MENU_PLACES) || String(window.getSelection() || "").trim()) return;
    e.preventDefault();
  });
  const showLog = can("logs.view");
  const log = h("section", { class: "log", id: "log", "aria-label": t("panel.tasks") });
  const shell = h("div", { class: `shell${showLog ? "" : " no-log"}` }, top, nav, view, showLog ? log : null);
  clear(root).append(shell);
  app.shell = true;
  // the navigation column and the log panel are resized with the mouse, and the sizes are remembered
  nav.append(splitter({ name: "nav", label: t("panel.resize_nav"), axis: "x", frame: shell, cssVar: "--nav-w", from: "start", min: 120, maxShare: 0.4, keep: 320, fallback: 180 }));
  app.logHandle = showLog ? splitter({ name: "log", label: t("panel.resize_log"), axis: "y", frame: shell, cssVar: "--log-h", from: "end", min: 90, maxShare: 0.75, keep: 220, fallback: 190, collapse: { isCollapsed: () => !app.logOpen, set: (folded) => setLogOpen(!folded) } }) : null;
  api.powerAbilities().then((p) => {
    const menu = powerMenu(p.actions || []);
    const slot = document.getElementById("power-slot");
    if (menu && slot) slot.replaceWith(menu);
  }).catch(() => {});
  window.onhashchange = openRoute;
  if (showLog) drawLog(log);
  openRoute();
  if (canAny(["home.view", "disks.view", "shares.manage"])) {
    refreshSummary();
    app.timers.push(setInterval(() => document.hidden || refreshSummary(), 10000));
  }
}

async function refreshSummary() {
  try {
    remember(await api.summary());
  } catch {
    // the page shows its own errors
  }
}

function remember(summary) {
  app.hostname = summary.hostname || app.hostname;
  const host = document.getElementById("top-host");
  if (host) host.textContent = app.hostname;
}

// -------------------------------------------------------------------------------------------------- pages

let routeToken = 0;

async function openRoute() {
  const path = currentRoute();
  const route = ROUTES[path];
  const page = document.getElementById("page");
  if (!page) return;
  const asked = (location.hash || "#/").slice(1) || "/";
  if (routeKey(asked) !== path) {
    // the page asked for is not for this person: go to the first one that is
    history.replaceState(null, "", `#${path}`);
  }
  document.querySelectorAll(".nav a").forEach((a) => {
    const active = a.dataset.path === path;
    a.classList.toggle("active", active);
    if (active) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  });
  const token = ++routeToken;
  const show = async (first) => {
    // the page asked for shows at once when its data is slow to come (a small NAS takes seconds for some), so that a
    // click is never left without an answer
    let shown = false;
    const waiting = first
      ? setTimeout(() => {
          if (token === routeToken && !shown) page.replaceChildren(h("div", { class: "page" }, pageBar(t(route.label)), h("p", { class: "muted pad" }, t("files.loading"))));
        }, 150)
      : 0;
    try {
      const data = await route.load();
      shown = true;
      clearTimeout(waiting);
      if (token !== routeToken) return;
      if (data && data.disks) remember(data);
      if (data && data.summary) remember(data.summary);
      // a page that refreshes by itself keeps the keyboard focus on the same thing
      const keep = page.contains(document.activeElement) && document.activeElement.dataset ? document.activeElement.dataset.focusKey : null;
      page.replaceChildren(route.render(data, { reload: () => show(false) }));
      if (keep) {
        const again = [...page.querySelectorAll("[data-focus-key]")].find((el) => el.dataset.focusKey === keep);
        if (again) again.focus({ preventScroll: true });
      }
      if (first) document.title = `${t(route.label)} – Feroxd`;
    } catch (e) {
      shown = true;
      clearTimeout(waiting);
      if (token !== routeToken || (e instanceof ApiError && e.status === 401)) return;
      page.replaceChildren(h("div", { class: "page" }, h("p", { class: "win-error" }, e.status === 403 ? t("err.forbidden") : e.message)));
    }
  };
  await show(true);
  if (route.refresh) {
    const timer = setInterval(() => {
      if (token !== routeToken) clearInterval(timer);
      else if (!document.hidden) show(false);
    }, route.refresh);
    app.timers.push(timer);
  }
}

// ------------------------------------------------------------------------------------------------ log panel

function drawLog(log) {
  const tabs = [
    ["tasks", "panel.tasks"],
    ["journal", "panel.journal"],
  ];
  const body = h("div", { class: "log-body" });
  const bar = h(
    "div",
    { class: "log-bar" },
    h(
      "div",
      { class: "tabs", role: "tablist" },
      tabs.map(([key, label]) =>
        h(
          "button",
          {
            type: "button",
            role: "tab",
            class: `tab${app.logTab === key ? " active" : ""}`,
            "aria-selected": String(app.logTab === key),
            onclick: () => {
              app.logTab = key;
              setLogOpen(true);
            },
          },
          t(label),
        ),
      ),
    ),
    h(
      "button",
      {
        type: "button",
        class: "btn",
        "aria-expanded": String(app.logOpen),
        "aria-label": t("panel.toggle"),
        onclick: () => {
          setLogOpen(!app.logOpen);
        },
      },
      icon("chevron"),
    ),
  );
  log.classList.toggle("collapsed", !app.logOpen);
  // the handle stays where it is: taking it out of the page would end a drag that is going on
  [...log.children].forEach((child) => child !== app.logHandle && child.remove());
  log.prepend(bar, ...(app.logOpen ? [body] : []));
  if (app.logHandle && !log.contains(app.logHandle)) log.append(app.logHandle);
  if (app.logOpen) fillLog(body);
}

async function fillLog(body) {
  try {
    if (app.logTab === "tasks") body.replaceChildren(taskTable(await api.tasks()));
    else body.replaceChildren(journal.table(await api.journal(100)));
  } catch (e) {
    if (!(e instanceof ApiError && (e.status === 401 || e.status === 403))) body.replaceChildren(h("p", { class: "win-error" }, e.message));
  }
}

function taskTable(tasks) {
  return grid(
    [
      { title: t("tasks.started"), cell: (x) => fmt.time(x.started), class: "nowrap" },
      { title: t("tasks.finished"), cell: (x) => (x.finished ? fmt.time(x.finished) : ""), class: "nowrap" },
      { title: t("tasks.title"), cell: (x) => [x.title, x.detail ? h("div", { class: "muted small" }, x.detail) : null] },
      {
        title: t("tasks.state"),
        cell: (x) => h("span", { class: `lvl ${x.state === "failed" ? "error" : x.state === "stopped" ? "warn" : "info"}` }, t(`tasks.state.${x.state}`)),
      },
    ],
    [...tasks].reverse(),
    { empty: t("tasks.empty") },
  );
}

// The panel follows what happens, without waiting for the next click.
setInterval(() => {
  const body = document.querySelector("#log .log-body");
  if (body && app.logOpen && !document.hidden) fillLog(body);
}, 5000);

boot();
