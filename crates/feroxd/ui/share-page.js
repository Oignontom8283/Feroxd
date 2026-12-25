// The page of a link to share (/s/TOKEN): the file to download, the folder to browse, or the folder to send files to.
// Whoever has the address comes here; there is no login.

import { h, icon } from "./dom.js";
import { t, initLanguage } from "./i18n.js";
import * as fmt from "./format.js";

initLanguage();
try {
  const theme = localStorage.getItem("feroxd.theme");
  if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
} catch {
  // the system's own
}

const token = location.pathname.split("/")[2] || "";
const root = document.getElementById("pub");
let path = decodeURIComponent(location.hash.slice(1));

const api = (suffix, query = "") => `/api/public/${encodeURIComponent(token)}${suffix}${query}`;
const q = (obj) => "?" + new URLSearchParams(obj).toString();

function show(...nodes) {
  root.replaceChildren(h("div", { class: "pub-card" }, h("h1", {}, icon("folder"), "Feroxd"), ...nodes));
}

function expiry(info) {
  const parts = [];
  if (info.expires) parts.push(t("pub.expires", { date: new Date(info.expires * 1000).toLocaleString(undefined, { hour12: false }) }));
  if (info.remaining !== null && info.remaining !== undefined) parts.push(t("pub.remaining", { n: info.remaining }));
  return parts.length ? h("p", { class: "muted small" }, parts.join(" · ")) : null;
}

function download(info, name, file) {
  const href = api("/raw", q({ path: file }));
  return h("a", { class: "btn primary", href, download: name }, icon("download"), t("pub.download"));
}

function sender(info) {
  const input = h("input", { type: "file", multiple: "multiple", id: "pub-file" });
  const list = h("div", { class: "pub-sent" });
  const send = (file) => {
    const row = h("p", { class: "small" }, `${file.name} …`);
    list.append(row);
    const xhr = new XMLHttpRequest();
    xhr.open("PUT", api("/upload", q({ path, name: file.name })));
    xhr.upload.addEventListener("progress", (e) => {
      if (e.lengthComputable) row.textContent = `${file.name} ${Math.round((e.loaded / e.total) * 100)} %`;
    });
    xhr.addEventListener("load", () => {
      let message = "";
      try {
        message = JSON.parse(xhr.responseText).error || "";
      } catch {
        // no message
      }
      row.textContent = xhr.status === 200 ? `${file.name} ✓` : `${file.name} ✕ ${message}`;
      if (xhr.status !== 200) row.classList.add("bad");
    });
    xhr.addEventListener("error", () => {
      row.textContent = `${file.name} ✕`;
      row.classList.add("bad");
    });
    xhr.send(file);
  };
  input.addEventListener("change", () => {
    [...input.files].forEach(send);
    input.value = "";
  });
  const zone = h("div", { class: "pub-drop" }, h("label", { for: "pub-file" }, icon("upload"), t("pub.send")), input);
  zone.addEventListener("dragover", (e) => e.preventDefault());
  zone.addEventListener("drop", (e) => {
    e.preventDefault();
    [...e.dataTransfer.files].forEach(send);
  });
  return h("div", {}, zone, list);
}

function folder(info) {
  const rows = info.entries
    .sort((a, b) => (a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === "dir" ? -1 : 1))
    .map((e) => {
      const next = [path, e.name].filter(Boolean).join("/");
      if (e.kind === "dir") {
        return h("tr", {}, h("td", {}, h("a", { href: `#${encodeURIComponent(next)}` }, icon("folder"), e.name)), h("td", {}), h("td", {}));
      }
      return h("tr", {}, h("td", {}, icon("file"), e.name), h("td", { class: "num" }, fmt.size(e.size)), h("td", {}, h("a", { href: api("/raw", q({ path: next })), download: e.name }, t("pub.download"))));
    });
  const up = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
  return h(
    "div",
    {},
    path ? h("p", {}, h("a", { href: `#${encodeURIComponent(up)}` }, "← ", up || t("pub.top"))) : null,
    rows.length ? h("table", { class: "pub-table" }, h("tbody", {}, rows)) : h("p", { class: "muted" }, t("pub.empty")),
  );
}

async function load() {
  const r = await fetch(api("", q({ path })), { credentials: "omit" });
  if (!r.ok) {
    let message = t("pub.gone");
    try {
      message = (await r.json()).error || message;
    } catch {
      // the generic message
    }
    show(h("p", { class: "bad" }, message));
    return;
  }
  const info = await r.json();
  document.title = info.label || info.name || "Feroxd";
  const title = h("h2", {}, info.label || info.name || "");
  if (info.kind === "file") {
    show(title, h("p", {}, `${info.name} · ${fmt.size(info.size)}`), download(info, info.name, ""), expiry(info));
  } else {
    show(title, info.mode === "upload" ? null : folder(info), info.mode === "read" ? null : sender(info), expiry(info));
  }
}

window.addEventListener("hashchange", () => {
  path = decodeURIComponent(location.hash.slice(1));
  load();
});
load();
