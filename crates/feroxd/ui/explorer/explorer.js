// The file explorer, in the manner of the one of Windows 11 (the right-click menu in the manner of Windows 10).
//
// One explorer for every place: "This NAS" (the shares open to the person, shown as drives) and the folders of the
// shares are the same list (explorer/view.js), with the same views, selection, rectangle and menus. The explorer does
// not know where it lives: it is given a way to move (`ctx`): the Files page moves through the address of the page,
// the folder picker (pickFolder) through a history of its own. In the picker, only folders are listed and a folder is
// chosen at the bottom; everything else (making, renaming, deleting folders) works as in the page.
//
// Every right comes from the server: in a share open for reading only, what writes is greyed with the reason.

import { h, icon } from "../dom.js";
import { t, lang } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { copyText, dropdown, openDialog, openFloating, toast, checkbox } from "../components.js";
import { openMenu } from "../contextmenu.js";
import { whoAmI, can } from "../perm.js";
import { loadIcons, fileIcon, setFileIcon } from "../icons.js";
import { fileView } from "./view.js";
import { COLUMNS, BIN_COLUMNS, SEARCH_COLUMNS, DRIVE_COLUMNS, normalizePrefs, placeOf, folderOwn, withFolder, mostlyPictures, routeOf, joinPath, parentOf, sortEntries, extensionOf, freeName, parseTypedPath, displayPath, archiveStem, archiveBase } from "./model.js";
import { upload, download as downloadInBlocks, onFinished, track } from "./transfers.js";
import { BLOCK } from "../transfer/blocks.js";
import { pickSink } from "../transfer/sinks.js";
import * as history from "./undo.js";
import { shellQuote } from "../shell.js";
import { kindOf, showable, rawUrl, download, openInBrowser, openEditor, openImage, openPdf, openMedia, previewPane, IMAGE } from "./viewers.js";
import { hasVersions, openVersions } from "./versions.js";
import { focusShare } from "../pages/shares.js";
import { openLinkDialog } from "../pages/links.js";

/** What was cut or copied: {share, paths, cut}. Kept while the person moves. */
let clip = null;
/** The settings of the explorer of this person (columns, sort…), loaded once from the server. */
let prefs = null;
/** Where each folder was left (scroll and selection), to find it again with the back button. */
const memory = new Map();

/** The kinds of archive of the "Compress to" menu, in its order. */
const ARCHIVE_FORMATS = [
  ["zip", "files.fmt_zip"],
  ["7z", "files.fmt_7z"],
  ["tar", "files.fmt_tar"],
  ["tar.gz", "files.fmt_targz"],
];
/** All the kinds of archive that can be made (the window of more options): [format, label, end of the name]. */
const ALL_FORMATS = [
  ["zip", "ZIP", ".zip"],
  ["7z", "7z", ".7z"],
  ["tar", "TAR", ".tar"],
  ["tar.gz", "TAR.GZ", ".tar.gz"],
  ["tar.xz", "TAR.XZ", ".tar.xz"],
  ["tar.zst", "TAR.ZST", ".tar.zst"],
  ["tar.bz2", "TAR.BZ2", ".tar.bz2"],
];
const LEVELS = ["store", "fastest", "fast", "normal", "maximum"];
const METHODS = [
  ["lzma2", "LZMA2"],
  ["lzma", "LZMA"],
  ["ppmd", "PPMd"],
  ["bzip2", "BZip2"],
  ["deflate", "Deflate"],
];

/** The views, in the order of the menus. */
const VIEW_CHOICES = [
  ["icons-large", "files.view_large"],
  ["icons-medium", "files.view_medium"],
  ["icons-small", "files.view_small"],
  ["list", "files.view_list"],
  ["details", "files.view_details"],
  ["tiles", "files.view_tiles"],
];

/**
 * What a place shows: the shares (always: the address bar lists them) and, in a share, the folder.
 * `{shares, where, listing, error}`.
 */
export async function loadPlace(where) {
  const [shares, savedPrefs] = await Promise.all([api.myShares(), prefs ? Promise.resolve(null) : api.explorerPrefs().catch(() => null), loadIcons()]);
  if (!prefs) prefs = normalizePrefs(savedPrefs);
  if (!where.share) return { shares, where, listing: null };
  try {
    return { shares, where, listing: await api.files(where.share, where.path) };
  } catch (e) {
    return { shares, where, listing: null, error: e.message };
  }
}

/** Documents of LibreOffice and of Microsoft Office: they may hold a picture of their first page. */
const OFFICE = new Set(["odt", "ods", "odp", "odg", "ott", "ots", "otp", "otg", "docx", "docm", "dotx", "xlsx", "xlsm", "xltx", "pptx", "pptm", "potx", "ppsx"]);

/** Whether the server may make a small picture of a file. */
function thumbable(entry) {
  const kind = kindOf(entry);
  return kind === "image" || kind === "pdf" || (kind === "file" && OFFICE.has(extensionOf(entry.name)));
}

function savePrefs() {
  api.setExplorerPrefs(prefs).catch(() => {});
}

function typeText(entry) {
  if (entry.kind === "share") return entry.right === "rw" ? t("files.type.share") : t("files.type.share_ro");
  if (entry.kind === "dir") return t("files.type.dir");
  if (entry.kind === "link") return t("files.type.link");
  const ext = extensionOf(entry.name);
  if (IMAGE.has(ext)) return t("files.type.image", { ext: ext.toUpperCase() });
  return ext ? t("files.type.file", { ext: ext.toUpperCase() }) : t("files.type.plain");
}

const dateFormat = () => new Intl.DateTimeFormat(lang() === "fr" ? "fr-FR" : undefined, { dateStyle: "short", timeStyle: "short" });

/** A share as an item of the list, a drive. */
function driveOf(s) {
  const room = (s.used_bytes || 0) + (s.available_bytes || 0);
  return { ...s, kind: "share", size: s.total_bytes ?? 0, room, ratio: room ? s.used_bytes / room : 0, modified: 0 };
}

/** The bar of how full a drive is (red past 90 %). */
function driveBar(d) {
  if (d.total_bytes === null || d.total_bytes === undefined) return null;
  const fill = h("i", { class: d.ratio >= 0.9 ? "full" : "" });
  fill.style.width = `${Math.round(d.ratio * 100)}%`;
  return h("span", { class: "drive-bar" }, fill);
}

function navButton(name, label, onClick, disabled = false) {
  const b = h("button", { type: "button", class: "btn fx-btn icon-only", title: label, "aria-label": label, disabled }, icon(name));
  b.addEventListener("click", onClick);
  return b;
}

function textButton(name, label, disabled, onClick) {
  const b = h("button", { type: "button", class: "btn fx-btn", title: label, disabled }, icon(name), label);
  b.addEventListener("click", onClick);
  return b;
}

function sep() {
  return h("span", { class: "fx-sep" });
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

// ------------------------------------------------------------------------------------------------- the explorer

/**
 * The explorer at a place (`data` from loadPlace). `ctx`: `{go(share, path), back(), forward(), reload(),
 * pick?: {label, choose(share, path), cancel()}}`. Returns its element.
 */
export function explorerView(data, ctx) {
  const { share, path } = data.where;
  if (share && !data.listing) {
    return h(
      "div",
      { class: "page explorer" },
      h("div", { class: "fx-address" }, h("div", { class: "fx-navbtns" }, navButton("back", t("files.back"), () => ctx.back()), navButton("up", t("files.up"), () => ctx.go(null))), h("div", { class: "fx-crumbs" }, displayPath(share, path))),
      h("p", { class: "win-error pad" }, data.error || t("err.generic")),
      ctx.pick ? h("div", { class: "fx-pick" }, h("span", { class: "spacer" }), h("button", { type: "button", class: "btn", onclick: () => ctx.pick.cancel() }, t("app.cancel"))) : null,
    );
  }
  const go = (s, p = "") => ctx.go(s, p);
  const pick = ctx.pick || null;
  const atRoot = !share;
  const listing = data.listing;
  const canWrite = !atRoot && listing.right === "rw";
  // somebody who came with a link may send files, and nothing more: no moving, renaming, removing or editing
  const canChange = canWrite && !whoAmI().visitor;
  const binRoot = `.recycle/${whoAmI().user}`;
  /** In the recycle bin of the person: things are put back or deleted for good, nothing else. */
  const inBin = !atRoot && (path === binRoot || path.startsWith(`${binRoot}/`));
  const originOf = (e) => {
    const rest = joinPath(path, e.name).slice(binRoot.length + 1);
    return `${share}/${parentOf(rest)}`.replace(/\/$/, "");
  };
  const key = atRoot ? "#/files" : routeOf(share, path);
  const remembered = memory.get(key) || {};
  const dates = dateFormat();
  let all = atRoot ? data.shares.map(driveOf) : listing.entries;
  let filter = "";
  const shareInfo = atRoot ? {} : data.shares.find((x) => x.name === share) || {};

  // a view and an order of its own, else the ones of every folder (large icons for a folder of pictures)
  const place = atRoot || inBin ? null : placeOf(share, path);
  const own = () => (place ? folderOwn(prefs, place) : {});
  const pictures = Boolean(place) && mostlyPictures(all.filter((e) => prefs.hidden || !e.name.startsWith(".")), (e) => kindOf(e) === "image");
  const usualView = () => (pictures ? "icons-large" : prefs.view);
  const sortKey = () => own().sort ?? prefs.sort;
  const sortDesc = () => own().desc ?? prefs.desc;

  const visible = () => {
    let list = all.filter((e) => prefs.hidden || !e.name.startsWith("."));
    if (pick && !atRoot) list = list.filter((e) => e.kind === "dir");
    if (filter) list = list.filter((e) => e.name.toLowerCase().includes(filter.toLowerCase()));
    return atRoot ? list : sortEntries(list, sortKey(), sortDesc(), typeText);
  };

  const cellText = (e, id) => {
    switch (id) {
      case "name":
        if (prefs.extensions || e.kind !== "file") return e.name;
        return extensionOf(e.name) ? e.name.slice(0, e.name.lastIndexOf(".")) : e.name;
      case "modified":
        return e.modified ? dates.format(new Date(e.modified * 1000)) : "";
      case "type":
        return typeText(e);
      case "size":
        return e.kind === "file" ? fmt.size(e.size) : "";
      case "total":
        return e.total_bytes === null || e.total_bytes === undefined ? "" : fmt.size(e.total_bytes);
      case "free":
        return e.available_bytes === null || e.available_bytes === undefined ? "" : fmt.size(e.available_bytes);
      case "description":
        return e.description || "";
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
  /** The lines under the name in the tiles view: how full a drive is; the type and the size of a file. */
  const tileLines = (e) => {
    if (e.kind === "share") return [driveBar(e), e.total_bytes === null || e.total_bytes === undefined ? "" : t("files.free_of", { free: fmt.size(e.available_bytes), total: fmt.size(e.total_bytes) })];
    return [typeText(e), e.kind === "file" ? fmt.size(e.size) : ""];
  };

  const currentView = () => (atRoot ? prefs.drives_view : own().view ?? usualView());

  // ----- the status bar
  const countEl = h("span", {});
  const selEl = h("span", {});
  const viewSwitch = h(
    "span",
    { class: "fx-viewswitch" },
    ...[
      ["details", "list", "files.view_details"],
      [atRoot ? "tiles" : "icons-large", "image", atRoot ? "files.view_tiles" : "files.view_large"],
    ].map(([id, iconName, label]) => {
      const b = h("button", { type: "button", class: `btn fx-btn icon-only${currentView() === id ? " on" : ""}`, title: t(label), "aria-label": t(label), "aria-pressed": String(currentView() === id) }, icon(iconName));
      b.addEventListener("click", () => setView(id, true));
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
    if (pick) pickChanged(chosen);
  };

  const keyOf = (e) => e.key ?? e.name;
  const selected = () => view.entries.filter((e) => view.selection.has(keyOf(e)));
  // a result of a search is in its own folder
  const pathOf = (e) => (e.dir !== undefined ? joinPath(e.dir, e.name) : joinPath(path, e.name));
  /** The results of a search shown instead of the folder: {query, entries, cut}, or null. */
  let results = null;
  const preview = !atRoot && !pick && !inBin && prefs.preview ? previewPane({ share, pathOf, fileIconOf: (e, size = 20) => fileIcon(e.name, e.kind, size), thumbOf: (e) => thumbOf(e) }) : null;

  /** Reads the place again and keeps the selection (after a change made here). */
  async function refresh(select = null) {
    if (results) {
      await runSearch(results.query);
      return;
    }
    try {
      all = atRoot ? (await api.myShares()).map(driveOf) : (await api.files(share, path)).entries;
      view.setEntries(visible());
      if (select) view.selectNames(select);
      updateStatus();
    } catch (e) {
      toast(e.message, "error");
    }
  }

  const hostOf = (name) => (data.shares.find((x) => x.name === name) || {}).host;
  const networkPath = (s, p) => (hostOf(s) ? `\\\\${hostOf(s)}\\${s}${p ? `\\${p.split("/").join("\\")}` : ""}` : "");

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
      history.moved(fromShare, share, list.map((p) => ({ from: p, to: joinPath(to, names[p] || p.split("/").pop()) })), cut);
      if (cut && clip && clip.cut) clip = null;
      const landed = list.map((p) => names[p] || p.split("/").pop());
      await refresh(to === path ? landed : null);
    } catch (err) {
      if (!err.cancelled) toast(err.message, "error");
      await refresh();
    }
  }

  async function renameTo(from, to) {
    await api.renameFile(share, from, to);
    history.renamed(share, from, to);
  }

  /** Ctrl+Z and Ctrl+Y: the step undone or done again may be in another folder; this one is read again anyway. */
  async function travel(step) {
    try {
      if (await step()) await refresh();
    } catch (err) {
      toast(t(step === history.undo ? "files.undo_failed" : "files.redo_failed", { error: err.message }), "error");
      await refresh();
    }
  }

  /** Types the name of an item in place; `apply(newName)` does what has to be done. */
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
      if (e.kind === "share") {
        go(e.name);
        return;
      }
      const p = pathOf(e);
      const kind = kindOf(e);
      if (kind === "dir") go(share, p);
      else if (pick) return;
      else if (kind === "image") openImage({ share, dir: path, name: e.name, images: imagesHere() });
      else if (kind === "text") openEditor({ share, path: p, entry: e, canChange, onSaved: () => refresh([e.name]) });
      else if (kind === "pdf") openPdf({ share, path: p });
      else if (kind === "audio" || kind === "video") openMedia({ share, path: p, video: kind === "video" });
      else if (archiveStem(e.name)) actions.extract(e);
      else openEditor({ share, path: p, entry: e, canChange, onSaved: () => refresh([e.name]) });
    },
    edit: (e) => openEditor({ share, path: pathOf(e), entry: e, canChange, onSaved: () => refresh([e.name]) }),
    browser: (e) => openInBrowser(share, pathOf(e)),
    download() {
      const list = selected();
      // a file of more than one block comes in blocks (each checked); the others by the browser's own download
      if (list.length === 1 && list[0].kind === "file" && list[0].size > BLOCK && pickSink(list[0].size)) downloadInBlocks({ share, path: pathOf(list[0]), name: list[0].name, size: list[0].size });
      else if (list.length === 1 && list[0].kind === "file") download(rawUrl(share, pathOf(list[0])), list[0].name);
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
      nameInPlace(e.name, (name) => renameTo(pathOf(e), joinPath(path, name)));
    },
    /**
     * Makes an archive of the selection beside it, as Windows 11 does: named after the item clicked (a free name),
     * then its name is typed in place.
     */
    async compress(format, clicked = null) {
      const list = selected();
      if (!list.length) return;
      const first = clicked && list.includes(clicked) ? clicked : list[0];
      try {
        const started = await api.compress(share, { dir: path, names: list.map((e) => e.name), format, name: archiveBase(first) });
        const made = started.target.split("/").pop();
        track({
          task: started.task,
          title: `${share}/${started.target}`,
          done: async (ok) => {
            if (!ok || !view.el.isConnected) return;
            await refresh([made]);
            nameInPlace(made, (chosen) => renameTo(joinPath(path, made), joinPath(path, chosen)));
          },
        });
      } catch (err) {
        toast(err.message, "error");
      }
    },
    /** The window of every setting of an archive: where it goes, its format, how hard it is squeezed, a password. */
    compressMore(clicked = null) {
      const list = selected();
      if (!list.length) return;
      const first = clicked && list.includes(clicked) ? clicked : list[0];
      compressWindow({
        share,
        dir: path,
        names: list.map((e) => e.name),
        base: archiveBase(first),
        title: list.length === 1 ? t("files.compress_title", { name: first.name }) : t("files.compress_title_n", { n: list.length }),
        shares: data.shares,
        onDone: (target) => (target.share === share && parentOf(target.path) === path && view.el.isConnected ? refresh([target.path.split("/").pop()]) : null),
      });
    },
    /** Opens an archive into a folder: by default one of its name beside it, made if missing; another one is
     * chosen with the folder picker. */
    extract(e) {
      extractWindow({ share, archivePath: pathOf(e), name: e.name, dir: path, shares: data.shares, onDone: (target) => (target.share === share && parentOf(target.path) === path ? refresh([target.path.split("/").pop()]) : null), go });
    },
    async copyNetworkPath() {
      const list = selected();
      const text = atRoot ? list.map((d) => networkPath(d.name, "")).join("\n") : (list.length ? list.map((e) => networkPath(share, pathOf(e))) : [networkPath(share, path)]).join("\n");
      if (text && (await copyText(text))) toast(t("files.path_copied"));
    },
    /** To the recycle bin when the share has one (asked first only when it goes for good: Shift+Delete, no bin, or
     * from the bin itself). */
    async remove(forever = false) {
      const list = selected();
      if (!list.length) return;
      const final = forever || inBin || !shareInfo.recycle;
      const run = async () => {
        const answer = await api.deleteFiles(share, list.map(pathOf), final);
        if (answer.in_bin && answer.in_bin.length) history.binned(share, answer.in_bin);
        await refresh();
      };
      if (!final) {
        try {
          await run();
          toast(t("files.to_bin", { n: list.length }));
        } catch (err) {
          toast(err.message, "error");
        }
        return;
      }
      openDialog({
        title: list.length === 1 ? t("files.delete_one", { name: list[0].name }) : t("files.delete_many", { n: list.length }),
        body: h("p", {}, t("files.delete_text")),
        actions: [{ label: t("files.delete_forever"), kind: "danger", run }],
      });
    },
    async restore() {
      const list = selected();
      if (!list.length) return;
      try {
        const answer = await api.restoreFiles(share, list.map(pathOf));
        history.restored(share, answer.places);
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
        history.madeFolder(share, joinPath(path, name), t("files.undo_not_empty"));
        await refresh([name]);
        nameInPlace(name, (chosen) => renameTo(joinPath(path, name), joinPath(path, chosen)));
      } catch (err) {
        toast(err.message, "error");
      }
    },
    async newText() {
      const name = freeName(t("files.new_text_name"), new Set(all.map((e) => e.name)));
      try {
        await api.uploadFile(share, joinPath(path, name), new Uint8Array(0), false);
        await refresh([name]);
        nameInPlace(name, (chosen) => renameTo(joinPath(path, name), joinPath(path, chosen)));
      } catch (err) {
        toast(err.message, "error");
      }
    },
    send() {
      const input = h("input", { type: "file", multiple: true });
      input.addEventListener("change", () => sendAll([...input.files].map((file) => ({ file, rel: file.name }))));
      input.click();
    },
    selectAll: () => view.selectNames(view.entries.map(keyOf)),
    invert: () => view.selectNames(view.entries.filter((e) => !view.selection.has(keyOf(e))).map(keyOf)),
    /** The previous versions of one item, or of the folder that is open. */
    versions(e = null) {
      openVersions({
        share,
        path: e ? pathOf(e) : path,
        canChange,
        dates,
        go,
        onRestored: (to) => view.el.isConnected && refresh(to !== null && parentOf(to) === path ? [to.split("/").pop()] : null),
      });
    },
    /** The page of the shares, with this share shown (for the people who manage them). */
    editShare(d) {
      focusShare(d.name);
      location.hash = "#/shares";
    },
    properties() {
      const list = selected();
      if (atRoot) {
        if (list.length === 1) driveProperties(list[0]);
        return;
      }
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
          .then((sums) => {
            const sum = sums.reduce((a, b) => ({ files: a.files + b.files, folders: a.folders + b.folders, bytes: a.bytes + b.bytes, cut: a.cut || b.cut }), { files: 0, folders: 0, bytes: 0, cut: false });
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
          h("dd", {}, h("code", {}, displayPath(share, target && target.length === 1 ? parentOf(pathOf(target[0])) : path))),
          h("dt", {}, t("files.col.size")),
          sizeCell,
          h("dt", {}, t("files.col.modified")),
          h("dd", {}, target && target.length === 1 && target[0].modified ? dates.format(new Date(target[0].modified * 1000)) : ""),
        ),
        actions: [],
      });
    },
  };

  function driveProperties(d) {
    openDialog({
      title: d.name,
      body: h(
        "dl",
        { class: "props" },
        h("dt", {}, t("files.col.type")),
        h("dd", {}, typeText(d)),
        d.description ? h("dt", {}, t("files.col.description")) : null,
        d.description ? h("dd", {}, d.description) : null,
        hostOf(d.name) ? h("dt", {}, t("files.network_path")) : null,
        hostOf(d.name) ? h("dd", {}, h("code", {}, networkPath(d.name, ""))) : null,
        d.total_bytes === null || d.total_bytes === undefined ? null : h("dt", {}, t("files.col.total")),
        d.total_bytes === null || d.total_bytes === undefined ? null : h("dd", {}, driveBar(d), t("files.used_free", { used: fmt.size(d.used_bytes), free: fmt.size(d.available_bytes), total: fmt.size(d.total_bytes) })),
        h("dt", {}, t("files.bin")),
        h("dd", {}, d.recycle ? t("app.yes") : t("app.no")),
      ),
      actions: [],
    });
  }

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
    // what comes from a folder is one send, which holds its files
    const groups = new Map();
    const groupOf = (rel) => {
      const [top, ...rest] = rel.split("/");
      if (!rest.length) return null;
      if (!groups.has(top)) groups.set(top, { name: top, open: false });
      return groups.get(top);
    };
    upload(items.map((i) => ({ file: i.file, share, path: joinPath(path, i.rel), replace: Boolean(i.replace), group: groupOf(i.rel) })));
    if (folders.length) await refresh();
  }

  // a file that arrived in this folder shows at once (several arriving together: one reading of the folder)
  let refreshTimer = 0;
  const stopListening = atRoot
    ? () => {}
    : onFinished((done) => {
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
  const viewItems = () => [
    ...VIEW_CHOICES.map(([id, label]) => ({ label: t(label), checked: currentView() === id, onClick: () => setView(id) })),
    ...(atRoot
      ? []
      : [
          { separator: true },
          ...(pick || inBin ? [] : [{ label: t("files.preview_pane"), checked: prefs.preview, onClick: togglePreview }]),
          { label: t("files.show_hidden"), checked: prefs.hidden, onClick: () => setPref({ hidden: !prefs.hidden }) },
          { label: t("files.show_extensions"), checked: prefs.extensions, onClick: () => setPref({ extensions: !prefs.extensions }) },
          {
            label: t("files.compact"),
            checked: prefs.compact,
            onClick: () => {
              setPref({ compact: !prefs.compact });
              ctx.reload();
            },
          },
          ...(place
            ? [
                { separator: true },
                { label: t("files.view_reset"), disabled: !Object.keys(own()).length, onClick: resetFolder },
                { label: t("files.view_apply_all"), onClick: applyEverywhere },
              ]
            : []),
        ]),
  ];
  const sortItems = () => [
    ...prefs.columns.map((c) => ({ label: t(`files.col.${c.id}`), checked: sortKey() === c.id, onClick: () => setSort({ sort: c.id }) })),
    { separator: true },
    { label: t("files.ascending"), checked: !sortDesc(), onClick: () => setSort({ desc: false }) },
    { label: t("files.descending"), checked: sortDesc(), onClick: () => setSort({ desc: true }) },
  ];

  /** The previous versions of an item (or of the folder that is open), when a backup has some. */
  const versionsItem = (e = null) =>
    pick || inBin || (e && !["file", "dir"].includes(e.kind)) || !hasVersions(listing.backed_up, e ? pathOf(e) : path) ? [] : [{ label: t("versions.menu"), iconName: "history", onClick: () => actions.versions(e) }];

  function driveMenu(d) {
    const items = [{ label: t("files.open"), iconName: "folder", onClick: () => go(d.name) }];
    if (!pick) items.push({ label: t("files.open_window"), iconName: "maximize", onClick: () => openExplorerWindow(d.name) });
    if (!pick) items.push({ label: t("files.open_tab"), iconName: "external", onClick: () => window.open(routeOf(d.name), "_blank", "noopener") });
    items.push({ separator: true });
    if (hostOf(d.name)) items.push({ label: t("files.copy_network_path"), iconName: "network", onClick: actions.copyNetworkPath });
    if (!pick && can("shares.manage")) items.push({ label: t("files.edit_share"), iconName: "gear", onClick: () => actions.editShare(d) });
    items.push({ separator: true }, { label: t("act.properties"), iconName: "info", disabled: view.selection.size !== 1, reason: t("files.one_only"), onClick: actions.properties });
    return items;
  }

  function itemMenu(index) {
    const e = view.entries[index];
    if (e.kind === "share") return driveMenu(e);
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
      if (!pick && e.kind === "file" && (!["text", "file"].includes(kindOf(e)) || archiveStem(e.name))) items.push({ label: t("files.edit_text"), iconName: "filetext", onClick: () => actions.edit(e) });
      if (!pick && showable(e)) items.push({ label: t("files.open_browser"), iconName: "external", onClick: () => actions.browser(e) });
    }
    if (!pick) items.push({ label: t("files.download"), iconName: "download", onClick: actions.download });
    if (!pick && n === 1 && e.kind === "file" && archiveStem(e.name)) items.push({ label: t("files.extract_dots"), iconName: "folder", onClick: () => actions.extract(e) });
    items.push({
      label: t("files.compress_to"),
      iconName: "archive",
      disabled: !canChange,
      reason: readOnly,
      items: [
        ...ARCHIVE_FORMATS.map(([format, label]) => ({ label: t(label), onClick: () => actions.compress(format, e) })),
        { separator: true },
        { label: t("files.compress_more"), onClick: () => actions.compressMore(e) },
      ],
    });
    items.push({ separator: true });
    items.push({ label: t("files.cut"), iconName: "cut", disabled: !canChange, reason: readOnly, onClick: actions.cut });
    items.push({ label: t("files.copy"), iconName: "copy", onClick: actions.copy });
    if (!pick && n === 1 && e.kind === "dir") items.push({ label: t("files.open_window"), iconName: "maximize", onClick: () => openExplorerWindow(share, pathOf(e)) });
    if (n === 1 && e.kind === "dir" && clip) items.push({ label: t("files.paste_into"), iconName: "paste", disabled: !canChange, reason: readOnly, onClick: () => actions.paste(pathOf(e)) });
    if (!pick && n === 1 && can("links.use") && ["file", "dir"].includes(e.kind)) items.push({ label: t("links.share_by_link"), iconName: "network", onClick: () => openLinkDialog({ share, path: pathOf(e), kind: e.kind }) });
    if (shareInfo.host) items.push({ label: t("files.copy_network_path"), iconName: "network", onClick: actions.copyNetworkPath });
    if (n === 1) items.push(...versionsItem(e));
    items.push({ separator: true });
    items.push({ label: t("files.delete"), iconName: "trash", danger: true, disabled: !canChange, reason: readOnly, onClick: actions.remove });
    items.push({ label: t("files.rename"), iconName: "rename", disabled: !(canChange && n === 1), reason: canChange ? t("files.one_only") : readOnly, onClick: actions.rename });
    items.push({ separator: true }, { label: t("act.properties"), iconName: "info", onClick: actions.properties });
    return items;
  }

  function backgroundMenu() {
    const viewAndSort = [
      { label: t("files.view"), iconName: "list", items: viewItems() },
      ...(atRoot || inBin || results ? [] : [{ label: t("files.sort_by"), iconName: "sort", items: sortItems() }]),
      { label: t("app.reload"), iconName: "refresh", onClick: () => refresh() },
    ];
    const travels = [
      ...(history.nextUndo() ? [{ label: t("files.undo", { what: t(history.nextUndo()) }), iconName: "back", onClick: () => travel(history.undo) }] : []),
      ...(history.nextRedo() ? [{ label: t("files.redo", { what: t(history.nextRedo()) }), iconName: "forward", onClick: () => travel(history.redo) }] : []),
    ];
    if (travels.length && !atRoot && !pick) viewAndSort.push({ separator: true }, ...travels);
    if (atRoot) {
      return [
        ...viewAndSort,
        ...(!pick && can("shares.manage") ? [{ separator: true }, { label: t("files.add_share"), iconName: "plus", onClick: () => (location.hash = "#/shares") }] : []),
      ];
    }
    if (inBin) {
      return [...viewAndSort, { separator: true }, { label: t("files.empty_bin"), iconName: "trash", danger: true, disabled: !canWrite, reason: readOnly, onClick: actions.emptyBin }];
    }
    return [
      ...viewAndSort,
      { separator: true },
      { label: t("files.paste"), iconName: "paste", disabled: !(clip && canChange), reason: clip ? readOnly : t("files.nothing_to_paste"), onClick: () => actions.paste() },
      { separator: true },
      {
        label: t("files.new"),
        iconName: "plus",
        disabled: !canWrite,
        reason: readOnly,
        items: [
          { label: t("files.new_folder"), iconName: "newfolder", onClick: actions.newFolder },
          ...(pick ? [] : [{ label: t("files.new_text"), iconName: "filetext", onClick: actions.newText }]),
        ],
      },
      ...(pick ? [] : [{ label: t("files.send"), iconName: "upload", disabled: !canWrite, reason: readOnly, onClick: actions.send }]),
      { separator: true },
      { label: t("files.select_all"), iconName: "selectall", onClick: actions.selectAll },
      ...(shareInfo.host ? [{ label: t("files.copy_network_path"), iconName: "network", onClick: actions.copyNetworkPath }] : []),
      ...versionsItem(),
      ...(pick ? [] : [{ label: t("files.open_window"), iconName: "maximize", onClick: () => openExplorerWindow(share, path) }]),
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
          label: t(`files.col.${c.id}`),
          checked: shown,
          disabled: c.id === "name",
          reason: "",
          onClick: () => {
            const columns = shown ? prefs.columns.filter((x) => x.id !== c.id) : [...prefs.columns, { id: c.id, width: c.width }];
            setPref({ columns });
            ctx.reload();
          },
        };
      }),
    });
  }

  function togglePreview() {
    setPref({ preview: !prefs.preview });
    ctx.reload();
  }

  /**
   * The view of this folder (the menu above), or the one of every folder that has none of its own (the buttons at
   * the bottom: this folder follows, unless it is a folder of pictures, which keeps the view chosen there).
   */
  function setView(id, everywhere = false) {
    const was = currentView();
    if (atRoot) setPref({ drives_view: id });
    else if (everywhere) {
      prefs = normalizePrefs({ ...prefs, view: id, folders: withFolder(prefs.folders, place, { view: pictures && id !== "icons-large" ? id : null }) });
      savePrefs();
    } else setFolder({ view: id === usualView() ? null : id });
    if (currentView() !== was) remount(results ? results.entries : visible());
    else drawCommands();
  }

  /** The order of this folder; the same as every folder's is not kept. */
  function setSort(change) {
    const sort = change.sort ?? sortKey();
    const desc = change.desc ?? (change.sort ? false : sortDesc());
    setFolder({ sort: sort === prefs.sort ? null : sort, desc: desc === prefs.desc ? null : desc });
    ctx.reload();
  }

  function setFolder(change) {
    if (!place) return;
    prefs = normalizePrefs({ ...prefs, folders: withFolder(prefs.folders, place, change) });
    savePrefs();
  }

  function resetFolder() {
    setFolder({ view: null, sort: null, desc: null });
    ctx.reload();
  }

  /** Makes the view and the order of this folder the ones of every folder, and forgets what folders had of their own. */
  function applyEverywhere() {
    prefs = normalizePrefs({ ...prefs, view: currentView(), sort: sortKey(), desc: sortDesc(), folders: [] });
    savePrefs();
    ctx.reload();
  }

  function setPref(change) {
    prefs = normalizePrefs({ ...prefs, ...change });
    savePrefs();
    if ("hidden" in change || "extensions" in change || "sort" in change || "desc" in change) {
      view.setEntries(visible());
      updateStatus();
    }
  }

  const thumbOf = (e) => (thumbable(e) ? `/api/files/${encodeURIComponent(share)}/thumb?path=${encodeURIComponent(pathOf(e))}&v=${e.modified}-${e.size}` : null);

  // ----- the list (made again when the view changes, and for the results of a search, which have their own columns)
  let view = null;
  const makeView = (entries) =>
    fileView({
      mode: inBin || results ? "details" : currentView(),
      thumb: thumbOf,
      tileLines,
      entries,
      columns: atRoot ? DRIVE_COLUMNS : inBin ? BIN_COLUMNS : results ? SEARCH_COLUMNS : prefs.columns,
      sort: atRoot ? null : sortKey(),
      desc: sortDesc(),
      compact: prefs.compact,
      cellText: (e, id) => (atRoot && id === "type" ? h("span", { class: "fxd-drivecell" }, typeText(e), driveBar(e)) : cellText(e, id)),
      cellTitle: (e) => (e.kind === "share" && e.description ? `${e.name}\n${e.description}` : e.name),
      isCut: (e) => Boolean(clip && clip.cut && clip.share === share && clip.paths.includes(pathOf(e))),
      title: (id) => t(`files.col.${id}`),
      emptyText: atRoot ? t("files.no_share") : t("files.empty"),
      onOpen: (i) => actions.open(view.entries[i]),
      onContext: (ev, i) => openMenu({ x: ev.clientX, y: ev.clientY, items: i === null ? backgroundMenu() : itemMenu(i), label: i === null ? share || t("files.this_nas") : view.entries[i].name }),
      onSelect: updateStatus,
      onSort: (id) => {
        if (atRoot || inBin || results) return;
        setSort(sortKey() === id ? { desc: !sortDesc() } : { sort: id });
      },
      onColumns: (columns) => (atRoot || inBin || results ? null : setPref({ columns })),
      onColumnMenu: (ev) => (atRoot || inBin || results ? null : columnMenu(ev)),
      onDragItems: (ev, names) => (results || atRoot ? null : dragItems(ev, names)),
      onKey: (e) => {
        const ctrl = e.ctrlKey || e.metaKey;
        const k = e.key.toLowerCase();
        if (atRoot) {
          if (e.key === "F5") refresh();
          else if (e.altKey && e.key === "Enter" && view.selection.size === 1) actions.properties();
          else return false;
        } else if (ctrl && (k === "y" || (k === "z" && e.shiftKey))) travel(history.redo);
        else if (ctrl && k === "z") travel(history.undo);
        else if (ctrl && k === "c" && view.selection.size) actions.copy();
        else if (ctrl && k === "x" && view.selection.size && canChange) actions.cut();
        else if (ctrl && k === "v" && clip && canChange) actions.paste();
        else if (ctrl && e.shiftKey && k === "n" && canWrite) actions.newFolder();
        else if (e.key === "Delete" && view.selection.size && canChange) actions.remove(e.shiftKey);
        else if (e.key === "F2" && view.selection.size === 1 && canChange) actions.rename();
        else if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) goUp();
        else if (e.key === "F5") refresh();
        else if (e.altKey && e.key === "Enter") actions.properties();
        else if (e.altKey && k === "p" && !inBin && !pick) togglePreview();
        else return false;
        e.preventDefault();
        return true;
      },
    });
  view = makeView(visible());
  const goUp = () => (atRoot ? null : path ? go(share, parentOf(path)) : go(null));

  /**
   * Moving things with the mouse: onto a folder of the list or a part of the address bar. A move by default, a copy
   * with Ctrl held when letting go; a label under the pointer says which, and where; Escape gives up.
   */
  function dragItems(start, names) {
    const paths = names.map((n) => joinPath(path, n));
    // as in Windows: the pictures of the first items, stacked, the number of items, and what a drop would do
    const dragged = names.map((n) => view.entries.find((e) => keyOf(e) === n)).filter(Boolean);
    const pics = h(
      "div",
      { class: "fx-drag-pics" },
      ...dragged.slice(0, 3).map((e, i) => {
        const img = fileIcon(e.name, e.kind, 64);
        const thumb = thumbOf(e);
        if (thumb) {
          img.classList.add("thumb");
          img.addEventListener("error", () => (img.classList.remove("thumb"), setFileIcon(img, e.name, e.kind)), { once: true });
          img.src = thumb;
        }
        img.style.setProperty("--i", String(i));
        return img;
      }).reverse(),
    );
    const count = names.length > 1 ? h("span", { class: "fx-drag-count" }, String(names.length)) : null;
    const tip = h("div", { class: "fx-drag-tip" });
    const badge = h("div", { class: "fx-drag", "aria-hidden": "true" }, pics, count, tip);
    document.body.append(badge);
    let target = null;
    let copy = false;
    let crumbEl = null;
    // over another window: another explorer (a copy, a move with Shift), or a terminal (the paths are typed there)
    let away = null;
    const aimAway = (ev, el) => {
      const frame = el.closest("iframe.term-frame");
      if (frame && can("terminal.use") && shareInfo.path) {
        tip.replaceChildren(icon("terminal"), t("files.drag_insert"));
        return { drop: () => frame.dispatchEvent(new CustomEvent("feroxd:insert", { detail: `${paths.map((p) => shellQuote(`${shareInfo.path.replace(/\/$/, "")}/${p}`)).join(" ")} ` })) };
      }
      const other = el.closest("div.explorer");
      const aim = other?.fx?.aim(ev, el);
      if (!aim) return null;
      const moving = ev.shiftKey && canChange;
      const same = aim.share === share;
      const ok = aim.ok && !(same && paths.some((p) => aim.path === p || aim.path.startsWith(`${p}/`))) && !(same && moving && aim.path === path);
      if (!ok) {
        tip.replaceChildren(icon("block"), t("files.drag_no"));
        aim.leave();
        return { refused: true };
      }
      tip.replaceChildren(icon(moving ? "move" : "plus"), t(moving ? "files.drag_move_to" : "files.drag_copy_to", { name: aim.path.split("/").pop() || aim.share }));
      return { leave: aim.leave, drop: () => aim.drop(share, paths, moving).then(() => moving && root.isConnected && refresh()) };
    };
    const where = (ev) => {
      copy = ev.ctrlKey || ev.metaKey;
      badge.style.transform = `translate(${ev.clientX - 24}px, ${ev.clientY - 20}px)`;
      const el = document.elementFromPoint(ev.clientX, ev.clientY);
      away?.leave?.();
      away = null;
      if (el && !root.contains(el)) {
        away = aimAway(ev, el);
        if (away) {
          view.setDropTarget(-1);
          if (crumbEl) crumbEl.classList.remove("drop");
          crumbEl = null;
          target = null;
          badge.classList.toggle("no", Boolean(away.refused));
          return false;
        }
      }
      const crumb = el && el.closest("[data-crumb]");
      if (crumbEl && crumbEl !== crumb) crumbEl.classList.remove("drop");
      crumbEl = null;
      target = null;
      let row = -1;
      if (crumb && root.contains(crumb)) {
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
      const ok = target !== null && canChange && !(moving && target === path) && !paths.some((p) => target === p || target.startsWith(`${p}/`));
      if (crumbEl) crumbEl.classList.toggle("drop", ok);
      badge.classList.toggle("no", target !== null && !ok);
      const label = target === null ? "" : target.split("/").pop() || share;
      if (target === null) tip.replaceChildren(names.length === 1 ? dragged[0]?.name || names[0] : t("files.drag_n", { n: names.length }));
      else if (!ok) tip.replaceChildren(icon("block"), !canWrite ? readOnly : t("files.drag_no"));
      else tip.replaceChildren(icon(copy ? "plus" : "move"), t(copy ? "files.drag_copy_to" : "files.drag_move_to", { name: label }));
      return ok;
    };
    where(start);
    const move = (ev) => where(ev);
    const end = (ev, cancel) => {
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("keydown", key, true);
      badge.remove();
      view.setDropTarget(-1);
      if (crumbEl) crumbEl.classList.remove("drop");
      if (!cancel && ev) {
        const here = where(ev);
        view.setDropTarget(-1);
        crumbEl?.classList.remove("drop");
        if (here) transfer(paths, share, target, !copy);
        else away?.drop?.();
      }
      away?.leave?.();
      badge.remove();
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
  }

  // ----- the address bar: "This NAS" then the parts, the chevron of each lists its folders; a click on the empty part
  // of the bar types the address (/Share/Folder/…, or a network path)
  function crumbs() {
    const box = h("div", { class: "fx-crumbs", title: t("files.type_path") });
    box.append(h("span", { class: "crumb-icon" }, atRoot ? icon("pc") : fileIcon(share, "share", 16)));
    box.append(h("button", { type: "button", class: "crumb", onclick: () => go(null) }, t("files.this_nas")), chevron(null));
    if (!atRoot) {
      const parts = [{ label: share, path: "" }];
      let acc = "";
      for (const part of path ? path.split("/") : []) {
        acc = joinPath(acc, part);
        if (acc === ".recycle") continue;
        parts.push({ label: acc === binRoot ? t("files.bin") : part, path: acc });
      }
      parts.forEach((p, i) => {
        box.append(h("button", { type: "button", class: "crumb", dataset: { crumb: `/${p.path}` }, onclick: () => go(share, p.path) }, p.label));
        if (i < parts.length - 1 || all.some((e) => e.kind === "dir")) box.append(chevron(p.path));
      });
    }
    box.addEventListener("click", (e) => {
      if (e.target === box) editAddress(box);
    });
    return box;
  }
  function chevron(folder) {
    const b = h("button", { type: "button", class: "crumb-sep" }, "›");
    b.addEventListener("click", async (e) => {
      e.stopPropagation();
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
    });
    return b;
  }
  /** The address as text, to type or paste one: `/Docs/Invoices/2025`; a network path or an address of the page is
   * understood too. */
  function editAddress(box) {
    const input = h("input", { type: "text", class: "fx-path-input", spellcheck: "false", "aria-label": t("files.address"), value: displayPath(share, path) });
    box.replaceWith(input);
    input.focus();
    input.select();
    let finished = false;
    const done = (goThere) => {
      if (finished || !input.isConnected) return;
      if (goThere) {
        const place = resolvePlace(input.value, data.shares);
        if (!place) {
          toast(t("files.no_such_place", { path: input.value.trim() }), "error");
          return;
        }
        finished = true;
        go(place.share, place.path);
      }
      finished = true;
      input.replaceWith(crumbBox);
    };
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") done(true);
      else if (e.key === "Escape") done(false);
    });
    input.addEventListener("blur", () => done(false));
  }

  const search = h("input", { type: "search", class: "fx-search", "aria-label": t("files.search_label"), placeholder: t("files.search", { name: atRoot ? t("files.this_nas") : path.split("/").pop() || share }) });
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
    if (e.key === "Enter" && search.value.trim() && !atRoot && !pick) {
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
    const kept = [...old.selection];
    view = makeView(entries);
    wire(view.el);
    old.destroy();
    old.el.replaceWith(view.el);
    view.selectNames(kept, false);
    viewSwitch.querySelectorAll("button").forEach((b, i) => {
      const on = (i === 0 ? "details" : atRoot ? "tiles" : "icons-large") === currentView();
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", String(on));
    });
    updateStatus();
    view.el.focus({ preventScroll: true });
  }
  const crumbBox = crumbs();
  const addressBar = h(
    "div",
    { class: "fx-address" },
    h(
      "div",
      { class: "fx-navbtns" },
      navButton("back", t("files.back"), () => ctx.back(), ctx.canBack ? !ctx.canBack() : false),
      navButton("forward", t("files.forward"), () => ctx.forward(), ctx.canForward ? !ctx.canForward() : false),
      navButton("up", t("files.up"), goUp, atRoot),
      navButton("refresh", t("app.reload"), () => refresh()),
    ),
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
    const viewMenu = dropdown([icon("list"), t("files.view")], viewItems());
    if (atRoot) {
      const one = n === 1 ? selected()[0] : null;
      cmdbar.replaceChildren(
        textButton("folder", t("files.open"), !one, () => one && go(one.name)),
        textButton("info", t("act.properties"), !one, actions.properties),
        ...(!pick && can("shares.manage") ? [textButton("gear", t("files.edit_share"), !one, () => one && actions.editShare(one))] : []),
        sep(),
        viewMenu,
      );
      return;
    }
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
    if (pick) {
      cmdbar.replaceChildren(
        textButton("newfolder", t("files.new_folder_name"), !canWrite, actions.newFolder),
        sep(),
        navButton("rename", t("files.rename"), actions.rename, !(n === 1 && canChange)),
        navButton("trash", t("files.delete"), actions.remove, !(n && canChange)),
        sep(),
        viewMenu,
        h("span", { class: "spacer" }),
        ...(canWrite ? [] : [h("span", { class: "muted small" }, readOnly)]),
      );
      return;
    }
    const newMenu = dropdown([icon("plus"), t("files.new")], [
      { label: t("files.new_folder"), iconName: "newfolder", onClick: () => canWrite && actions.newFolder() },
      { label: t("files.new_text"), iconName: "filetext", onClick: () => canWrite && actions.newText() },
    ]);
    newMenu.querySelector(".btn").disabled = !canWrite;
    const sortMenu = dropdown([icon("sort"), t("files.sort")], sortItems().filter((i) => !i.separator));
    const more = dropdown([icon("more")], [
      { label: t("files.select_all"), iconName: "selectall", onClick: actions.selectAll },
      { label: t("files.invert"), iconName: "selectall", onClick: actions.invert },
      ...(n > 1 ? [] : versionsItem(selected()[0])),
      ...(pick || atRoot ? [] : [{ label: t("files.open_window"), iconName: "maximize", onClick: () => openExplorerWindow(share, path) }]),
      { label: t("act.properties"), iconName: "info", onClick: actions.properties },
    ], { label: t("files.more") });
    cmdbar.replaceChildren(
      newMenu,
      sep(),
      textButton("upload", t("files.send"), !canWrite, actions.send),
      textButton("download", t("files.download"), !n, actions.download),
      sep(),
      navButton("cut", t("files.cut"), actions.cut, !(n && canChange)),
      navButton("copy", t("files.copy"), actions.copy, !n),
      navButton("paste", t("files.paste"), () => actions.paste(), !(clip && canChange)),
      navButton("rename", t("files.rename"), actions.rename, !(n === 1 && canChange)),
      navButton("trash", t("files.delete"), actions.remove, !(n && canChange)),
      sep(),
      sortMenu,
      viewMenu,
      more,
      h("span", { class: "spacer" }),
      ...(canWrite ? [] : [h("span", { class: "muted small" }, readOnly)]),
      ...(shareInfo.recycle ? [textButton("bin", t("files.bin"), false, () => go(share, binRoot))] : []),
    );
  }

  // ----- the picker: the folder chosen is the one selected, or else the one open
  let pickInput = null;
  let pickButton = null;
  function pickFooter() {
    pickInput = h("input", { type: "text", class: "fx-pick-path", spellcheck: "false", "aria-label": t("files.folder") });
    pickButton = h("button", { type: "button", class: "btn primary" }, pick.label);
    const cancel = h("button", { type: "button", class: "btn" }, t("app.cancel"));
    cancel.addEventListener("click", () => pick.cancel());
    const choose = () => {
      const place = resolvePlace(pickInput.value, data.shares);
      if (!place || !place.share) {
        toast(t("files.no_such_place", { path: pickInput.value.trim() }), "error");
        return;
      }
      pick.choose(place.share, place.path);
    };
    pickButton.addEventListener("click", choose);
    pickInput.addEventListener("keydown", (e) => e.key === "Enter" && choose());
    return h("div", { class: "fx-pick" }, h("label", { class: "fx-pick-label" }, t("files.folder")), pickInput, pickButton, cancel);
  }
  function pickChanged(chosen) {
    if (!pickInput) return;
    const one = chosen.length === 1 ? chosen[0] : null;
    const target = one ? (one.kind === "share" ? { share: one.name, path: "" } : { share, path: pathOf(one) }) : { share, path };
    pickInput.value = displayPath(target.share, target.path);
    const rw = target.share ? (target.share === share && !one ? canWrite : (data.shares.find((s) => s.name === target.share) || {}).right === "rw") : false;
    pickButton.disabled = !rw;
    pickButton.title = target.share && !rw ? readOnly : "";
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
  const main = h("div", { class: "fx-main" }, view.el, preview ? preview.el : null);
  requestAnimationFrame(() => {
    if (remembered.scrollTop) view.scrollTop = remembered.scrollTop;
    if (remembered.selection) view.selectNames(remembered.selection, false);
    updateStatus();
    view.el.focus({ preventScroll: true });
  });

  drawCommands();
  const root = h("div", { class: `page explorer${pick ? " picking" : ""}` }, addressBar, cmdbar, main, pick ? pickFooter() : status);
  if (pick) pickChanged([]);
  /** What a drag that comes from another window finds here. */
  if (!pick && !atRoot && !inBin) {
    root.fx = {
      aim(ev, el) {
        const crumb = el.closest("[data-crumb]");
        let into = crumb ? crumb.dataset.crumb.slice(1) : path;
        let row = -1;
        if (!crumb && view.el.contains(el) && !results) {
          row = view.indexAt(ev.clientX, ev.clientY);
          const e = view.entries[row];
          if (e && e.kind === "dir") into = joinPath(path, e.name);
          else row = -1;
        }
        view.setDropTarget(row);
        view.el.classList.toggle("dropping", row < 0 && !crumb);
        crumb?.classList.add("drop");
        const leave = () => {
          view.setDropTarget(-1);
          view.el.classList.remove("dropping");
          crumb?.classList.remove("drop");
        };
        return { share, path: into, ok: canChange, leave, drop: (from, list, cut) => transfer(list, from, into, cut) };
      },
    };
  }
  return root;
}

/** The explorer in a floating window, with a place and a history of its own. */
export async function openExplorerWindow(share = null, path = "") {
  const visited = [{ share, path }];
  let at = 0;
  let win = null;
  let turn = 0;
  const show = async () => {
    const mine = ++turn;
    const where = visited[at];
    const data = await loadPlace(where);
    if (mine !== turn || (win && !win.win.isConnected)) return;
    const root = explorerView(data, {
      go(s, p = "") {
        if (s === where.share && p === where.path) return;
        visited.splice(at + 1, visited.length, { share: s, path: p });
        at += 1;
        show();
      },
      back: () => at > 0 && ((at -= 1), show()),
      forward: () => at < visited.length - 1 && ((at += 1), show()),
      reload: () => show(),
    });
    const title = where.share ? displayPath(where.share, where.path) : t("nav.files");
    if (!win) {
      win = openFloating({ title, body: root, width: 860, height: 540 });
      win.win.classList.add("fx-win");
      // Escape belongs to the explorer (the selection, a drag): it does not close the window
      win.body.addEventListener("keydown", (e) => e.key === "Escape" && e.preventDefault());
    } else {
      win.setTitle(title);
      win.body.replaceChildren(root);
    }
  };
  try {
    await show();
  } catch (e) {
    toast(e.message, "error");
  }
}

/** The place a typed address names, with the share found whatever the case of its letters; null if none. */
function resolvePlace(text, shares) {
  const place = parseTypedPath(text);
  if (!place) return null;
  if (!place.share) return place;
  const found = shares.find((s) => s.name === place.share) || shares.find((s) => s.name.toLowerCase() === place.share.toLowerCase());
  return found ? { share: found.name, path: place.path } : null;
}

// ------------------------------------------------------------------------------------------------- the picker

/**
 * A window to choose a folder: the explorer itself, showing only folders, with its own back and forward. Resolves to
 * {share, path}, or null when given up.
 */
export function pickFolder({ title, start = { share: null, path: "" }, label = t("files.choose_folder"), onOpen = null }) {
  return new Promise((resolve) => {
    const holder = h("div", { class: "fx-picker" });
    const past = [];
    const ahead = [];
    let where = { share: start.share || null, path: start.path || "" };
    let done = false;
    const finish = (value) => {
      if (done) return;
      done = true;
      resolve(value);
      win.close(true);
    };
    let token = 0;
    async function show() {
      const mine = (token += 1);
      const data = await loadPlace(where);
      if (mine !== token || done) return;
      holder.replaceChildren(explorerView(data, ctx));
    }
    const ctx = {
      go(share, path = "") {
        past.push(where);
        ahead.length = 0;
        where = { share, path };
        show();
      },
      back() {
        if (!past.length) return;
        ahead.push(where);
        where = past.pop();
        show();
      },
      forward() {
        if (!ahead.length) return;
        past.push(where);
        where = ahead.pop();
        show();
      },
      reload: show,
      canBack: () => past.length > 0,
      canForward: () => ahead.length > 0,
      pick: { label, choose: (share, path) => finish({ share, path }), cancel: () => finish(null) },
    };
    const win = openFloating({
      title,
      body: holder,
      width: 860,
      height: 560,
      onClose: () => {
        if (!done) {
          done = true;
          resolve(null);
        }
      },
    });
    if (onOpen) onOpen(win);
    show();
  });
}

// ------------------------------------------------------------------------------------------------- extraction

/**
 * The window that opens an archive, in the manner of the one of Windows: the folder it goes to (by default one named
 * as the archive, beside it, made if missing; if it exists, the content goes inside it), Browse… to choose another
 * one with the picker, and whether to open that folder when it is done.
 */
/** The window of more options of "Compress to": the file made (any folder, any share), its format and settings. */
function compressWindow({ share, dir, names, base, title, shares, onDone }) {
  const select = (id, options) => h("select", { id }, options.map(([v, l]) => h("option", { value: v }, l)));
  const row = (id, label, control) => h("div", { class: "frow" }, h("label", { for: id }, label), h("div", { class: "fcontrol" }, control));
  const format = select("fx-cformat", ALL_FORMATS.map(([v, l]) => [v, l]));
  const level = select("fx-clevel", LEVELS.map((l) => [l, t(`files.level.${l}`)]));
  level.value = "normal";
  const method = select("fx-cmethod", METHODS);
  const encryption = select("fx-ccrypt", [
    ["aes256", t("files.aes_zip")],
    ["zipcrypto", t("files.zipcrypto")],
  ]);
  const password = h("input", { id: "fx-cpass", type: "password", autocomplete: "new-password" });
  const again = h("input", { id: "fx-cpass2", type: "password", autocomplete: "new-password" });
  const lock = checkbox("fx-clock", t("files.compress_lock"), false);
  const hideNames = checkbox("fx-chide", t("files.compress_hide_names"), true);
  const lockNote = h("p", { class: "muted small fx-lock-note" }, t("files.need_7zip"));
  // 7-Zip (an optional tool) locks a 7z: asked once the window is open
  let sevenzip = false;
  const file = h("input", { id: "fx-cfile", type: "text", class: "fx-dest", autocomplete: "off", spellcheck: "false" });
  const browse = h("button", { type: "button", class: "btn" }, t("files.browse"));
  const go = h("button", { type: "button", class: "btn primary" }, t("files.compress"));
  const cancel = h("button", { type: "button", class: "btn" }, t("app.cancel"));
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const endOf = (f) => ALL_FORMATS.find((x) => x[0] === f)[2];
  file.value = displayPath(share, joinPath(dir, base + endOf("zip")));

  const levelRow = row("fx-clevel", t("files.compress_level"), level);
  const methodRow = row("fx-cmethod", t("files.compress_method"), method);
  const cryptRow = row("fx-ccrypt", t("files.compress_encryption"), encryption);
  const passRows = [row("fx-cpass", t("files.password"), password), row("fx-cpass2", t("files.password_again"), again)];
  // only what the format has
  const fit = () => {
    const f = format.value;
    const tar = f.startsWith("tar");
    levelRow.hidden = f === "tar";
    level.querySelector('option[value="store"]').hidden = tar;
    if (tar && level.value === "store") level.value = "normal";
    methodRow.hidden = f !== "7z" || level.value === "store";
    const lockable = f === "zip" || f === "7z";
    const usable = f === "zip" || sevenzip;
    lock.row.hidden = !lockable;
    lock.input.disabled = !usable;
    if (!usable) lock.input.checked = false;
    lockNote.hidden = !(f === "7z" && !sevenzip);
    const locked = lockable && lock.input.checked;
    // a 7z is locked with AES-256 only
    cryptRow.hidden = !locked || f !== "zip";
    hideNames.row.hidden = !locked || f !== "7z";
    for (const r of passRows) r.hidden = !locked;
  };
  let was = "zip";
  format.addEventListener("change", () => {
    // the end of the name follows the format
    const value = file.value.trim();
    const leaf = value.split("/").pop();
    const old = endOf(was);
    const stem = leaf.toLowerCase().endsWith(old) ? leaf.slice(0, -old.length) : archiveStem(leaf) || leaf;
    file.value = value.slice(0, value.length - leaf.length) + stem + endOf(format.value);
    was = format.value;
    fit();
  });
  level.addEventListener("change", fit);
  lock.input.addEventListener("change", () => {
    fit();
    if (lock.input.checked) password.focus();
  });
  fit();

  let picker = null;
  const win = openFloating({
    onClose: () => picker && picker.close(),
    title,
    width: 620,
    height: 420,
    body: h(
      "div",
      { class: "fx-extract" },
      h("label", { for: "fx-cfile" }, t("files.compress_file")),
      h("div", { class: "fx-dest-row" }, file, browse),
      h("div", { class: "fx-form" }, row("fx-cformat", t("files.compress_format"), format), levelRow, methodRow, lock.row, lockNote, cryptRow, hideNames.row, ...passRows),
      error,
    ),
    footer: h("div", { class: "float-actions" }, go, cancel),
  });
  api
    .archiveTools()
    .then((tools) => {
      sevenzip = tools.sevenzip;
      fit();
    })
    .catch(() => {});
  cancel.addEventListener("click", () => win.close());
  browse.addEventListener("click", async () => {
    const leaf = file.value.trim().split("/").pop();
    const place = resolvePlace(file.value, shares);
    const startAt = place && place.share ? { share: place.share, path: parentOf(place.path) } : { share, path: dir };
    if (picker) picker.close();
    const chosen = await pickFolder({ title: t("files.compress_choose"), start: startAt, onOpen: (w) => (picker = w) });
    picker = null;
    if (chosen) file.value = displayPath(chosen.share, joinPath(chosen.path, leaf));
    file.focus();
  });
  const fail = (text) => {
    error.textContent = text;
    error.hidden = false;
  };
  const run = async () => {
    error.hidden = true;
    const place = resolvePlace(file.value, shares);
    const leaf = place && place.path ? place.path.split("/").pop() : "";
    if (!place || !place.share || !leaf) return fail(t("files.no_such_place", { path: file.value.trim() }));
    const end = endOf(format.value);
    const stem = leaf.toLowerCase().endsWith(end) && leaf.length > end.length ? leaf.slice(0, -end.length) : leaf;
    const locked = (format.value === "zip" || format.value === "7z") && lock.input.checked;
    if (locked && !password.value) return fail(t("files.password_missing"));
    if (locked && password.value !== again.value) return fail(t("files.password_mismatch"));
    const body = { dir, names, format: format.value, name: stem, to_share: place.share, to_dir: parentOf(place.path) };
    if (format.value !== "tar") body.level = level.value;
    if (format.value === "7z" && level.value !== "store") body.method = method.value;
    if (locked) Object.assign(body, { encryption: format.value === "7z" ? "aes256" : encryption.value, password: password.value });
    if (locked && format.value === "7z") body.hide_names = hideNames.input.checked;
    go.disabled = true;
    try {
      const started = await api.compress(share, body);
      win.close();
      track({ task: started.task, title: `${place.share}/${started.target}`, done: (ok) => ok && onDone({ share: place.share, path: started.target }) });
    } catch (err) {
      fail(err.message);
      go.disabled = false;
    }
  };
  go.addEventListener("click", run);
  file.addEventListener("keydown", (e) => e.key === "Enter" && run());
  file.focus();
  const leafAt = file.value.length - file.value.split("/").pop().length;
  file.setSelectionRange(leafAt, leafAt + base.length);
}

/** What a task ends with when the archive is locked (the words of the server, see src/archives.rs). */
const PASSWORD_NEEDED = "this archive is protected by a password";
const WRONG_PASSWORD = "wrong password";

/**
 * The window of an extraction. `again`: shown again after the archive asked for a password ({dest, replace, show,
 * wrong}): the password field is then there.
 */
function extractWindow({ share, archivePath, name, dir, shares, onDone, go, again = null }) {
  const stem = archiveStem(name) || name;
  const input = h("input", { id: "fx-dest", type: "text", class: "fx-dest", autocomplete: "off", spellcheck: "false" });
  input.value = again ? again.dest : displayPath(share, joinPath(dir, stem));
  const password = h("input", { id: "fx-xpass", type: "password", class: "fx-dest", autocomplete: "off" });
  const passwordRow = again ? h("div", { class: "fx-dest-row fx-pass-row" }, h("label", { for: "fx-xpass" }, t("files.password")), password) : null;
  const browse = h("button", { type: "button", class: "btn" }, t("files.browse"));
  const replace = checkbox("fx-replace", t("files.extract_replace"), again ? again.replace : false);
  const show = checkbox("fx-show", t("files.extract_show"), again ? again.show : true);
  const extract = h("button", { type: "button", class: "btn primary" }, t("files.extract"));
  const cancel = h("button", { type: "button", class: "btn" }, t("app.cancel"));
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  let picker = null;
  const win = openFloating({
    onClose: () => picker && picker.close(),
    title: t("files.extract_title", { name }),
    width: 620,
    height: 280,
    body: h(
      "div",
      { class: "fx-extract" },
      h("label", { for: "fx-dest" }, t("files.extract_to")),
      h("div", { class: "fx-dest-row" }, input, browse),
      passwordRow,
      replace.row,
      show.row,
      error,
    ),
    footer: h("div", { class: "float-actions" }, extract, cancel),
  });
  if (again) {
    error.textContent = t(again.wrong ? "files.extract_wrong_password" : "files.extract_needs_password");
    error.hidden = false;
  }
  cancel.addEventListener("click", () => win.close());
  browse.addEventListener("click", async () => {
    const place = resolvePlace(input.value, shares);
    const startAt = place && place.share ? { share: place.share, path: parentOf(place.path) } : { share, path: dir };
    if (picker) picker.close();
    const chosen = await pickFolder({ title: t("files.extract_choose"), start: startAt, onOpen: (w) => (picker = w) });
    picker = null;
    if (chosen) input.value = displayPath(chosen.share, chosen.path);
    input.focus();
  });
  const run = async () => {
    const place = resolvePlace(input.value, shares);
    if (!place || !place.share) {
      error.textContent = t("files.no_such_place", { path: input.value.trim() });
      error.hidden = false;
      return;
    }
    if (again && !password.value) {
      error.textContent = t("files.password_missing");
      error.hidden = false;
      password.focus();
      return;
    }
    extract.disabled = true;
    try {
      const body = { path: archivePath, to: place.path, to_share: place.share, replace: replace.input.checked };
      if (again) body.password = password.value;
      const started = await api.extract(share, body);
      const openAfter = show.input.checked;
      const dest = input.value;
      win.close();
      track({
        task: started.task,
        title: `${share}/${archivePath}`,
        done: (ok, why) => {
          if (ok) {
            onDone(place);
            if (openAfter) go(place.share, place.path);
            return false;
          }
          // a locked archive: the window comes back, with a field for its password
          if (why !== PASSWORD_NEEDED && why !== WRONG_PASSWORD) return false;
          extractWindow({ share, archivePath, name, dir, shares, onDone, go, again: { dest, replace: replace.input.checked, show: openAfter, wrong: why === WRONG_PASSWORD } });
          return true;
        },
      });
    } catch (err) {
      error.textContent = err.message;
      error.hidden = false;
      extract.disabled = false;
    }
  };
  extract.addEventListener("click", run);
  input.addEventListener("keydown", (e) => e.key === "Enter" && run());
  password.addEventListener("keydown", (e) => e.key === "Enter" && run());
  if (again) {
    password.focus();
    return;
  }
  input.focus();
  input.setSelectionRange(input.value.length - stem.length, input.value.length);
}
