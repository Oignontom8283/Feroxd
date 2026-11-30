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
import { dropdown, openDialog, toast, field, checkbox } from "../components.js";
import { openMenu } from "../contextmenu.js";
import { whoAmI } from "../perm.js";
import { loadIcons, fileIcon } from "../icons.js";
import { fileView } from "../explorer/view.js";
import { COLUMNS, BIN_COLUMNS, SEARCH_COLUMNS, normalizePrefs, parseRoute, routeOf, joinPath, parentOf, sortEntries, extensionOf, freeName } from "../explorer/model.js";
import { upload, onFinished, track } from "../explorer/transfers.js";
import { kindOf, showable, rawUrl, download, openInBrowser, openEditor, openImage, openPdf, openMedia, previewPane, IMAGE } from "../explorer/viewers.js";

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

/** Puts text on the clipboard; over plain HTTP (no secure context) through a hidden field, as browsers allow. */
async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = h("textarea", { class: "offscreen" });
    area.value = text;
    document.body.append(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}

/**
 * Asks, for each name already taken in the folder things go to, what to do: replace (a folder: merge), skip, or
 * keep both (the new one takes another name). A box applies the answer to the conflicts left. Resolves to a map
 * name → "replace" | "skip" | "both", or null when the window is closed (nothing is done then).
 */
function askConflicts(conflicts, folderName) {
  return new Promise((resolve) => {
    const answers = new Map();
    let i = 0;
    const next = () => {
      if (i >= conflicts.length) {
        resolve(answers);
        return;
      }
      const c = conflicts[i];
      const left = conflicts.length - i - 1;
      const all = h("input", { type: "checkbox", id: "fx-all" });
      let answered = false;
      const answer = (choice) => () => {
        answered = true;
        if (all.checked) {
          for (; i < conflicts.length; i += 1) answers.set(conflicts[i].name, choice);
        } else {
          answers.set(c.name, choice);
          i += 1;
        }
        setTimeout(next);
      };
      openDialog({
        title: t("files.conflict_title"),
        body: h(
          "div",
          {},
          h("p", {}, t(c.dir ? "files.conflict_dir" : "files.conflict_file", { name: c.name, folder: folderName })),
          left ? h("p", {}, all, " ", h("label", { for: "fx-all" }, t("files.conflict_all", { n: left }))) : null,
        ),
        actions: [
          { label: c.dir ? t("files.merge") : t("files.replace"), kind: "primary", run: answer("replace") },
          { label: t("files.skip"), run: answer("skip") },
          { label: t("files.keep_both"), run: answer("both") },
        ],
        onClose: () => {
          if (!answered) resolve(null);
        },
      });
    };
    next();
  });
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
  const binRoot = `.recycle/${whoAmI().user}`;
  /** In the recycle bin of the person: things are put back or deleted for good, nothing else. */
  const inBin = path === binRoot || path.startsWith(`${binRoot}/`);
  const originOf = (e) => {
    const rest = joinPath(path, e.name).slice(binRoot.length + 1);
    return `${share}/${parentOf(rest)}`.replace(/\/$/, "");
  };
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
      case "origin":
        return originOf(e);
      case "deleted":
        return e.changed ? dates.format(new Date(e.changed * 1000)) : "";
      case "location":
        return e.dir ? `${share}/${e.dir}` : share;
      default:
        return "";
    }
  };

  // ----- the status bar
  const countEl = h("span", {});
  const selEl = h("span", {});
  const viewSwitch = h(
    "span",
    { class: "fx-viewswitch" },
    ...[
      ["details", "list", "files.view_details"],
      ["icons-large", "image", "files.view_large"],
    ].map(([id, iconName, label]) => {
      const b = h("button", { type: "button", class: `btn fx-btn icon-only${prefs.view === id ? " on" : ""}`, title: t(label), "aria-label": t(label), "aria-pressed": String(prefs.view === id) }, icon(iconName));
      b.addEventListener("click", () => setView(id));
      return b;
    }),
  );
  const searchNote = h("span", { class: "fx-searchnote" });
  const status = h("div", { class: "fx-status" }, countEl, selEl, searchNote, inBin ? null : viewSwitch);
  const updateStatus = () => {
    const entries = view.entries;
    countEl.textContent = t("files.n_items", { n: entries.length });
    const chosen = entries.filter((e) => view.selection.has(keyOf(e)));
    const bytes = chosen.filter((e) => e.kind === "file").reduce((s, e) => s + e.size, 0);
    selEl.textContent = chosen.length ? `${t("files.n_selected", { n: chosen.length })}${bytes ? ` · ${fmt.size(bytes)}` : ""}` : "";
    drawCommands();
    if (!results) memory.set(key, { ...(memory.get(key) || {}), selection: [...view.selection] });
    if (preview) preview.show(chosen.length === 1 ? chosen[0] : null, chosen.length);
  };

  const keyOf = (e) => e.key ?? e.name;
  const selected = () => view.entries.filter((e) => view.selection.has(keyOf(e)));
  // a result of a search is in its own folder
  const pathOf = (e) => (e.dir !== undefined ? joinPath(e.dir, e.name) : joinPath(path, e.name));
  /** The results of a search shown instead of the folder: {query, entries, cut}, or null. */
  let results = null;
  const preview = !inBin && prefs.preview ? previewPane({ share, pathOf, fileIconOf: (e, size = 20) => fileIcon(e.name, e.kind, size) }) : null;

  /** Reads the folder again and keeps the selection (after a change made here). */
  async function refresh(select = null) {
    if (results) {
      await runSearch(results.query);
      return;
    }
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

  const shareInfo = data.shares.find((x) => x.name === share) || {};
  const networkPath = (p) => (shareInfo.host ? `\\\\${shareInfo.host}\\${share}${p ? `\\${p.split("/").join("\\")}` : ""}` : "");

  /**
   * Copies or moves things (paths in `fromShare`) into the folder `to` of this share, asking what to do with the
   * names already there. A copy into the folder it comes from is named "… - Copy", as in Windows.
   */
  async function transfer(paths, fromShare, to, cut) {
    const sameFolder = (p) => fromShare === share && parentOf(p) === to;
    let list = paths.filter((p) => !(cut && sameFolder(p)) && !(fromShare === share && (to === p || to.startsWith(`${p}/`))));
    if (!list.length) return;
    const existing = to === path ? all : (await api.files(share, to)).entries;
    const taken = new Set(existing.map((e) => e.name));
    const kinds = new Map(existing.map((e) => [e.name, e.kind]));
    const names = {};
    const replace = [];
    for (const p of list) {
      if (!cut && sameFolder(p)) {
        const leaf = p.split("/").pop();
        const dot = leaf.lastIndexOf(".");
        const wanted = dot > 0 ? `${leaf.slice(0, dot)} - ${t("files.copy_suffix")}${leaf.slice(dot)}` : `${leaf} - ${t("files.copy_suffix")}`;
        names[p] = freeName(wanted, taken);
        taken.add(names[p]);
      }
    }
    const conflicts = list.filter((p) => !names[p] && taken.has(p.split("/").pop())).map((p) => ({ path: p, name: p.split("/").pop(), dir: kinds.get(p.split("/").pop()) === "dir" }));
    if (conflicts.length) {
      const answers = await askConflicts(conflicts, to.split("/").pop() || share);
      if (!answers) return;
      for (const c of conflicts) {
        const choice = answers.get(c.name);
        if (choice === "skip") list = list.filter((p) => p !== c.path);
        else if (choice === "replace") replace.push(c.path);
        else {
          names[c.path] = freeName(c.name, taken);
          taken.add(names[c.path]);
        }
      }
    }
    if (!list.length) return;
    try {
      await api.pasteFiles(share, { from_share: fromShare, paths: list, to, cut, replace, names });
      if (cut && clip && clip.cut) clip = null;
      const landed = list.map((p) => names[p] || p.split("/").pop());
      await refresh(to === path ? landed : null);
    } catch (err) {
      toast(err.message, "error");
      await refresh();
    }
  }

  /** Types the name of a row in place; `apply(newName)` does what has to be done. */
  function nameInPlace(name, apply) {
    const index = view.entries.findIndex((e) => e.name === name);
    if (index < 0) return;
    view.editName(index, async (chosen) => {
      if (!chosen) return;
      try {
        await apply(chosen);
        await refresh([chosen]);
      } catch (err) {
        toast(err.message, "error");
      }
    });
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
      else if (archiveStem(e.name) && canWrite) actions.extract(e);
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
      await transfer(clip.paths, clip.share, into, clip.cut);
    },
    rename() {
      const [e] = selected();
      if (!e) return;
      nameInPlace(e.name, (name) => api.renameFile(share, pathOf(e), joinPath(path, name)));
    },
    /** Makes an archive of the selection, beside it: a name and a kind are asked (RAR cannot be made: greyed). */
    compress() {
      const list = selected();
      if (!list.length) return;
      const first = list[0].name;
      const input = h("input", { id: "fx-arch", type: "text", autocomplete: "off", spellcheck: "false" });
      input.value = list.length === 1 ? (list[0].kind === "dir" ? first : first.replace(/\.[^.]+$/, "") || first) : t("files.archive_name");
      let format = "zip";
      const kinds = [
        ["zip", "ZIP", t("files.fmt_zip")],
        ["tar.gz", "TAR.GZ", t("files.fmt_targz")],
        ["7z", "7Z", t("files.fmt_7z")],
        ["rar", "RAR", t("files.fmt_rar")],
      ].map(([id, label, help]) => {
        const radio = h("input", { type: "radio", name: "fx-fmt", id: `fx-fmt-${id.replace(".", "")}`, value: id, checked: id === "zip", disabled: id === "rar" });
        radio.addEventListener("change", () => (format = id));
        return h("label", { class: `fx-fmt${id === "rar" ? " muted" : ""}`, for: radio.id }, radio, h("strong", {}, label), h("span", { class: "small muted" }, help));
      });
      openDialog({
        title: t("files.compress_title", { n: list.length }),
        body: h("form", { onsubmit: (e) => e.preventDefault() }, field("fx-arch", t("files.archive_label"), input), h("div", { class: "fx-fmts" }, kinds)),
        actions: [
          {
            label: t("files.compress"),
            kind: "primary",
            run: async () => {
              const started = await api.compress(share, { dir: path, names: list.map((e) => e.name), format, name: input.value.trim() });
              track({ task: started.task, title: `${share}/${started.target}`, done: (ok) => ok && refresh([started.target.split("/").pop()]) });
            },
          },
        ],
      });
      input.select();
    },
    /** Opens an archive into a folder: by default one of its name beside it, made if missing. */
    extract(e) {
      const archivePath = pathOf(e);
      const stem = archiveStem(e.name);
      const input = h("input", { id: "fx-dest", type: "text", autocomplete: "off", spellcheck: "false" });
      input.value = joinPath(path, stem);
      const replace = checkbox("fx-replace", t("files.extract_replace"), false);
      openDialog({
        title: t("files.extract_title", { name: e.name }),
        body: h(
          "form",
          { onsubmit: (ev) => ev.preventDefault() },
          field("fx-dest", t("files.extract_to", { share }), input, t("files.extract_help")),
          replace.row,
        ),
        actions: [
          {
            label: t("files.extract"),
            kind: "primary",
            run: async () => {
              const to = input.value.trim().replace(/^\/+|\/+$/g, "");
              const started = await api.extract(share, { path: archivePath, to, replace: replace.input.checked });
              track({ task: started.task, title: `${share}/${archivePath}`, done: (ok) => ok && (parentOf(to) === path ? refresh([to.split("/").pop()]) : refresh()) });
            },
          },
        ],
      });
      input.setSelectionRange(input.value.length - stem.length, input.value.length);
    },
    async copyNetworkPath() {
      const list = selected();
      const text = (list.length ? list.map((e) => networkPath(pathOf(e))) : [networkPath(path)]).join("\n");
      if (text && (await copyText(text))) toast(t("files.path_copied"));
    },
    /** To the recycle bin when the share has one (asked first only when it goes for good: Shift+Delete, no bin, or
     * from the bin itself). */
    async remove(forever = false) {
      const list = selected();
      if (!list.length) return;
      const final = forever || inBin || !shareInfo.recycle;
      const go = async () => {
        await api.deleteFiles(share, list.map(pathOf), final);
        await refresh();
      };
      if (!final) {
        try {
          await go();
          toast(t("files.to_bin", { n: list.length }));
        } catch (err) {
          toast(err.message, "error");
        }
        return;
      }
      openDialog({
        title: list.length === 1 ? t("files.delete_one", { name: list[0].name }) : t("files.delete_many", { n: list.length }),
        body: h("p", {}, t("files.delete_text")),
        actions: [{ label: t("files.delete_forever"), kind: "danger", run: go }],
      });
    },
    async restore() {
      const list = selected();
      if (!list.length) return;
      try {
        const answer = await api.restoreFiles(share, list.map(pathOf));
        toast(t("files.restored", { n: answer.places.length }));
        await refresh();
      } catch (err) {
        toast(err.message, "error");
      }
    },
    emptyBin() {
      openDialog({
        title: t("files.empty_bin_title"),
        body: h("p", {}, t("files.empty_bin_text", { share })),
        actions: [
          {
            label: t("files.empty_bin"),
            kind: "danger",
            run: async () => {
              await api.emptyBin(share);
              go(share);
            },
          },
        ],
      });
    },
    // as in Windows: made at once with a free name, then the name is typed in place
    async newFolder() {
      const name = freeName(t("files.new_folder_name"), new Set(all.map((e) => e.name)));
      try {
        await api.makeDir(share, joinPath(path, name));
        await refresh([name]);
        nameInPlace(name, (chosen) => api.renameFile(share, joinPath(path, name), joinPath(path, chosen)));
      } catch (err) {
        toast(err.message, "error");
      }
    },
    async newText() {
      const name = freeName(t("files.new_text_name"), new Set(all.map((e) => e.name)));
      try {
        await api.uploadFile(share, joinPath(path, name), new Uint8Array(0), false);
        await refresh([name]);
        nameInPlace(name, (chosen) => api.renameFile(share, joinPath(path, name), joinPath(path, chosen)));
      } catch (err) {
        toast(err.message, "error");
      }
    },
    send() {
      const input = h("input", { type: "file", multiple: true });
      input.addEventListener("change", () => sendAll([...input.files].map((file) => ({ file, rel: file.name }))));
      input.click();
    },
    selectAll: () => view.selectNames(view.entries.map((e) => e.name)),
    invert: () => view.selectNames(view.entries.filter((e) => !view.selection.has(keyOf(e))).map(keyOf)),
    properties() {
      const list = selected();
      const target = list.length ? list : null;
      const total = (target || []).reduce((s, e) => s + (e.kind === "file" ? e.size : 0), 0);
      // folders are counted by the server, with everything they hold
      const sizeCell = h("dd", {}, target && !target.some((e) => e.kind === "dir") ? fmt.size(total) : t("files.counting"));
      if (!target || target.some((e) => e.kind === "dir")) {
        const groups = new Map();
        for (const e of target || []) {
          const dir = parentOf(pathOf(e));
          groups.set(dir, [...(groups.get(dir) || []), e.name]);
        }
        const asks = target ? [...groups].map(([dir, names]) => api.sizeOf(share, dir, names)) : [api.sizeOf(share, path)];
        Promise.all(asks)
          .then((all) => {
            const sum = all.reduce((a, b) => ({ files: a.files + b.files, folders: a.folders + b.folders, bytes: a.bytes + b.bytes, cut: a.cut || b.cut }), { files: 0, folders: 0, bytes: 0, cut: false });
            sizeCell.textContent = `${fmt.size(sum.bytes)} · ${t("files.counted", { files: sum.files, folders: sum.folders })}${sum.cut ? ` ${t("files.counted_cut")}` : ""}`;
          })
          .catch((err) => (sizeCell.textContent = err.message));
      }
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
          sizeCell,
          h("dt", {}, t("files.col.modified")),
          h("dd", {}, target && target.length === 1 && target[0].modified ? dates.format(new Date(target[0].modified * 1000)) : ""),
        ),
        actions: [],
      });
    },
  };

  /** Sends files (with their folders, from a drop) into this folder, one after the other, asking first what to do
   * with the names already there (a folder already there is merged into). */
  async function sendAll(items) {
    const taken = new Set(all.map((e) => e.name));
    const kinds = new Map(all.map((e) => [e.name, e.kind]));
    const tops = [...new Set(items.map((i) => i.rel.split("/")[0]))].filter((n) => taken.has(n));
    const rename = new Map();
    const replace = new Set();
    if (tops.length) {
      const answers = await askConflicts(tops.map((n) => ({ name: n, dir: kinds.get(n) === "dir" })), path.split("/").pop() || share);
      if (!answers) return;
      for (const n of tops) {
        const choice = answers.get(n);
        if (choice === "replace") replace.add(n);
        else if (choice === "both") {
          rename.set(n, freeName(n, taken));
          taken.add(rename.get(n));
        } else rename.set(n, null);
      }
    }
    items = items
      .filter((i) => rename.get(i.rel.split("/")[0]) !== null)
      .map((i) => {
        const [top, ...rest] = i.rel.split("/");
        const name = rename.get(top) || top;
        return { ...i, rel: [name, ...rest].join("/"), replace: replace.has(top) };
      });
    // the folders first (one after the other, the shallow ones first), then the files go to the queue of uploads
    const folders = [...new Set(items.flatMap((i) => i.rel.split("/").slice(0, -1).map((_, k, parts) => parts.slice(0, k + 1).join("/"))))];
    folders.sort((x, y) => x.split("/").length - y.split("/").length);
    for (const f of folders) await api.makeDir(share, joinPath(path, f)).catch(() => {});
    upload(items.map((i) => ({ file: i.file, share, path: joinPath(path, i.rel), replace: Boolean(i.replace) })));
    if (folders.length) await refresh();
  }

  // a file that arrived in this folder shows at once (several arriving together: one reading of the folder)
  let refreshTimer = 0;
  const stopListening = onFinished((done) => {
    if (!view.el.isConnected) {
      stopListening();
      return;
    }
    if (done.share === share && parentOf(done.path) === path) {
      clearTimeout(refreshTimer);
      refreshTimer = setTimeout(() => refresh(), 300);
    }
  });

  // ----- menus
  const readOnly = t("files.read_only");
  function itemMenu(index) {
    const e = view.entries[index];
    const n = view.selection.size;
    const items = [];
    if (inBin) {
      if (n === 1 && e.kind === "dir") items.push({ label: t("files.open"), iconName: "folder", onClick: () => actions.open(e) });
      items.push({ label: t("files.restore"), iconName: "back", disabled: !canWrite, reason: readOnly, onClick: actions.restore });
      items.push({ label: t("files.delete_forever"), iconName: "trash", danger: true, disabled: !canWrite, reason: readOnly, onClick: () => actions.remove(true) });
      items.push({ separator: true }, { label: t("act.properties"), iconName: "info", onClick: actions.properties });
      return items;
    }
    if (n === 1) {
      items.push({ label: t("files.open"), iconName: e.kind === "dir" ? "folder" : "file", onClick: () => actions.open(e) });
      if (e.kind === "file" && kindOf(e) !== "text") items.push({ label: t("files.edit_text"), iconName: "filetext", onClick: () => actions.edit(e) });
      if (showable(e)) items.push({ label: t("files.open_browser"), iconName: "external", onClick: () => actions.browser(e) });
    }
    items.push({ label: t("files.download"), iconName: "download", onClick: actions.download });
    if (n === 1 && e.kind === "file" && archiveStem(e.name)) items.push({ label: t("files.extract_dots"), iconName: "folder", disabled: !canWrite, reason: readOnly, onClick: () => actions.extract(e) });
    items.push({ label: t("files.compress_dots"), iconName: "archive", disabled: !canWrite, reason: readOnly, onClick: actions.compress });
    items.push({ separator: true });
    items.push({ label: t("files.cut"), iconName: "cut", disabled: !canWrite, reason: readOnly, onClick: actions.cut });
    items.push({ label: t("files.copy"), iconName: "copy", onClick: actions.copy });
    if (n === 1 && e.kind === "dir" && clip) items.push({ label: t("files.paste_into"), iconName: "paste", disabled: !canWrite, reason: readOnly, onClick: () => actions.paste(pathOf(e)) });
    if (shareInfo.host) items.push({ label: t("files.copy_network_path"), iconName: "network", onClick: actions.copyNetworkPath });
    items.push({ separator: true });
    items.push({ label: t("files.delete"), iconName: "trash", danger: true, disabled: !canWrite, reason: readOnly, onClick: actions.remove });
    items.push({ label: t("files.rename"), iconName: "rename", disabled: !(canWrite && n === 1), reason: canWrite ? t("files.one_only") : readOnly, onClick: actions.rename });
    items.push({ separator: true }, { label: t("act.properties"), iconName: "info", onClick: actions.properties });
    return items;
  }
  function backgroundMenu() {
    if (inBin) {
      return [
        { label: t("app.reload"), iconName: "refresh", onClick: () => refresh() },
        { label: t("files.empty_bin"), iconName: "trash", danger: true, disabled: !canWrite, reason: readOnly, onClick: actions.emptyBin },
      ];
    }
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
      ...(shareInfo.host ? [{ label: t("files.copy_network_path"), iconName: "network", onClick: actions.copyNetworkPath }] : []),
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

  function togglePreview() {
    setPref({ preview: !prefs.preview });
    reload();
  }

  function setView(id) {
    if (prefs.view === id) return;
    setPref({ view: id });
    reload();
  }

  function setPref(change) {
    prefs = normalizePrefs({ ...prefs, ...change });
    savePrefs();
    if ("hidden" in change || "extensions" in change || "sort" in change || "desc" in change) {
      view.setEntries(visible());
      updateStatus();
    }
  }

  // ----- the list (made again for the results of a search, which have their own columns)
  let view = null;
  const makeView = (entries) => fileView({
    mode: inBin || results ? "details" : prefs.view,
    thumb: (e) => (kindOf(e) === "image" ? rawUrl(share, pathOf(e), true) : null),
    entries,
    columns: inBin ? BIN_COLUMNS : results ? SEARCH_COLUMNS : prefs.columns,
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
    onColumns: (columns) => (inBin || results ? null : setPref({ columns })),
    onColumnMenu: (ev) => (inBin || results ? null : columnMenu(ev)),
    onDragItems: (ev, names) => (results ? null : dragItems(ev, names)),
    onKey: (e) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      if (ctrl && k === "c" && view.selection.size) actions.copy();
      else if (ctrl && k === "x" && view.selection.size && canWrite) actions.cut();
      else if (ctrl && k === "v" && clip && canWrite) actions.paste();
      else if (e.key === "Delete" && view.selection.size && canWrite) actions.remove(e.shiftKey);
      else if (e.key === "F2" && view.selection.size === 1 && canWrite) actions.rename();
      else if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) goUp();
      else if (e.key === "F5") refresh();
      else if (e.altKey && e.key.toLowerCase() === "p" && !inBin) togglePreview();
      else return false;
      e.preventDefault();
      return true;
    },
  });
  view = makeView(visible());
  const goUp = () => (path ? go(share, parentOf(path)) : go(null));

  /**
   * Moving things with the mouse: onto a folder of the list or a part of the address bar. A move by default, a copy
   * with Ctrl held when letting go; a label under the pointer says which, and where; Escape gives up.
   */
  function dragItems(start, names) {
    const paths = names.map((n) => joinPath(path, n));
    const badge = h("div", { class: "fx-dragbadge" });
    document.body.append(badge);
    let target = null;
    let copy = false;
    let crumbEl = null;
    const where = (ev) => {
      copy = ev.ctrlKey || ev.metaKey;
      badge.style.transform = `translate(${ev.clientX + 14}px, ${ev.clientY + 18}px)`;
      const el = document.elementFromPoint(ev.clientX, ev.clientY);
      const crumb = el && el.closest("[data-crumb]");
      if (crumbEl && crumbEl !== crumb) crumbEl.classList.remove("drop");
      crumbEl = null;
      target = null;
      let row = -1;
      if (crumb) {
        target = crumb.dataset.crumb.slice(1);
        crumbEl = crumb;
      } else if (el && view.el.contains(el)) {
        row = view.indexAt(ev.clientX, ev.clientY);
        const e = view.entries[row];
        if (e && e.kind === "dir" && !names.includes(e.name)) target = joinPath(path, e.name);
        else row = -1;
      }
      view.setDropTarget(row);
      const moving = !copy;
      const ok = target !== null && canWrite && !(moving && target === path) && !paths.some((p) => target === p || target.startsWith(`${p}/`));
      if (crumbEl) crumbEl.classList.toggle("drop", ok);
      badge.classList.toggle("no", target !== null && !ok);
      const label = target === null ? "" : target.split("/").pop() || share;
      badge.textContent = target === null ? t("files.drag_n", { n: names.length }) : !canWrite ? readOnly : ok ? t(copy ? "files.drag_copy" : "files.drag_move", { n: names.length, name: label }) : t("files.drag_no");
      return ok;
    };
    let ok = where(start);
    const move = (ev) => {
      ok = where(ev);
    };
    const end = (ev, cancel) => {
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("keydown", key, true);
      badge.remove();
      view.setDropTarget(-1);
      if (crumbEl) crumbEl.classList.remove("drop");
      if (!cancel && ev && where(ev)) transfer(paths, share, target, !copy);
    };
    const up = (ev) => end(ev, false);
    const key = (ev) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        end(null, true);
      }
    };
    window.addEventListener("pointermove", move, true);
    window.addEventListener("pointerup", up, true);
    window.addEventListener("keydown", key, true);
    void ok;
  }

  // ----- the address bar: parts to click, the chevron of each lists its folders, a click on the empty part types
  function crumbs() {
    const box = h("div", { class: "fx-crumbs", title: t("files.type_path") });
    const parts = [{ label: share, path: "" }];
    let acc = "";
    for (const part of path ? path.split("/") : []) {
      acc = joinPath(acc, part);
      if (acc === ".recycle") continue;
      parts.push({ label: acc === binRoot ? t("files.bin") : part, path: acc });
    }
    box.append(h("button", { type: "button", class: "crumb", onclick: () => go(null) }, icon("pc")), chevron(null));
    parts.forEach((p, i) => {
      box.append(h("button", { type: "button", class: "crumb", dataset: { crumb: `/${p.path}` }, onclick: () => go(share, p.path) }, p.label));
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
  search.title = t("files.search_help");
  search.addEventListener("input", () => {
    if (results) {
      if (!search.value.trim()) leaveSearch();
      return;
    }
    filter = search.value;
    view.setEntries(visible());
    updateStatus();
  });
  search.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && search.value.trim()) {
      e.preventDefault();
      runSearch(search.value.trim());
    } else if (e.key === "Escape") {
      search.value = "";
      if (results) leaveSearch();
      else {
        filter = "";
        view.setEntries(visible());
        updateStatus();
      }
    }
  });

  /** Searches the folder and all the folders under it; the results take the place of the list. */
  async function runSearch(query) {
    searchNote.textContent = t("files.searching");
    try {
      const found = await api.search(share, path, query);
      results = { query, cut: found.cut, entries: found.entries.map((f) => ({ ...f, key: joinPath(f.dir, f.name) })) };
      remount(results.entries);
      searchNote.textContent = t(found.cut ? "files.results_cut" : "files.results", { n: found.entries.length, query });
    } catch (err) {
      searchNote.textContent = "";
      toast(err.message, "error");
    }
  }
  function leaveSearch() {
    results = null;
    filter = "";
    searchNote.textContent = "";
    remount(visible());
  }
  function remount(entries) {
    const old = view;
    view = makeView(entries);
    wire(view.el);
    old.destroy();
    old.el.replaceWith(view.el);
    updateStatus();
    view.el.focus({ preventScroll: true });
  }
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
  const binNote = h("span", { class: "muted small" });
  if (inBin) {
    api
      .binInfo(share)
      .then((b) => {
        binNote.textContent = `${t("files.bin_holds", { n: b.files, size: fmt.size(b.bytes) })} · ${b.days ? t("files.bin_days", { n: b.days }) : t("files.bin_forever")}`;
      })
      .catch(() => {});
  }
  function drawCommands() {
    const n = view ? view.selection.size : 0;
    if (inBin) {
      cmdbar.replaceChildren(
        textButton("back", share, false, () => go(share)),
        sep(),
        textButton("back", t("files.restore"), !(n && canWrite), actions.restore),
        textButton("trash", t("files.delete_forever"), !(n && canWrite), () => actions.remove(true)),
        sep(),
        textButton("trash", t("files.empty_bin"), !canWrite, actions.emptyBin),
        h("span", { class: "spacer" }),
        binNote,
      );
      return;
    }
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
      ...[
        ["icons-large", "files.view_large"],
        ["icons-medium", "files.view_medium"],
        ["list", "files.view_list"],
        ["details", "files.view_details"],
      ].map(([id, label]) => ({ label: t(label), checked: prefs.view === id, onClick: () => setView(id) })),
      { label: t("files.preview_pane"), checked: prefs.preview, onClick: togglePreview },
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
      ...(shareInfo.recycle ? [textButton("bin", t("files.bin"), false, () => go(share, binRoot))] : []),
    );
  }

  // ----- files dropped from the computer are sent here; where the list was left is remembered
  function wire(listBox) {
    listBox.addEventListener("dragover", (ev) => {
      if (!canWrite || results || ![...ev.dataTransfer.types].includes("Files")) return;
      ev.preventDefault();
      listBox.classList.add("dropping");
    });
    listBox.addEventListener("dragleave", () => listBox.classList.remove("dropping"));
    listBox.addEventListener("drop", async (ev) => {
      if (!canWrite || results || !ev.dataTransfer.files.length) return;
      ev.preventDefault();
      listBox.classList.remove("dropping");
      sendAll(await dropped(ev.dataTransfer));
    });
    listBox.addEventListener("scroll", () => !results && memory.set(key, { ...(memory.get(key) || {}), scrollTop: listBox.scrollTop }), { passive: true });
  }
  wire(view.el);
  const listBox = view.el;
  requestAnimationFrame(() => {
    if (remembered.scrollTop) view.scrollTop = remembered.scrollTop;
    if (remembered.selection) view.selectNames(remembered.selection, false);
    updateStatus();
    listBox.focus({ preventScroll: true });
  });

  drawCommands();
  return h("div", { class: "page explorer" }, addressBar, cmdbar, h("div", { class: "fx-main" }, listBox, preview ? preview.el : null), status);
}

/** The name of an archive without its end, or "" when it is not one that can be opened. */
function archiveStem(name) {
  const m = /^(.+?)\.(tar\.gz|tar\.bz2|tar\.xz|tar\.zst|tgz|tbz2|txz|tzst|zip|7z|rar|tar)$/i.exec(name);
  return m ? m[1] : "";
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
