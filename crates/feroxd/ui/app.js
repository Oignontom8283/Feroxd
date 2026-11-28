// The interface: login, layout (top bar, navigation, page, bottom panel) and routing.

import { h, icon, clear } from "./dom.js";
import { api, ApiError } from "./api.js";
import { initLanguage, t, lang, setLanguage, otherLanguage } from "./i18n.js";
import * as fmt from "./format.js";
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

const app = { health: null, hostname: "", timers: [], panelOpen: true, panelTab: "tasks" };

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
    h("div", { class: "center" }, h("p", {}, t("app.unreachable")), h("button", { type: "button", class: "btn primary", onclick: boot }, t("app.retry"))),
  );
}

document.addEventListener("feroxd:unauthorized", () => {
  if (app.health && app.health.auth === "password") showLogin();
});

// ------------------------------------------------------------------------------------------------- login

function showLogin(message = "") {
  stopTimers();
  const password = h("input", { id: "password", type: "password", autocomplete: "current-password", required: true, autofocus: true });
  const error = h("p", { class: "dialog-error", role: "alert" }, message);
  error.hidden = !message;
  const submit = h("button", { type: "submit", class: "btn primary wide" }, t("login.submit"));
  const form = h(
    "form",
    { class: "login-card", onsubmit: async (event) => {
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
    } },
    h("img", { src: "/logo.svg", alt: "", width: "56", height: "56" }),
    h("h1", {}, "Feroxd"),
    h("label", { for: "password" }, t("login.password")),
    password,
    error,
    submit,
    h("p", { class: "muted small" }, t("login.hint")),
    languageButton(),
  );
  clear(root).append(h("div", { class: "center" }, form));
  password.focus();
}

// ------------------------------------------------------------------------------------------------ layout

function languageButton() {
  return h(
    "button",
    {
      type: "button",
      class: "btn small ghost",
      title: t("app.language"),
      onclick: () => {
        setLanguage(otherLanguage());
        boot();
      },
    },
    otherLanguage().toUpperCase(),
  );
}

function currentRoute() {
  const path = (location.hash || "#/").slice(1) || "/";
  return ROUTES[path] ? path : "/";
}

function showApp() {
  stopTimers();
  const nav = h(
    "nav",
    { class: "nav", "aria-label": t("nav.server") },
    h("div", { class: "nav-title" }, t("nav.server"), h("strong", { id: "host" }, app.hostname)),
    h(
      "ul",
      {},
      Object.entries(ROUTES).map(([path, route]) =>
        h("li", {}, h("a", { href: `#${path}`, dataset: { path } }, icon(route.icon), t(route.label))),
      ),
    ),
  );
  const logout =
    app.health.auth === "password"
      ? h(
          "button",
          {
            type: "button",
            class: "btn small ghost",
            onclick: async () => {
              try {
                await api.logout();
              } catch {
                // the session is dropped on screen anyway
              }
              showLogin();
            },
          },
          icon("logout"),
          t("app.logout"),
        )
      : null;
  const top = h(
    "header",
    { class: "top" },
    h("a", { class: "brand", href: "#/" }, h("img", { src: "/logo.svg", alt: "", width: "28", height: "28" }), "Feroxd"),
    h("span", { class: "top-host", id: "top-host" }),
    h("span", { class: "spacer" }),
    languageButton(),
    logout,
  );
  const page = h("main", { class: "main", id: "page", tabindex: "-1" });
  const panel = h("section", { class: "panel", id: "panel", "aria-label": t("panel.tasks") });
  clear(root).append(h("div", { class: "shell" }, top, nav, page, panel));
  window.onhashchange = openRoute;
  drawPanel(panel);
  openRoute();
}

// -------------------------------------------------------------------------------------------------- pages

let routeToken = 0;

async function openRoute() {
  const path = currentRoute();
  const route = ROUTES[path];
  const page = document.getElementById("page");
  if (!page) return;
  document.querySelectorAll(".nav a").forEach((a) => {
    const active = a.dataset.path === path;
    a.classList.toggle("active", active);
    if (active) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  });
  stopTimers();
  const token = ++routeToken;
  const show = async (first) => {
    try {
      const data = await route.load();
      if (token !== routeToken) return;
      if (data && data.hostname !== undefined) rememberHost(data.hostname);
      if (data && data.summary) rememberHost(data.summary.hostname);
      page.replaceChildren(route.render(data, { reload: () => show(false) }));
      if (first) document.title = `${t(route.label)} – Feroxd`;
    } catch (e) {
      if (token !== routeToken || (e instanceof ApiError && e.status === 401)) return;
      page.replaceChildren(h("div", { class: "page" }, h("p", { class: "dialog-error" }, e.message)));
    }
  };
  await show(true);
  if (route.refresh) app.timers.push(setInterval(() => document.hidden || show(false), route.refresh));
}

function rememberHost(name) {
  app.hostname = name || "";
  const top = document.getElementById("top-host");
  const side = document.getElementById("host");
  if (top) top.textContent = app.hostname;
  if (side) side.textContent = app.hostname;
}

// ------------------------------------------------------------------------------------------ bottom panel

function drawPanel(panel) {
  const tabs = [
    ["tasks", "panel.tasks"],
    ["journal", "panel.journal"],
  ];
  const body = h("div", { class: "panel-body" });
  const bar = h(
    "div",
    { class: "panel-bar" },
    h(
      "div",
      { class: "tabs", role: "tablist" },
      tabs.map(([key, label]) =>
        h(
          "button",
          {
            type: "button",
            role: "tab",
            class: `tab${app.panelTab === key ? " active" : ""}`,
            "aria-selected": String(app.panelTab === key),
            onclick: () => {
              app.panelTab = key;
              app.panelOpen = true;
              drawPanel(panel);
            },
          },
          t(label),
        ),
      ),
    ),
    h(
      "button",
      { type: "button", class: "btn small ghost", "aria-expanded": String(app.panelOpen), "aria-label": t("panel.toggle"), onclick: () => {
        app.panelOpen = !app.panelOpen;
        drawPanel(panel);
      } },
      icon("chevron"),
    ),
  );
  panel.classList.toggle("collapsed", !app.panelOpen);
  panel.replaceChildren(bar, body);
  if (app.panelOpen) fillPanel(body);
}

async function fillPanel(body) {
  try {
    if (app.panelTab === "tasks") {
      const tasks = await api.tasks();
      body.replaceChildren(taskTable(tasks));
    } else {
      body.replaceChildren(journal.table(await api.journal(100)));
    }
  } catch (e) {
    if (!(e instanceof ApiError && e.status === 401)) body.replaceChildren(h("p", { class: "dialog-error" }, e.message));
  }
}

function taskTable(tasks) {
  if (!tasks.length) return h("p", { class: "muted" }, t("tasks.empty"));
  const rows = [...tasks].reverse().map((task) =>
    h(
      "tr",
      {},
      h("td", {}, task.title, task.detail ? h("div", { class: "muted small" }, task.detail) : null),
      h("td", { class: "nowrap" }, fmt.time(task.started)),
      h("td", { class: "nowrap" }, task.finished ? fmt.time(task.finished) : ""),
      h("td", {}, h("span", { class: `lvl ${task.state === "failed" ? "error" : task.state === "stopped" ? "warn" : "info"}` }, t(`tasks.state.${task.state}`))),
    ),
  );
  return h(
    "div",
    { class: "table-wrap" },
    h(
      "table",
      { class: "table compact" },
      h("thead", {}, h("tr", {}, h("th", {}, t("tasks.title")), h("th", {}, t("tasks.started")), h("th", {}, t("tasks.finished")), h("th", {}, t("tasks.state")))),
      h("tbody", {}, rows),
    ),
  );
}

// The panel follows what happens, without waiting for the next click.
setInterval(() => {
  const body = document.querySelector("#panel .panel-body");
  if (body && app.panelOpen && !document.hidden) fillPanel(body);
}, 5000);

boot();
