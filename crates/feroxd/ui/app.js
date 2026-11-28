// The interface: login window, frame (header, resource tree, node view with its menu, log panel) and routing.

import { h, icon, clear } from "./dom.js";
import { api, ApiError } from "./api.js";
import { initLanguage, t, lang, setLanguage, otherLanguage } from "./i18n.js";
import * as fmt from "./format.js";
import { grid, button } from "./components.js";
import * as dashboard from "./pages/dashboard.js";
import * as disks from "./pages/disks.js";
import * as shares from "./pages/shares.js";
import * as journal from "./pages/journal.js";

const root = document.getElementById("app");

/** Pages: what to fetch, how to show it, and how often to refresh it by itself (ms, 0 = only on request). */
const ROUTES = {
  "/": { label: "nav.dashboard", icon: "dashboard", load: api.summary, render: dashboard.render, refresh: 10000 },
  "/disks": { label: "nav.disks", icon: "disk", load: api.summary, render: disks.render, refresh: 0 },
  "/shares": { label: "nav.shares", icon: "folder", load: shares.load, render: shares.render, refresh: 0 },
  "/journal": { label: "nav.journal", icon: "list", load: journal.load, render: journal.render, refresh: 0 },
};

const app = { health: null, hostname: "", disks: [], timers: [], logOpen: true, logTab: "tasks" };

function stopTimers() {
  app.timers.forEach(clearInterval);
  app.timers = [];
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
  if (app.health.auth === "none") {
    showApp();
    return;
  }
  try {
    await api.summary();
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
          await api.login(password.value);
          showApp();
        } catch (e) {
          error.textContent = e.status === 401 ? t("login.wrong") : e.status === 429 ? t("login.wait", { seconds: e.retryAfter || 60 }) : e.message;
          error.hidden = false;
          submit.disabled = false;
          password.select();
        }
      },
    },
    h("header", {}, h("img", { src: "/logo.svg", alt: "", width: "22", height: "22" }), h("h1", {}, `Feroxd – ${t("login.title")}`)),
    h(
      "div",
      { class: "win-body" },
      h("div", { class: "frow" }, h("label", { for: "password" }, t("login.password")), h("div", { class: "fcontrol" }, password)),
      h("div", { class: "frow" }, h("label", { for: "language" }, t("login.language")), h("div", { class: "fcontrol" }, language)),
      h("p", { class: "help" }, t("login.hint")),
    ),
    error,
    h("footer", {}, submit),
  );
  clear(root).append(h("div", { class: "login-bg" }, form));
  password.focus();
}

// ------------------------------------------------------------------------------------------------ frame

function userMenu() {
  if (app.health.auth !== "password") return h("span", { class: "muted" }, t("app.user"));
  const list = h("ul", { role: "menu" }, h("li", {}, h("button", { type: "button", role: "menuitem", onclick: logout }, icon("logout"), t("app.logout"))));
  list.hidden = true;
  const toggle = h("button", { type: "button", class: "btn", "aria-haspopup": "true", "aria-expanded": "false" }, icon("user"), t("app.user"), icon("chevron"));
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
  return ROUTES[path] ? path : "/";
}

function showApp() {
  stopTimers();
  const top = h(
    "header",
    { class: "top" },
    h("a", { class: "brand", href: "#/" }, h("img", { src: "/logo.svg", alt: "", width: "26", height: "26" }), "Feroxd", h("small", {}, "NAS")),
    h("span", { class: "spacer" }),
    languageButton(),
    userMenu(),
  );
  const tree = h("nav", { class: "tree", "aria-label": t("tree.title") }, h("header", {}, t("tree.title")), h("div", { class: "tree-body", id: "tree-body" }));
  const menu = h(
    "nav",
    { class: "sidemenu", "aria-label": t("nav.server") },
    h(
      "ul",
      {},
      Object.entries(ROUTES).map(([path, route]) => h("li", {}, h("a", { href: `#${path}`, dataset: { path } }, icon(route.icon), t(route.label)))),
    ),
  );
  const bar = h("div", { class: "nodebar" }, h("h2", { id: "node-title" }, t("node.title", { name: app.hostname })));
  const view = h("main", { class: "view", id: "page", tabindex: "-1" });
  const log = h("section", { class: "log", id: "log", "aria-label": t("panel.tasks") });
  clear(root).append(h("div", { class: "shell" }, top, tree, h("div", { class: "main" }, bar, menu, view), log));
  window.onhashchange = openRoute;
  drawTree();
  drawLog(log);
  openRoute();
  refreshSummary();
  app.timers.push(setInterval(() => document.hidden || refreshSummary(), 10000));
}

async function refreshSummary() {
  try {
    const summary = await api.summary();
    remember(summary);
  } catch {
    // the page shows its own errors; the tree just keeps what it had
  }
}

function remember(summary) {
  app.hostname = summary.hostname || "";
  app.disks = summary.disks.map((d) => ({ name: d.name, protected: d.protected }));
  const title = document.getElementById("node-title");
  if (title) title.textContent = t("node.title", { name: app.hostname || t("app.unknown") });
  drawTree();
}

/** The resource tree: the server, its node, and the disks of the node. */
function drawTree() {
  const body = document.getElementById("tree-body");
  if (!body) return;
  const path = currentRoute();
  const item = (depth, iconName, label, href, extra, active = false) =>
    h("li", {}, h("a", { href, class: active ? "active" : "", style: { "--depth": depth } }, icon(iconName), h("span", {}, label), extra));
  clear(body).append(
    h(
      "ul",
      {},
      item(0, "server", t("tree.root"), "#/", null),
      item(1, "server", app.hostname || t("app.unknown"), "#/", h("span", { class: "dot", "aria-hidden": "true" }), path === "/"),
      ...app.disks.map((d) => item(2, "disk", d.name, "#/disks", d.protected ? h("span", { class: "lock" }, icon("lock", t("disks.protected"))) : null)),
    ),
  );
}

// -------------------------------------------------------------------------------------------------- pages

let routeToken = 0;

async function openRoute() {
  const path = currentRoute();
  const route = ROUTES[path];
  const page = document.getElementById("page");
  if (!page) return;
  document.querySelectorAll(".sidemenu a").forEach((a) => {
    const active = a.dataset.path === path;
    a.classList.toggle("active", active);
    if (active) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  });
  drawTree();
  const token = ++routeToken;
  const show = async (first) => {
    try {
      const data = await route.load();
      if (token !== routeToken) return;
      if (data && data.disks) remember(data);
      if (data && data.summary) remember(data.summary);
      page.replaceChildren(route.render(data, { reload: () => show(false) }));
      if (first) document.title = `${t(route.label)} – Feroxd`;
    } catch (e) {
      if (token !== routeToken || (e instanceof ApiError && e.status === 401)) return;
      page.replaceChildren(h("div", { class: "page" }, h("p", { class: "win-error" }, e.message)));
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
  log.replaceChildren(bar, ...(app.logOpen ? [body] : []));
  if (app.logOpen) fillLog(body);
}

async function fillLog(body) {
  try {
    if (app.logTab === "tasks") body.replaceChildren(taskTable(await api.tasks()));
    else body.replaceChildren(journal.table(await api.journal(100)));
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) body.replaceChildren(h("p", { class: "win-error" }, e.message));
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
