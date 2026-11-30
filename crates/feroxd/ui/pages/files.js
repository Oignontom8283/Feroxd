// The file explorer, in the manner of the one of Windows 11 (the right-click menu in the manner of Windows 10).
//
// "This NAS" shows the shares open to the person as drives; a share opens on its folders. Where the explorer is lives
// in the address of the page (#/files/Share/Folder/…): the back and forward buttons of the browser and of the mouse
// move through it, a reload stays there. The list itself is the details view (explorer/details.js); the windows that
// show files are in explorer/viewers.js. Every right comes from the server: in a share open for reading only, what
// writes is greyed with the reason.

import { h, icon, svgEl } from "../dom.js";
import { t, lang } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { dropdown, openDialog, field, toast } from "../components.js";
import { openMenu } from "../contextmenu.js";
import { loadIcons } from "../icons.js";
import { detailsView } from "../explorer/details.js";
import { COLUMNS, normalizePrefs, parseRoute, routeOf, joinPath, parentOf, sortEntries, extensionOf, freeName } from "../explorer/model.js";
import { kindOf, showable, rawUrl, download, openInBrowser, openEditor, openImage, openPdf, openMedia, IMAGE } from "../explorer/viewers.js";

/** What was cut or copied: {share, paths, cut}. Kept while the person moves. */
let clip = null;
/** The settings of the explorer of this person (columns, sort…), loaded once from the server. */
let prefs = null;
/** Where each folder was left (scroll and selection), to find it again with the back button. */
const memory = new Map();

function here() {
  return parseRoute(location.hash) || { share: null, path: "" };
}

function go(share, path = "") {
  const target = routeOf(share, path);
  if (location.hash !== target) location.hash = target;
}

export async function load() {
  const where = here();
  const [shares, savedPrefs] = await Promise.all([api.myShares(), prefs ? Promise.resolve(null) : api.explorerPrefs().catch(() => null), loadIcons()]);
  if (!prefs) prefs = normalizePrefs(savedPrefs);
  if (!where.share) return { shares, where, listing: null };
  try {
    return { shares, where, listing: await api.files(where.share, where.path) };
  } catch (e) {
    return { shares, where, listing: null, error: e.message };
  }
}

function savePrefs() {
  api.setExplorerPrefs(prefs).catch(() => {});
}

function typeText(entry) {
  if (entry.kind === "dir") return t("files.type.dir");
  if (entry.kind === "link") return t("files.type.link");
  const ext = extensionOf(entry.name);
  if (IMAGE.has(ext)) return t("files.type.image", { ext: ext.toUpperCase() });
  return ext ? t("files.type.file", { ext: ext.toUpperCase() }) : t("files.type.plain");
}

const dateFormat = () => new Intl.DateTimeFormat(lang() === "fr" ? "fr-FR" : undefined, { dateStyle: "short", timeStyle: "short" });

// ------------------------------------------------------------------------------------------------------- drives

/** A drive, drawn on its own 32-pixel grid so that it stays sharp. */
function driveIcon() {
  return svgEl(
    "svg",
    { viewBox: "0 0 32 32", width: "32", height: "32", class: "drive-svg", "aria-hidden": "true" },
    svgEl("rect", { x: "3", y: "11", width: "26", height: "13", rx: "2", fill: "#8a96a3" }),
    svgEl("rect", { x: "3", y: "11", width: "26", height: "5", rx: "2", fill: "#b5bfca" }),
    svgEl("rect", { x: "5", y: "19", width: "16", height: "2", fill: "#6b7682" }),
    svgEl("rect", { x: "24", y: "19", width: "3", height: "2", fill: "#3fbf5f" }),
  );
}

function drivesView(data, reload) {
  const tiles = data.shares.map((s) => {
    const room = (s.used_bytes || 0) + (s.available_bytes || 0);
    const ratio = room ? s.used_bytes / room : 0;
    const fill = h("i", { class: ratio >= 0.9 ? "full" : "" });
    fill.style.width = `${Math.round(ratio * 100)}%`;
    const tile = h(
      "button",
      { type: "button", class: "drive", title: s.description || s.name, dataset: { share: s.name } },
      h("span", { class: "drive-icon" }, driveIcon()),
      h(
        "span",
        { class: "drive-text" },
        h("span", { class: "drive-name" }, s.name, s.right === "r" ? h("span", { class: "muted small" }, ` – ${t("access.r")}`) : null),
        s.total_bytes === null ? null : h("span", { class: "drive-bar" }, fill),
        h("span", { class: "muted small" }, s.total_bytes === null ? "" : t("files.free_of", { free: fmt.size(s.available_bytes), total: fmt.size(s.total_bytes) })),
      ),
    );
    tile.addEventListener("dblclick", () => go(s.name));
    tile.addEventListener("keydown", (e) => e.key === "Enter" && go(s.name));
    return tile;
  });
  const bar = h(
    "div",
    { class: "fx-address" },
    h("div", { class: "fx-navbtns" }, navButton("back", t("files.back"), () => history.back()), navButton("forward", t("files.forward"), () => history.forward()), navButton("refresh", t("app.reload"), reload)),
    h("div", { class: "fx-crumbs" }, h("span", { class: "crumb" }, icon("pc")), h("span", { class: "crumb-sep" }, "›"), h("span", { class: "crumb" }, t("files.this_nas"))),
  );
  return h(
    "div",
    { class: "page explorer" },
    bar,
    h("div", { class: "fx-content" }, h("details", { class: "fx-group", open: true }, h("summary", {}, t("files.drives")), tiles.length ? h("div", { class: "drives" }, tiles) : h("p", { class: "muted pad" }, t("files.no_share")))),
    h("div", { class: "fx-status" }, h("span", {}, t("files.n_drives", { n: data.shares.length }))),
  );
}

function navButton(name, label, onClick, disabled = false) {
  const b = h("button", { type: "button", class: "btn fx-btn icon-only", title: label, "aria-label": label, disabled }, icon(name));
  b.addEventListener("click", onClick);
  return b;
}

// --------------------------------------------------------------------------------------------- small windows

function askName(title, initial, run) {
  const input = h("input", { id: "fx-name", type: "text", autocomplete: "off", spellcheck: "false" });
  input.value = initial;
  openDialog({
    title,
    body: h("form", { onsubmit: (e) => e.preventDefault() }, field("fx-name", t("files.name"), input)),
    actions: [{ label: t("files.ok"), kind: "primary", run: () => run(input.value.trim()) }],
  });
  const dot = initial.lastIndexOf(".");
  input.setSelectionRange(0, dot > 0 ? dot : initial.length);
}

// ---------------------------------------------------------------------------------------------------- sending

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

// ------------------------------------------------------------------------------------------------------ folder

function folderView(data, reload) {
  const { share, path } = data.where;
  const listing = data.listing;
  const canWrite = listing.right === "rw";
  const key = routeOf(share, path);
  const remembered = memory.get(key) || {};
  const dates = dateFormat();
  let all = listing.entries;
  let filter = "";

  const visible = () => {
    let list = all.filter((e) => prefs.hidden || !e.name.startsWith("."));
    if (filter) list = list.filter((e) => e.name.toLowerCase().includes(filter.toLowerCase()));
    return sortEntries(list, prefs.sort, prefs.desc, typeText);
  };

  const cellText = (e, id) => {
    switch (id) {
      case "name":
        if (prefs.extensions || e.kind === "dir") return e.name;
        return extensionOf(e.name) ? e.name.slice(0, e.name.lastIndexOf(".")) : e.name;
      case "modified":
        return e.modified ? dates.format(new Date(e.modified * 1000)) : "";
      case "type":
        return typeText(e);
      case "size":
        return e.kind === "file" ? fmt.size(e.size) : "";
      case "extension":
        return e.kind === "file" ? extensionOf(e.name) : "";
      default:
        return "";
    }
  };

  // ----- the status bar
  const countEl = h("span", {});
  const selEl = h("span", {});
  const progressEl = h("span", { class: "fx-progress" });
  const status = h("div", { class: "fx-status" }, countEl, selEl, progressEl);
  const updateStatus = () => {
    const entries = view.entries;
    countEl.textContent = t("files.n_items", { n: entries.length });
    const chosen = entries.filter((e) => view.selection.has(e.name));
    const bytes = chosen.filter((e) => e.kind === "file").reduce((s, e) => s + e.size, 0);
    selEl.textContent = chosen.length ? `${t("files.n_selected", { n: chosen.length })}${bytes ? ` · ${fmt.size(bytes)}` : ""}` : "";
    drawCommands();
    memory.set(key, { ...(memory.get(key) || {}), selection: [...view.selection] });
  };

  const selected = () => view.entries.filter((e) => view.selection.has(e.name));
  const pathOf = (e) => joinPath(path, e.name);

  /** Reads the folder again and keeps the selection (after a change made here). */
  async function refresh(select = null) {
    try {
      const fresh = await api.files(share, path);
      all = fresh.entries;
      view.setEntries(visible());
      if (select) view.selectNames(select);
      updateStatus();
    } catch (e) {
      toast(e.message, "error");
    }
  }

  // ----- what can be done
  const imagesHere = () => view.entries.filter((e) => kindOf(e) === "image").map((e) => e.name);
  const actions = {
    open(e) {
      const p = pathOf(e);
      const kind = kindOf(e);
      if (kind === "dir") go(share, p);
      else if (kind === "image") openImage({ share, dir: path, name: e.name, images: imagesHere() });
      else if (kind === "text") openEditor({ share, path: p, entry: e, canWrite, onSaved: () => refresh([e.name]) });
      else if (kind === "pdf") openPdf({ share, path: p });
      else if (kind === "audio" || kind === "video") openMedia({ share, path: p, video: kind === "video" });
      else download(rawUrl(share, p), e.name);
    },
    edit: (e) => openEditor({ share, path: pathOf(e), entry: e, canWrite, onSaved: () => refresh([e.name]) }),
    browser: (e) => openInBrowser(share, pathOf(e)),
    download() {
      const list = selected();
      if (list.length === 1 && list[0].kind === "file") download(rawUrl(share, pathOf(list[0])), list[0].name);
      else if (list.length) download(`/api/files/${encodeURIComponent(share)}/archive?path=${encodeURIComponent(path)}&names=${encodeURIComponent(JSON.stringify(list.map((e) => e.name)))}`);
    },
    cut() {
      clip = { share, paths: selected().map(pathOf), cut: true };
      view.repaint();
      drawCommands();
    },
    copy() {
      clip = { share, paths: selected().map(pathOf), cut: false };
      toast(t("files.copy_done", { n: clip.paths.length }));
      drawCommands();
    },
    async paste(into = path) {
      if (!clip) return;
      try {
        await api.pasteFiles(share, { from_share: clip.share, paths: clip.paths, to: into, cut: clip.cut });
        const names = clip.paths.map((p) => p.split("/").pop());
        if (clip.cut) clip = null;
        await refresh(into === path ? names : null);
      } catch (err) {
        toast(err.message, "error");
      }
    },
    rename() {
      const [e] = selected();
      if (!e) return;
      askName(t("files.rename_title", { name: e.name }), e.name, async (name) => {
        await api.renameFile(share, pathOf(e), joinPath(path, name));
        await refresh([name]);
      });
    },
    remove() {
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
              await api.deleteFiles(share, list.map(pathOf));
              await refresh();
            },
          },
        ],
      });
    },
    newFolder() {
      const name = freeName(t("files.new_folder_name"), new Set(all.map((e) => e.name)));
      askName(t("files.new_folder"), name, async (chosen) => {
        await api.makeDir(share, joinPath(path, chosen));
        await refresh([chosen]);
      });
    },
    newText() {
      const name = freeName(t("files.new_text_name"), new Set(all.map((e) => e.name)));
      askName(t("files.new_text"), name, async (chosen) => {
        await api.uploadFile(share, joinPath(path, chosen), new Uint8Array(0), false);
        await refresh([chosen]);
      });
    },
    send() {
      const input = h("input", { type: "file", multiple: true });
      input.addEventListener("change", () => sendAll([...input.files].map((file) => ({ file, rel: file.name }))));
      input.click();
    },
    selectAll: () => view.selectNames(view.entries.map((e) => e.name)),
    invert: () => view.selectNames(view.entries.filter((e) => !view.selection.has(e.name)).map((e) => e.name)),
    properties() {
      const list = selected();
      const target = list.length ? list : null;
      const total = (target || []).reduce((s, e) => s + (e.kind === "file" ? e.size : 0), 0);
      openDialog({
        title: target ? (target.length === 1 ? target[0].name : t("files.n_selected", { n: target.length })) : path.split("/").pop() || share,
        body: h(
          "dl",
          { class: "props" },
          h("dt", {}, t("files.col.type")),
          h("dd", {}, target && target.length === 1 ? typeText(target[0]) : target ? "—" : t("files.type.dir")),
          h("dt", {}, t("files.where")),
          h("dd", {}, h("code", {}, `${share}/${path}`)),
          h("dt", {}, t("files.col.size")),
          h("dd", {}, target && !target.some((e) => e.kind === "dir") ? fmt.size(total) : t("files.size_folders")),
          h("dt", {}, t("files.col.modified")),
          h("dd", {}, target && target.length === 1 && target[0].modified ? dates.format(new Date(target[0].modified * 1000)) : ""),
        ),
        actions: [],
      });
    },
  };

  /** Sends files (with their folders, from a drop) into this folder, one after the other. */
  async function sendAll(items) {
    let done = 0;
    for (const { file, rel } of items) {
      const dirs = rel.split("/").slice(0, -1);
      for (let i = 1; i <= dirs.length; i += 1) {
        await api.makeDir(share, joinPath(path, dirs.slice(0, i).join("/"))).catch(() => {});
      }
      try {
        await api.uploadFile(share, joinPath(path, rel), file, false, (p) => {
          progressEl.textContent = t("files.sending", { name: rel, percent: Math.round(p * 100), n: done + 1, total: items.length });
        });
      } catch (e) {
        toast(`${rel}: ${e.message}`, "error");
      }
      done += 1;
    }
    progressEl.textContent = "";
    toast(t("files.sent", { n: done }));
    await refresh(items.filter((i) => !i.rel.includes("/")).map((i) => i.rel));
  }

  // ----- menus
  const readOnly = t("files.read_only");
  function itemMenu(index) {
    const e = view.entries[index];
    const n = view.selection.size;
    const items = [];
    if (n === 1) {
      items.push({ label: t("files.open"), iconName: e.kind === "dir" ? "folder" : "file", onClick: () => actions.open(e) });
      if (e.kind === "file" && kindOf(e) !== "text") items.push({ label: t("files.edit_text"), iconName: "filetext", onClick: () => actions.edit(e) });
      if (showable(e)) items.push({ label: t("files.open_browser"), iconName: "external", onClick: () => actions.browser(e) });
    }
    items.push({ label: t("files.download"), iconName: "download", onClick: actions.download }, { separator: true });
    items.push({ label: t("files.cut"), iconName: "cut", disabled: !canWrite, reason: readOnly, onClick: actions.cut });
    items.push({ label: t("files.copy"), iconName: "copy", onClick: actions.copy });
    if (n === 1 && e.kind === "dir" && clip) items.push({ label: t("files.paste_into"), iconName: "paste", disabled: !canWrite, reason: readOnly, onClick: () => actions.paste(pathOf(e)) });
    items.push({ separator: true });
    items.push({ label: t("files.delete"), iconName: "trash", danger: true, disabled: !canWrite, reason: readOnly, onClick: actions.remove });
    items.push({ label: t("files.rename"), iconName: "rename", disabled: !(canWrite && n === 1), reason: canWrite ? t("files.one_only") : readOnly, onClick: actions.rename });
    items.push({ separator: true }, { label: t("act.properties"), iconName: "info", onClick: actions.properties });
    return items;
  }
  function backgroundMenu() {
    return [
      { label: t("app.reload"), iconName: "refresh", onClick: () => refresh() },
      { label: prefs.hidden ? t("files.hide_hidden") : t("files.show_hidden"), iconName: "list", onClick: () => setPref({ hidden: !prefs.hidden }) },
      { separator: true },
      { label: t("files.paste"), iconName: "paste", disabled: !(clip && canWrite), reason: clip ? readOnly : t("files.nothing_to_paste"), onClick: () => actions.paste() },
      { separator: true },
      { label: t("files.new_folder"), iconName: "newfolder", disabled: !canWrite, reason: readOnly, onClick: actions.newFolder },
      { label: t("files.new_text"), iconName: "filetext", disabled: !canWrite, reason: readOnly, onClick: actions.newText },
      { label: t("files.send"), iconName: "upload", disabled: !canWrite, reason: readOnly, onClick: actions.send },
      { separator: true },
      { label: t("files.select_all"), iconName: "selectall", onClick: actions.selectAll },
      { label: t("act.properties"), iconName: "info", onClick: actions.properties },
    ];
  }
  function columnMenu(ev) {
    openMenu({
      x: ev.clientX,
      y: ev.clientY,
      label: t("files.columns"),
      items: COLUMNS.map((c) => {
        const shown = prefs.columns.some((x) => x.id === c.id);
        return {
          label: `${shown ? "✓ " : "    "}${t(`files.col.${c.id}`)}`,
          disabled: c.id === "name",
          reason: "",
          onClick: () => {
            const columns = shown ? prefs.columns.filter((x) => x.id !== c.id) : [...prefs.columns, { id: c.id, width: c.width }];
            setPref({ columns });
            reload();
          },
        };
      }),
    });
  }

  function setPref(change) {
    prefs = normalizePrefs({ ...prefs, ...change });
    savePrefs();
    if ("hidden" in change || "extensions" in change || "sort" in change || "desc" in change) {
      view.setEntries(visible());
      updateStatus();
    }
  }

  // ----- the list
  const view = detailsView({
    entries: visible(),
    columns: prefs.columns,
    sort: prefs.sort,
    desc: prefs.desc,
    compact: prefs.compact,
    cellText,
    cellTitle: (e) => e.name,
    isCut: (e) => Boolean(clip && clip.cut && clip.share === share && clip.paths.includes(pathOf(e))),
    title: (id) => t(`files.col.${id}`),
    emptyText: t("files.empty"),
    onOpen: (i) => actions.open(view.entries[i]),
    onContext: (ev, i) => openMenu({ x: ev.clientX, y: ev.clientY, items: i === null ? backgroundMenu() : itemMenu(i), label: i === null ? share : view.entries[i].name }),
    onSelect: updateStatus,
    onSort: (id) => {
      setPref(prefs.sort === id ? { desc: !prefs.desc } : { sort: id, desc: false });
      reload();
    },
    onColumns: (columns) => setPref({ columns }),
    onColumnMenu: columnMenu,
    onKey: (e) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      if (ctrl && k === "c" && view.selection.size) actions.copy();
      else if (ctrl && k === "x" && view.selection.size && canWrite) actions.cut();
      else if (ctrl && k === "v" && clip && canWrite) actions.paste();
      else if (e.key === "Delete" && view.selection.size && canWrite) actions.remove();
      else if (e.key === "F2" && view.selection.size === 1 && canWrite) actions.rename();
      else if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) goUp();
      else if (e.key === "F5") refresh();
      else return false;
      e.preventDefault();
      return true;
    },
  });
  const goUp = () => (path ? go(share, parentOf(path)) : go(null));

  // ----- the address bar: parts to click, the chevron of each lists its folders, a click on the empty part types
  function crumbs() {
    const box = h("div", { class: "fx-crumbs", title: t("files.type_path") });
    const parts = [{ label: share, path: "" }];
    let acc = "";
    for (const part of path ? path.split("/") : []) {
      acc = joinPath(acc, part);
      parts.push({ label: part, path: acc });
    }
    box.append(h("button", { type: "button", class: "crumb", onclick: () => go(null) }, icon("pc")), chevron(null));
    parts.forEach((p, i) => {
      box.append(h("button", { type: "button", class: "crumb", onclick: () => go(share, p.path) }, p.label));
      if (i < parts.length - 1 || all.some((e) => e.kind === "dir")) box.append(chevron(p.path));
    });
    box.addEventListener("click", (e) => {
      if (e.target === box) editAddress(box);
    });
    return box;
  }
  function chevron(folder) {
    const b = h("button", { type: "button", class: "crumb-sep" }, "›");
    b.addEventListener("click", async (e) => {
      const r = b.getBoundingClientRect();
      let items;
      if (folder === null) {
        items = data.shares.map((s) => ({ label: s.name, iconName: "drive", onClick: () => go(s.name) }));
      } else {
        const dirs = (await api.files(share, folder).catch(() => ({ entries: [] }))).entries.filter((x) => x.kind === "dir" && (prefs.hidden || !x.name.startsWith(".")));
        items = sortEntries(dirs, "name", false).map((d) => ({ label: d.name, iconName: "folder", onClick: () => go(share, joinPath(folder, d.name)) }));
      }
      if (!items.length) items = [{ label: t("files.no_subfolder"), disabled: true, reason: "", onClick: () => {} }];
      openMenu({ x: r.left, y: r.bottom, items, label: folder || t("files.this_nas") });
      e.stopPropagation();
    });
    return b;
  }
  function editAddress(box) {
    const input = h("input", { type: "text", class: "fx-path-input", spellcheck: "false", value: [share, ...(path ? path.split("/") : [])].join("/") });
    box.replaceWith(input);
    input.focus();
    input.select();
    const done = (goThere) => {
      if (!input.isConnected) return;
      if (goThere) {
        const parts = input.value.replace(/\\/g, "/").split("/").filter(Boolean);
        if (parts.length) go(parts[0], parts.slice(1).join("/"));
        else go(null);
      }
      input.replaceWith(crumbBox);
    };
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") done(true);
      else if (e.key === "Escape") done(false);
    });
    input.addEventListener("blur", () => done(false));
  }

  const search = h("input", { type: "search", class: "fx-search", placeholder: t("files.search", { name: path.split("/").pop() || share }) });
  search.addEventListener("input", () => {
    filter = search.value;
    view.setEntries(visible());
    updateStatus();
  });
  const crumbBox = crumbs();
  const addressBar = h(
    "div",
    { class: "fx-address" },
    h("div", { class: "fx-navbtns" }, navButton("back", t("files.back"), () => history.back()), navButton("forward", t("files.forward"), () => history.forward()), navButton("up", t("files.up"), goUp), navButton("refresh", t("app.reload"), () => refresh())),
    crumbBox,
    h("span", { class: "fx-search-box" }, icon("search"), search),
  );

  // ----- the command bar
  const cmdbar = h("div", { class: "fx-commands" });
  function drawCommands() {
    const n = view ? view.selection.size : 0;
    const newMenu = dropdown([icon("plus"), t("files.new")], [
      { label: t("files.new_folder"), iconName: "newfolder", onClick: () => canWrite && actions.newFolder() },
      { label: t("files.new_text"), iconName: "filetext", onClick: () => canWrite && actions.newText() },
    ]);
    newMenu.querySelector(".btn").disabled = !canWrite;
    const sortMenu = dropdown([icon("sort"), t("files.sort")], [
      ...prefs.columns.map((c) => ({ label: t(`files.col.${c.id}`), checked: prefs.sort === c.id, onClick: () => setPref({ sort: c.id }) })),
      { label: t("files.ascending"), checked: !prefs.desc, onClick: () => setPref({ desc: false }) },
      { label: t("files.descending"), checked: prefs.desc, onClick: () => setPref({ desc: true }) },
    ]);
    const viewMenu = dropdown([icon("list"), t("files.view")], [
      { label: t("files.show_hidden"), checked: prefs.hidden, onClick: () => setPref({ hidden: !prefs.hidden }) },
      { label: t("files.show_extensions"), checked: prefs.extensions, onClick: () => setPref({ extensions: !prefs.extensions }) },
      {
        label: t("files.compact"),
        checked: prefs.compact,
        onClick: () => {
          setPref({ compact: !prefs.compact });
          reload();
        },
      },
    ]);
    const more = dropdown([icon("more")], [
      { label: t("files.select_all"), iconName: "selectall", onClick: actions.selectAll },
      { label: t("files.invert"), iconName: "selectall", onClick: actions.invert },
      { label: t("act.properties"), iconName: "info", onClick: actions.properties },
    ], { label: t("files.more") });
    cmdbar.replaceChildren(
      newMenu,
      sep(),
      textButton("upload", t("files.send"), !canWrite, actions.send),
      textButton("download", t("files.download"), !n, actions.download),
      sep(),
      navButton("cut", t("files.cut"), actions.cut, !(n && canWrite)),
      navButton("copy", t("files.copy"), actions.copy, !n),
      navButton("paste", t("files.paste"), () => actions.paste(), !(clip && canWrite)),
      navButton("rename", t("files.rename"), actions.rename, !(n === 1 && canWrite)),
      navButton("trash", t("files.delete"), actions.remove, !(n && canWrite)),
      sep(),
      sortMenu,
      viewMenu,
      more,
      h("span", { class: "spacer" }),
      ...(canWrite ? [] : [h("span", { class: "muted small" }, readOnly)]),
    );
  }

  // ----- files dropped from the computer are sent here
  const listBox = view.el;
  listBox.addEventListener("dragover", (ev) => {
    if (!canWrite || ![...ev.dataTransfer.types].includes("Files")) return;
    ev.preventDefault();
    listBox.classList.add("dropping");
  });
  listBox.addEventListener("dragleave", () => listBox.classList.remove("dropping"));
  listBox.addEventListener("drop", async (ev) => {
    if (!canWrite || !ev.dataTransfer.files.length) return;
    ev.preventDefault();
    listBox.classList.remove("dropping");
    sendAll(await dropped(ev.dataTransfer));
  });

  // ----- back where it was left
  listBox.addEventListener("scroll", () => memory.set(key, { ...(memory.get(key) || {}), scrollTop: listBox.scrollTop }), { passive: true });
  requestAnimationFrame(() => {
    if (remembered.scrollTop) view.scrollTop = remembered.scrollTop;
    if (remembered.selection) view.selectNames(remembered.selection, false);
    updateStatus();
    listBox.focus({ preventScroll: true });
  });

  drawCommands();
  return h("div", { class: "page explorer" }, addressBar, cmdbar, listBox, status);
}

function sep() {
  return h("span", { class: "fx-sep" });
}

function textButton(name, label, disabled, onClick) {
  const b = h("button", { type: "button", class: "btn fx-btn", title: label, disabled }, icon(name), label);
  b.addEventListener("click", onClick);
  return b;
}

export function render(data, { reload }) {
  if (!data.where.share) return drivesView(data, reload);
  if (!data.listing) {
    return h(
      "div",
      { class: "page explorer" },
      h("div", { class: "fx-address" }, h("div", { class: "fx-navbtns" }, navButton("back", t("files.back"), () => history.back())), h("div", { class: "fx-crumbs" }, data.where.share)),
      h("p", { class: "win-error pad" }, data.error || t("err.generic")),
    );
  }
  return folderView(data, reload);
}
