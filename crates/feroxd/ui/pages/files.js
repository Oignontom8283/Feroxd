// The file explorer, in the manner of the one of Windows 11 (the right-click menu in the manner of Windows 10): first
// the drives, which are the shares open to the person, with how full they are; then the folders, with a bar of
// buttons, an address bar, a list with columns, and a status bar. Files are dropped on the list to send them; a double
// click opens a folder, a text in an editor, an image in a viewer, and saves anything else. Every right comes from the
// server: a share open for reading only shows its buttons greyed.

import { h, icon } from "../dom.js";
import { t, lang } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { button, dropdown, openDialog, openFloating, field, notice, toast, checkbox } from "../components.js";
import { openMenu } from "../contextmenu.js";

const TEXT = new Set(["txt", "md", "log", "csv", "tsv", "json", "toml", "yaml", "yml", "ini", "conf", "cfg", "xml", "html", "htm", "css", "js", "mjs", "ts", "py", "rs", "c", "h", "cpp", "hpp", "java", "go", "rb", "php", "sh", "bash", "bat", "ps1", "sql", "srt", "nfo", "properties", "env", "gitignore"]);
const IMAGE = new Set(["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"]);
const EDIT_LIMIT = 8 * 1024 * 1024;

/** Where the explorer is: null share = the drives. Kept while the person moves through the interface. */
const nav = { share: null, path: "", back: [], forward: [], sort: "name", desc: false, hidden: false, filter: "" };
/** What was cut or copied: {share, paths, cut}. */
let clip = null;
let selection = new Set();

function extOf(name) {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

function kindOf(entry) {
  if (entry.kind === "dir") return "dir";
  if (entry.kind !== "file") return "other";
  const ext = extOf(entry.name);
  if (IMAGE.has(ext)) return "image";
  if (TEXT.has(ext)) return "text";
  return "file";
}

function iconOf(entry) {
  return { dir: "folder", image: "image", text: "filetext", file: "file", other: "file" }[kindOf(entry)];
}

function typeText(entry) {
  if (entry.kind === "dir") return t("files.type.dir");
  if (entry.kind === "link") return t("files.type.link");
  const ext = extOf(entry.name);
  if (IMAGE.has(ext)) return t("files.type.image", { ext: ext.toUpperCase() });
  return ext ? t("files.type.file", { ext: ext.toUpperCase() }) : t("files.type.plain");
}

function dateText(seconds) {
  if (!seconds) return "";
  return new Date(seconds * 1000).toLocaleString(lang() === "fr" ? "fr-FR" : undefined, { dateStyle: "short", timeStyle: "short" });
}

const join = (dir, name) => (dir ? `${dir}/${name}` : name);
const q = (path) => encodeURIComponent(path);
const rawUrl = (share, path, inline = false) => `/api/files/${encodeURIComponent(share)}/raw?path=${q(path)}${inline ? "&inline=true" : ""}`;

export async function load() {
  const shares = await api.myShares();
  if (!nav.share) return { shares, listing: null };
  try {
    return { shares, listing: await api.files(nav.share, nav.path) };
  } catch (e) {
    toast(e.message, "error");
    nav.share = null;
    nav.path = "";
    return { shares, listing: null };
  }
}

function go(share, path, reload, remember = true) {
  if (remember) {
    nav.back.push({ share: nav.share, path: nav.path });
    nav.forward = [];
  }
  nav.share = share;
  nav.path = path;
  nav.filter = "";
  selection = new Set();
  reload();
}

function download(href, name) {
  const a = h("a", { href, download: name || "" });
  document.body.append(a);
  a.click();
  a.remove();
}

// ------------------------------------------------------------------------------------------------------ the drives

function drivesView(shares, reload) {
  const tiles = shares.map((s) => {
    const room = (s.used_bytes || 0) + (s.available_bytes || 0);
    const ratio = room ? s.used_bytes / room : 0;
    const bar = h("span", { class: "drive-bar" }, h("i", { class: ratio >= 0.9 ? "full" : "" }));
    bar.firstChild.style.width = `${Math.round(ratio * 100)}%`;
    const tile = h(
      "button",
      { type: "button", class: "drive", title: s.description || s.name },
      h("span", { class: "drive-icon" }, icon("drive")),
      h(
        "span",
        { class: "drive-text" },
        h("span", { class: "drive-name" }, s.name, s.right === "r" ? h("span", { class: "muted small" }, ` – ${t("access.r")}`) : null),
        s.total_bytes === null ? null : bar,
        h("span", { class: "muted small" }, s.total_bytes === null ? "" : t("files.free_of", { free: fmt.size(s.available_bytes), total: fmt.size(s.total_bytes) })),
      ),
    );
    tile.addEventListener("dblclick", () => go(s.name, "", reload));
    tile.addEventListener("keydown", (e) => e.key === "Enter" && go(s.name, "", reload));
    return tile;
  });
  return h(
    "div",
    { class: "fx-content" },
    h("details", { class: "fx-group", open: true }, h("summary", {}, t("files.drives")), shares.length ? h("div", { class: "drives" }, tiles) : h("p", { class: "muted pad" }, t("files.no_share"))),
  );
}

// --------------------------------------------------------------------------------------------------- the windows

function askName(title, label, initial, run) {
  const input = h("input", { id: "fx-name", type: "text", autocomplete: "off", spellcheck: "false" });
  input.value = initial;
  openDialog({
    title,
    body: h("form", { onsubmit: (e) => e.preventDefault() }, field("fx-name", label, input)),
    actions: [{ label: t("files.ok"), kind: "primary", run: () => run(input.value.trim()) }],
  });
  const dot = initial.lastIndexOf(".");
  input.setSelectionRange(0, dot > 0 ? dot : initial.length);
}

/** Decodes bytes as `encoding`: utf-8, latin1 (windows-1252) or utf-16le. */
function decode(bytes, encoding) {
  return new TextDecoder(encoding === "latin1" ? "windows-1252" : encoding, { fatal: false }).decode(bytes);
}

function encode(text, encoding) {
  if (encoding === "utf-8") return new TextEncoder().encode(text);
  if (encoding === "utf-16le") {
    const out = new Uint8Array(text.length * 2);
    for (let i = 0; i < text.length; i += 1) {
      const c = text.charCodeAt(i);
      out[i * 2] = c & 0xff;
      out[i * 2 + 1] = c >> 8;
    }
    return out;
  }
  // Windows-1252: Latin-1, with the printable characters of 0x80-0x9F (€, œ, ’…) where Latin-1 has controls
  const high = new TextDecoder("windows-1252").decode(Uint8Array.from({ length: 32 }, (_, i) => 0x80 + i));
  const out = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i += 1) {
    const c = text.charCodeAt(i);
    const at = high.indexOf(text[i]);
    if (at >= 0) out[i] = 0x80 + at;
    else if (c < 256 && !(c >= 0x80 && c < 0xa0)) out[i] = c;
    else throw new Error(t("files.not_latin1"));
  }
  return out;
}

function lineEnding(text) {
  if (text.includes("\r\n")) return "crlf";
  if (text.includes("\r")) return "cr";
  return "lf";
}

/** What the bytes look like: their encoding (from a byte order mark, or UTF-8 when valid, else Latin-1), whether they
 * carry a byte order mark, and whether they are text at all (no NUL byte, few control characters). */
export function sniff(bytes) {
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) return { encoding: "utf-8", bom: true, binary: false };
  if (bytes[0] === 0xff && bytes[1] === 0xfe) return { encoding: "utf-16le", bom: true, binary: false };
  const sample = bytes.subarray(0, 65536);
  let control = 0;
  for (const b of sample) {
    if (b === 0) return { encoding: "utf-8", bom: false, binary: true };
    if (b < 32 && b !== 9 && b !== 10 && b !== 13 && b !== 12 && b !== 27) control += 1;
  }
  const binary = control > sample.length / 20;
  try {
    // a character cut at the end of the sample is not an error
    new TextDecoder("utf-8", { fatal: true }).decode(sample, { stream: sample.length < bytes.length });
    return { encoding: "utf-8", bom: false, binary };
  } catch {
    return { encoding: "latin1", bom: false, binary };
  }
}

/** The text editor: a floating window, the encoding and the line endings chosen above. */
async function openEditor(share, path, entry, canWrite, reload, force = false) {
  const name = path.split("/").pop();
  if (entry.size > EDIT_LIMIT) {
    toast(t("files.too_big", { size: fmt.size(EDIT_LIMIT) }), "error");
    return;
  }
  const response = await fetch(rawUrl(share, path), { credentials: "same-origin" });
  if (!response.ok) {
    toast(t("err.generic"), "error");
    return;
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  const found = sniff(bytes);
  if (!force && found.binary) {
    openDialog({
      title: name,
      body: notice("warn", t("files.binary_title"), h("p", {}, t("files.binary_text"))),
      actions: [{ label: t("files.read_anyway"), kind: "primary", run: () => openEditor(share, path, entry, canWrite, reload, true) }],
    });
    return;
  }
  const encoding = h("select", { "aria-label": t("files.encoding") }, [["utf-8", "UTF-8"], ["latin1", "Latin-1 (Windows-1252)"], ["utf-16le", "UTF-16 LE"]].map(([v, l]) => h("option", { value: v }, l)));
  const endings = h("select", { "aria-label": t("files.endings") }, [["lf", "LF (\\n, Linux)"], ["crlf", "CRLF (\\r\\n, Windows)"], ["cr", "CR (\\r)"]].map(([v, l]) => h("option", { value: v }, l)));
  const wrap = checkbox("fx-wrap", t("files.wrap"), true);
  const area = h("textarea", { class: "editor", spellcheck: "false", readonly: !canWrite });
  let dirty = false;
  encoding.value = found.encoding;
  const fill = () => {
    const text = decode(bytes, encoding.value).replace(/^\uFEFF/, "");
    endings.value = lineEnding(text);
    area.value = text.replace(/\r\n?/g, "\n");
    dirty = false;
  };
  fill();
  encoding.addEventListener("change", fill);
  wrap.input.addEventListener("change", () => area.classList.toggle("nowrap", !wrap.input.checked));
  area.addEventListener("input", () => {
    dirty = true;
    win.setTitle(`${name} *`);
  });
  const save = button(t("files.save"), {
    iconName: "check",
    kind: "primary",
    disabled: !canWrite,
    onClick: async () => {
      try {
        const eol = { lf: "\n", crlf: "\r\n", cr: "\r" }[endings.value];
        const body = encode(area.value.replace(/\n/g, eol), encoding.value);
        // a byte order mark that was there stays there
        const mark = found.bom && encoding.value !== "latin1" ? (encoding.value === "utf-8" ? [0xef, 0xbb, 0xbf] : [0xff, 0xfe]) : [];
        const data = new Uint8Array(mark.length + body.length);
        data.set(mark);
        data.set(body, mark.length);
        await api.uploadFile(share, path, data, true);
        dirty = false;
        win.setTitle(name);
        toast(t("files.saved", { name }));
        reload();
      } catch (e) {
        toast(e.message, "error");
      }
    },
  });
  const win = openFloating({
    title: name,
    tools: [h("label", { class: "small" }, t("files.encoding"), " ", encoding), h("label", { class: "small" }, t("files.endings"), " ", endings), wrap.input, h("label", { for: "fx-wrap", class: "small" }, t("files.wrap")), h("span", { class: "spacer" }), canWrite ? null : h("span", { class: "muted small" }, t("files.read_only")), save],
    body: area,
    onClose: () => {
      if (dirty) toast(t("files.not_saved", { name }), "error");
    },
  });
  area.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      save.click();
    }
  });
  area.focus();
}

function openImage(share, path) {
  const name = path.split("/").pop();
  const img = h("img", { src: rawUrl(share, path, true), alt: name, class: "viewer-img" });
  openFloating({ title: name, body: h("div", { class: "viewer" }, img), width: 820, height: 600, tools: [h("a", { class: "btn", href: rawUrl(share, path), download: name }, icon("download"), t("files.download"))] });
}

// ------------------------------------------------------------------------------------------------------- sending

/** Sends files (with their folders, from a drop) into the current folder, one after the other, with a progress bar. */
async function sendAll(items, reload, statusEl) {
  const share = nav.share;
  const base = nav.path;
  let done = 0;
  for (const { file, rel } of items) {
    const target = join(base, rel);
    const dirs = rel.split("/").slice(0, -1);
    for (let i = 1; i <= dirs.length; i += 1) {
      await api.makeDir(share, join(base, dirs.slice(0, i).join("/"))).catch(() => {});
    }
    try {
      await api.uploadFile(share, target, file, false, (p) => {
        statusEl.textContent = t("files.sending", { name: rel, percent: Math.round(p * 100), n: done + 1, total: items.length });
      });
    } catch (e) {
      toast(`${rel}: ${e.message}`, "error");
    }
    done += 1;
  }
  statusEl.textContent = "";
  toast(t("files.sent", { n: done }));
  reload();
}

/** The files of a drop, folders included (read through the entries of the drop). */
async function dropped(dataTransfer) {
  const out = [];
  const walk = (entry, prefix) =>
    new Promise((resolve) => {
      if (entry.isFile) {
        entry.file((file) => {
          out.push({ file, rel: prefix + file.name });
          resolve();
        }, resolve);
      } else if (entry.isDirectory) {
        const reader = entry.createReader();
        const all = [];
        const more = () =>
          reader.readEntries(async (list) => {
            if (!list.length) {
              for (const e of all) await walk(e, `${prefix}${entry.name}/`);
              resolve();
            } else {
              all.push(...list);
              more();
            }
          }, resolve);
        more();
      } else resolve();
    });
  const entries = [...dataTransfer.items].map((i) => (i.webkitGetAsEntry ? i.webkitGetAsEntry() : null)).filter(Boolean);
  if (entries.length) {
    for (const e of entries) await walk(e, "");
  } else {
    for (const file of dataTransfer.files) out.push({ file, rel: file.name });
  }
  return out;
}

// ---------------------------------------------------------------------------------------------------- the folder

function folderView(data, reload) {
  const listing = data.listing;
  const share = nav.share;
  const canWrite = listing.right === "rw";
  let entries = listing.entries.filter((e) => nav.hidden || !e.name.startsWith("."));
  if (nav.filter) entries = entries.filter((e) => e.name.toLowerCase().includes(nav.filter.toLowerCase()));
  const cmp = {
    name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }),
    modified: (a, b) => a.modified - b.modified,
    type: (a, b) => typeText(a).localeCompare(typeText(b)),
    size: (a, b) => a.size - b.size,
  }[nav.sort];
  entries.sort((a, b) => (b.kind === "dir") - (a.kind === "dir") || (nav.desc ? -cmp(a, b) : cmp(a, b)));
  selection = new Set([...selection].filter((n) => entries.some((e) => e.name === n)));
  let anchor = null;

  const selected = () => entries.filter((e) => selection.has(e.name));
  const statusEl = h("span", { class: "fx-progress" });
  const status = h("div", { class: "fx-status" }, h("span", {}, t("files.n_items", { n: entries.length })), h("span", { class: "fx-sel" }), statusEl);

  // ----- the actions
  const actions = {
    open: (e) => {
      const path = join(nav.path, e.name);
      if (e.kind === "dir") go(share, path, reload);
      else if (kindOf(e) === "image") openImage(share, path);
      else if (kindOf(e) === "text") openEditor(share, path, e, canWrite, reload);
      else download(rawUrl(share, path), e.name);
    },
    edit: (e) => openEditor(share, join(nav.path, e.name), e, canWrite, reload),
    download: () => {
      const list = selected();
      if (list.length === 1 && list[0].kind === "file") download(rawUrl(share, join(nav.path, list[0].name)), list[0].name);
      else if (list.length) download(`/api/files/${encodeURIComponent(share)}/archive?path=${q(nav.path)}&names=${q(JSON.stringify(list.map((e) => e.name)))}`);
    },
    cut: () => {
      clip = { share, paths: selected().map((e) => join(nav.path, e.name)), cut: true };
      toast(t("files.cut_done", { n: clip.paths.length }));
      draw();
    },
    copy: () => {
      clip = { share, paths: selected().map((e) => join(nav.path, e.name)), cut: false };
      toast(t("files.copy_done", { n: clip.paths.length }));
      draw();
    },
    paste: async () => {
      if (!clip) return;
      try {
        await api.pasteFiles(share, { from_share: clip.share, paths: clip.paths, to: nav.path, cut: clip.cut });
        if (clip.cut) clip = null;
        reload();
      } catch (e) {
        toast(e.message, "error");
      }
    },
    rename: () => {
      const [e] = selected();
      if (!e) return;
      askName(t("files.rename_title", { name: e.name }), t("files.new_name"), e.name, async (name) => {
        await api.renameFile(share, join(nav.path, e.name), join(nav.path, name));
        selection = new Set([name]);
        reload();
      });
    },
    remove: () => {
      const list = selected();
      if (!list.length) return;
      openDialog({
        title: list.length === 1 ? t("files.delete_one", { name: list[0].name }) : t("files.delete_many", { n: list.length }),
        body: h("p", {}, t("files.delete_text")),
        actions: [
          {
            label: t("files.delete"),
            kind: "danger",
            run: async () => {
              await api.deleteFiles(share, list.map((e) => join(nav.path, e.name)));
              selection = new Set();
              reload();
            },
          },
        ],
      });
    },
    newFolder: () =>
      askName(t("files.new_folder"), t("files.name"), t("files.new_folder_name"), async (name) => {
        await api.makeDir(share, join(nav.path, name));
        selection = new Set([name]);
        reload();
      }),
    newText: () =>
      askName(t("files.new_text"), t("files.name"), t("files.new_text_name"), async (name) => {
        await api.uploadFile(share, join(nav.path, name), new Uint8Array(0), false);
        selection = new Set([name]);
        reload();
      }),
    send: () => {
      const input = h("input", { type: "file", multiple: true });
      input.addEventListener("change", () => sendAll([...input.files].map((file) => ({ file, rel: file.name })), reload, statusEl));
      input.click();
    },
    properties: () => {
      const list = selected();
      const total = list.reduce((s, e) => s + e.size, 0);
      openDialog({
        title: list.length === 1 ? list[0].name : t("files.n_selected", { n: list.length }),
        body: h(
          "dl",
          { class: "props" },
          h("dt", {}, t("files.col.type")),
          h("dd", {}, list.length === 1 ? typeText(list[0]) : "—"),
          h("dt", {}, t("files.where")),
          h("dd", {}, h("code", {}, `${share}/${nav.path}`)),
          h("dt", {}, t("files.col.size")),
          h("dd", {}, list.some((e) => e.kind === "dir") ? t("files.size_folders") : fmt.size(total)),
          h("dt", {}, t("files.col.modified")),
          h("dd", {}, list.length === 1 ? dateText(list[0].modified) : ""),
        ),
        actions: [],
      });
    },
  };

  // ----- the bars
  const up = nav.path ? nav.path.split("/").slice(0, -1).join("/") : null;
  const navButtons = h(
    "div",
    { class: "fx-navbtns" },
    iconButton("back", t("files.back"), !nav.back.length, () => {
      const prev = nav.back.pop();
      nav.forward.push({ share: nav.share, path: nav.path });
      go(prev.share, prev.path, reload, false);
    }),
    iconButton("forward", t("files.forward"), !nav.forward.length, () => {
      const next = nav.forward.pop();
      nav.back.push({ share: nav.share, path: nav.path });
      go(next.share, next.path, reload, false);
    }),
    iconButton("up", t("files.up"), false, () => (up === null ? go(null, "", reload) : go(share, up, reload))),
    iconButton("refresh", t("app.reload"), false, reload),
  );
  const crumbs = [h("button", { type: "button", class: "crumb", onclick: () => go(null, "", reload) }, icon("pc"))];
  crumbs.push(h("span", { class: "crumb-sep" }, "›"), h("button", { type: "button", class: "crumb", onclick: () => go(share, "", reload) }, share));
  let acc = "";
  for (const part of nav.path ? nav.path.split("/") : []) {
    acc = join(acc, part);
    const target = acc;
    crumbs.push(h("span", { class: "crumb-sep" }, "›"), h("button", { type: "button", class: "crumb", onclick: () => go(share, target, reload) }, part));
  }
  const search = h("input", { type: "search", class: "fx-search", placeholder: t("files.search", { name: nav.path.split("/").pop() || share }), value: nav.filter });
  search.addEventListener("input", () => {
    nav.filter = search.value;
    draw();
  });
  const addressBar = h("div", { class: "fx-address" }, navButtons, h("div", { class: "fx-crumbs" }, crumbs), h("span", { class: "fx-search-box" }, icon("search"), search));

  const cmdbar = h("div", { class: "fx-commands" });
  function drawCommands() {
    const n = selection.size;
    const one = n === 1;
    const newMenu = dropdown([icon("plus"), t("files.new")], [
        { label: t("files.new_folder"), iconName: "newfolder", onClick: () => canWrite && actions.newFolder() },
        { label: t("files.new_text"), iconName: "filetext", onClick: () => canWrite && actions.newText() },
    ]);
    newMenu.querySelector(".btn").disabled = !canWrite;
    cmdbar.replaceChildren(
      newMenu,
      sep(),
      iconButton("upload", t("files.send"), !canWrite, actions.send, true),
      iconButton("download", t("files.download"), !n, actions.download, true),
      sep(),
      iconButton("cut", t("files.cut"), !(n && canWrite), actions.cut),
      iconButton("copy", t("files.copy"), !n, actions.copy),
      iconButton("paste", t("files.paste"), !(clip && canWrite), actions.paste),
      iconButton("rename", t("files.rename"), !(one && canWrite), actions.rename),
      iconButton("trash", t("files.delete"), !(n && canWrite), actions.remove),
      sep(),
      dropdown([icon("sort"), t("files.sort")], [
        ...["name", "modified", "type", "size"].map((k) => ({ label: t(`files.col.${k}`), checked: nav.sort === k, onClick: () => setSort(k, nav.desc) })),
        { label: t("files.ascending"), checked: !nav.desc, onClick: () => setSort(nav.sort, false) },
        { label: t("files.descending"), checked: nav.desc, onClick: () => setSort(nav.sort, true) },
      ]),
      dropdown([icon("list"), t("files.view")], [
        {
          label: t("files.show_hidden"),
          checked: nav.hidden,
          onClick: () => {
            nav.hidden = !nav.hidden;
            reload();
          },
        },
      ]),
      h("span", { class: "spacer" }),
      ...(canWrite ? [] : [h("span", { class: "muted small" }, t("files.read_only"))]),
    );
  }
  function setSort(key, desc) {
    nav.sort = key;
    nav.desc = desc;
    reload();
  }

  // ----- the list
  const tbody = h("tbody", {});
  const headCell = (key, cls = "") => {
    const th = h("th", { scope: "col", class: `${cls} sortable` }, t(`files.col.${key}`), nav.sort === key ? h("span", { class: "sort-mark" }, nav.desc ? " ▾" : " ▴") : null);
    th.addEventListener("click", () => setSort(key, nav.sort === key ? !nav.desc : false));
    return th;
  };
  const table = h("table", { class: "fx-list" }, h("thead", {}, h("tr", {}, headCell("name"), headCell("modified"), headCell("type"), headCell("size", "num"))), tbody);
  const listBox = h("div", { class: "fx-listbox", tabindex: "0", dataset: { focusKey: "fx-list" } }, table);

  function drawRows() {
    tbody.replaceChildren(
      ...entries.map((e, i) => {
        const tr = h(
          "tr",
          { class: [selection.has(e.name) ? "selected" : "", clip && clip.cut && clip.share === share && clip.paths.includes(join(nav.path, e.name)) ? "cutting" : ""].join(" "), dataset: { name: e.name } },
          h("td", {}, h("span", { class: `fx-name k-${kindOf(e)}` }, icon(iconOf(e)), e.name)),
          h("td", {}, dateText(e.modified)),
          h("td", {}, typeText(e)),
          h("td", { class: "num" }, e.kind === "file" ? fmt.size(e.size) : ""),
        );
        tr.addEventListener("click", (ev) => {
          // the rows are drawn again below: the click must not reach the list, which would see a row no more there
          ev.stopPropagation();
          if (ev.shiftKey && anchor !== null) {
            selection = new Set(entries.slice(Math.min(anchor, i), Math.max(anchor, i) + 1).map((x) => x.name));
          } else if (ev.ctrlKey || ev.metaKey) {
            if (selection.has(e.name)) selection.delete(e.name);
            else selection.add(e.name);
            anchor = i;
          } else {
            selection = new Set([e.name]);
            anchor = i;
          }
          draw();
        });
        tr.addEventListener("dblclick", () => actions.open(e));
        tr.addEventListener("contextmenu", (ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          if (!selection.has(e.name)) {
            selection = new Set([e.name]);
            anchor = i;
            draw();
          }
          openMenu({ x: ev.clientX, y: ev.clientY, items: itemMenu(e), label: e.name });
        });
        return tr;
      }),
    );
    if (!entries.length) tbody.append(h("tr", {}, h("td", { colspan: "4", class: "empty" }, nav.filter ? t("files.no_match") : t("files.empty"))));
  }

  function itemMenu(e) {
    const n = selection.size;
    const items = [];
    if (n === 1) {
      items.push({ label: t("files.open"), iconName: e.kind === "dir" ? "folder" : iconOf(e), onClick: () => actions.open(e) });
      if (e.kind === "file" && kindOf(e) !== "text") items.push({ label: t("files.edit_text"), iconName: "filetext", onClick: () => actions.edit(e) });
    }
    items.push({ label: t("files.download"), iconName: "download", onClick: actions.download }, { separator: true });
    items.push({ label: t("files.cut"), iconName: "cut", disabled: !canWrite, reason: t("files.read_only"), onClick: actions.cut });
    items.push({ label: t("files.copy"), iconName: "copy", onClick: actions.copy });
    if (e.kind === "dir" && clip) items.push({ label: t("files.paste_into"), iconName: "paste", disabled: !canWrite, onClick: async () => {
      try {
        await api.pasteFiles(share, { from_share: clip.share, paths: clip.paths, to: join(nav.path, e.name), cut: clip.cut });
        if (clip.cut) clip = null;
        reload();
      } catch (err) {
        toast(err.message, "error");
      }
    } });
    items.push({ separator: true });
    items.push({ label: t("files.delete"), iconName: "trash", danger: true, disabled: !canWrite, reason: t("files.read_only"), onClick: actions.remove });
    items.push({ label: t("files.rename"), iconName: "rename", disabled: !(canWrite && n === 1), reason: canWrite ? "" : t("files.read_only"), onClick: actions.rename });
    items.push({ separator: true }, { label: t("act.properties"), iconName: "info", onClick: actions.properties });
    return items;
  }

  function backgroundMenu() {
    return [
      { label: t("app.reload"), iconName: "refresh", onClick: reload },
      {
        label: nav.hidden ? t("files.hide_hidden") : t("files.show_hidden"),
        iconName: "list",
        onClick: () => {
          nav.hidden = !nav.hidden;
          reload();
        },
      },
      { separator: true },
      { label: t("files.paste"), iconName: "paste", disabled: !(clip && canWrite), reason: clip ? t("files.read_only") : t("files.nothing_to_paste"), onClick: actions.paste },
      { separator: true },
      { label: t("files.new_folder"), iconName: "newfolder", disabled: !canWrite, reason: t("files.read_only"), onClick: actions.newFolder },
      { label: t("files.new_text"), iconName: "filetext", disabled: !canWrite, reason: t("files.read_only"), onClick: actions.newText },
      { label: t("files.send"), iconName: "upload", disabled: !canWrite, reason: t("files.read_only"), onClick: actions.send },
    ];
  }
  listBox.addEventListener("contextmenu", (ev) => {
    if (ev.target.closest("tbody tr[data-name]")) return;
    ev.preventDefault();
    selection = new Set();
    draw();
    openMenu({ x: ev.clientX, y: ev.clientY, items: backgroundMenu(), label: share });
  });
  listBox.addEventListener("click", (ev) => {
    if (!ev.target.closest("tbody tr[data-name]") && !ev.target.closest("thead")) {
      selection = new Set();
      draw();
    }
  });
  listBox.addEventListener("keydown", (ev) => {
    const ctrl = ev.ctrlKey || ev.metaKey;
    if (ctrl && ev.key.toLowerCase() === "a") {
      ev.preventDefault();
      selection = new Set(entries.map((e) => e.name));
      draw();
    } else if (ctrl && ev.key.toLowerCase() === "c" && selection.size) actions.copy();
    else if (ctrl && ev.key.toLowerCase() === "x" && selection.size && canWrite) actions.cut();
    else if (ctrl && ev.key.toLowerCase() === "v" && clip && canWrite) actions.paste();
    else if (ev.key === "Delete" && selection.size && canWrite) actions.remove();
    else if (ev.key === "F2" && selection.size === 1 && canWrite) actions.rename();
    else if (ev.key === "Enter" && selection.size === 1) actions.open(selected()[0]);
    else if (ev.key === "Backspace") up === null ? go(null, "", reload) : go(share, up, reload);
  });
  // files dropped from the computer are sent here
  listBox.addEventListener("dragover", (ev) => {
    if (!canWrite || ![...ev.dataTransfer.types].includes("Files")) return;
    ev.preventDefault();
    listBox.classList.add("dropping");
  });
  listBox.addEventListener("dragleave", () => listBox.classList.remove("dropping"));
  listBox.addEventListener("drop", async (ev) => {
    if (!canWrite) return;
    ev.preventDefault();
    listBox.classList.remove("dropping");
    sendAll(await dropped(ev.dataTransfer), reload, statusEl);
  });

  function draw() {
    drawCommands();
    drawRows();
    const n = selection.size;
    status.querySelector(".fx-sel").textContent = n ? t("files.n_selected", { n }) : "";
  }
  draw();
  return h("div", { class: "fx-folder" }, addressBar, cmdbar, listBox, status);
}

function sep() {
  return h("span", { class: "fx-sep" });
}

function iconButton(name, label, disabled, onClick, withText = false) {
  const b = h("button", { type: "button", class: `btn fx-btn${withText ? "" : " icon-only"}`, title: label, "aria-label": label, disabled }, icon(name), withText ? label : null);
  b.addEventListener("click", onClick);
  return b;
}

export function render(data, { reload }) {
  const root = h("div", { class: "page explorer" });
  if (!nav.share) {
    const bar = h(
      "div",
      { class: "fx-address" },
      h("div", { class: "fx-navbtns" }, iconButton("refresh", t("app.reload"), false, reload)),
      h("div", { class: "fx-crumbs" }, h("span", { class: "crumb" }, icon("pc")), h("span", { class: "crumb-sep" }, "›"), h("span", { class: "crumb" }, t("files.this_nas"))),
    );
    root.append(bar, drivesView(data.shares, reload), h("div", { class: "fx-status" }, h("span", {}, t("files.n_drives", { n: data.shares.length }))));
    return root;
  }
  root.append(folderView(data, reload));
  return root;
}
