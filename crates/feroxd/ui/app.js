// The interface of the NAS: login window, frame (header bar, navigation, page, log panel) and routing. It only shows
// what the person logged in may use; the server checks every request anyway.

import { h, icon, clear } from "./dom.js";
import { api, ApiError } from "./api.js";
import { initLanguage, t, lang, setLanguage, otherLanguage } from "./i18n.js";
import * as fmt from "./format.js";
import { grid, button } from "./components.js";
import { can, canAny, setMe, whoAmI } from "./perm.js";
import { splitter } from "./splitter.js";
import * as home from "./pages/home.js";
import * as disks from "./pages/disks.js";
import * as shares from "./pages/shares.js";
import * as users from "./pages/users.js";
import * as journal from "./pages/journal.js";
import * as settings from "./pages/settings.js";
import * as account from "./pages/account.js";

const root = document.getElementById("app");

/**
 * Pages: what to fetch, how to show it, how often to refresh it by itself (ms, 0 = only on request), and what the
 * person needs to see it (any one of the permissions; none listed = everybody).
 */
const ROUTES = {
  "/": { label: "nav.home", icon: "home", need: ["home.view"], load: home.load, render: home.render, refresh: 5000 },
  "/disks": { label: "nav.disks", icon: "disk", need: ["disks.view"], load: disks.load, render: disks.render, refresh: 5000 },
  "/shares": { label: "nav.shares", icon: "folder", need: ["shares.view"], load: shares.load, render: shares.render, refresh: 0 },
  "/users": { label: "nav.users", icon: "users", need: ["users.view"], load: users.load, render: users.render, refresh: 0 },
  "/journal": { label: "nav.journal", icon: "list", need: ["logs.view"], load: journal.load, render: journal.render, refresh: 0 },
  "/settings": { label: "nav.settings", icon: "gear", need: ["settings.view"], load: settings.load, render: settings.render, refresh: 0 },
  "/account": { label: "nav.account", icon: "user", need: [], load: account.load, render: account.render, refresh: 0 },
};

const app = { health: null, hostname: "", timers: [], logOpen: true, logTab: "tasks" };

function stopTimers() {
  app.timers.forEach(clearInterval);
  app.timers = [];
}

function allowed(route) {
  return route.need.length === 0 || canAny(route.need);
}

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
  try {
    // anybody logged in can ask who they are; without a login everybody is the administrator
    const [me, catalog] = await Promise.all([api.me(), api.permissions()]);
    setMe(me, catalog);
    app.hostname = me.hostname || "";
    showApp();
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

function languageButton() {
  return button(otherLanguage().toUpperCase(), {
    onClick: () => {
      setLanguage(otherLanguage());
      boot();
    },
  });
}

// ------------------------------------------------------------------------------------------------- login

function showLogin(message = "") {
  stopTimers();
  const username = h("input", { id: "username", type: "text", autocomplete: "username", placeholder: "admin", autocapitalize: "none", spellcheck: "false" });
  const password = h("input", { id: "password", type: "password", autocomplete: "current-password", required: true });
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
          await api.login(username.value.trim(), password.value);
          boot();
        } catch (e) {
          error.textContent = e.status === 401 ? t("login.wrong") : e.status === 429 ? t("login.wait", { seconds: e.retryAfter || 60 }) : e.message;
          error.hidden = false;
          submit.disabled = false;
          password.select();
        }
      },
    },
    h("header", {}, h("img", { src: "/logo.svg", alt: "", width: "20", height: "20" }), h("h1", {}, `Feroxd – ${t("login.title")}`)),
    h(
      "div",
      { class: "win-body" },
      h("div", { class: "frow" }, h("label", { for: "username" }, t("login.username")), h("div", { class: "fcontrol" }, username)),
      h("div", { class: "frow" }, h("label", { for: "password" }, t("login.password")), h("div", { class: "fcontrol" }, password)),
      h("div", { class: "frow" }, h("label", { for: "language" }, t("login.language")), h("div", { class: "fcontrol" }, language)),
      h("p", { class: "help" }, t("login.hint")),
    ),
    error,
    h("footer", {}, submit),
  );
  clear(root).append(h("div", { class: "login-bg" }, form));
  username.focus();
}

// ------------------------------------------------------------------------------------------------ frame

function userMenu() {
  const me = whoAmI();
  if (app.health.auth !== "password") return h("span", { class: "top-note" }, me.user);
  const list = h(
    "ul",
    { role: "menu" },
    h("li", {}, h("a", { class: "menu-link", href: "#/account", role: "menuitem" }, icon("user"), t("nav.account"))),
    h("li", {}, h("button", { type: "button", role: "menuitem", onclick: logout }, icon("logout"), t("app.logout"))),
  );
  list.hidden = true;
  const toggle = h("button", { type: "button", class: "btn", "aria-haspopup": "true", "aria-expanded": "false" }, icon("user"), me.user, icon("chevron"));
  toggle.addEventListener("click", (e) => {
    e.stopPropagation();
    list.hidden = !list.hidden;
    toggle.setAttribute("aria-expanded", String(!list.hidden));
  });
  document.addEventListener("click", () => {
    list.hidden = true;
    toggle.setAttribute("aria-expanded", "false");
  });
  return h("div", { class: "menu" }, toggle, list);
}

async function logout() {
  try {
    await api.logout();
  } catch {
    // the session is dropped on screen anyway
  }
  showLogin();
}

function currentRoute() {
  const path = (location.hash || "#/").slice(1) || "/";
  const route = ROUTES[path];
  return route && allowed(route) ? path : firstAllowedPath();
}

function showApp() {
  stopTimers();
  const top = h(
    "header",
    { class: "top" },
    h("a", { class: "brand", href: `#${firstAllowedPath()}` }, h("img", { src: "/logo.svg", alt: "", width: "24", height: "24" }), "Feroxd"),
    h("span", { class: "top-host", id: "top-host" }, app.hostname),
    h("span", { class: "spacer" }),
    languageButton(),
    userMenu(),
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
  const showLog = can("logs.view");
  const log = h("section", { class: "log", id: "log", "aria-label": t("panel.tasks") });
  const shell = h("div", { class: `shell${showLog ? "" : " no-log"}` }, top, nav, view, showLog ? log : null);
  clear(root).append(shell);
  // the navigation column and the log panel are resized with the mouse, and the sizes are remembered
  nav.append(splitter({ name: "nav", label: t("panel.resize_nav"), axis: "x", frame: shell, cssVar: "--nav-w", from: "start", min: 120, maxShare: 0.4, keep: 320, fallback: 180 }));
  app.logHandle = showLog ? splitter({ name: "log", label: t("panel.resize_log"), axis: "y", frame: shell, cssVar: "--log-h", from: "end", min: 90, maxShare: 0.75, keep: 220, fallback: 190 }) : null;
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
  if ((location.hash || "#/").slice(1) !== path && !((location.hash || "") === "" && path === "/")) {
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
    try {
      const data = await route.load();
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
              app.logOpen = true;
              drawLog(log);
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
          app.logOpen = !app.logOpen;
          drawLog(log);
        },
      },
      icon("chevron"),
    ),
  );
  log.classList.toggle("collapsed", !app.logOpen);
  log.replaceChildren(bar, ...(app.logOpen ? [body] : []), ...(app.logHandle ? [app.logHandle] : []));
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
