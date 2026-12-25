// The previous versions of a file or a folder, from the snapshots of the backups: the list of the snapshots, what a
// folder held in one of them (only to look at), and the window that puts a version back. A snapshot is never changed.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { button, grid, openDialog, openFloating, toast } from "../components.js";
import { fileIcon } from "../icons.js";
import { joinPath, parentOf } from "./model.js";
import { download, showable } from "./viewers.js";

const leafOf = (path) => path.split("/").pop();
const present = (v) => v.kind === "file" || v.kind === "dir";

/** Whether a path of a share is in one of its folders that have previous versions (`backed_up` of the listing). */
export function hasVersions(backedUp, path) {
  return (backedUp || []).some((b) => b === "" || path === b || path.startsWith(`${b}/`));
}

/** Asks where a version goes, and puts it there. `current`: something is at its place now. */
function restoreDialog({ share, path, version, date, current, onRestored }) {
  const name = leafOf(path) || share;
  const put = (beside) => async () => {
    try {
      const { path: to, ended } = await api.restoreVersion(share, version.id, path, beside);
      const over = () => {
        toast(t("versions.restored", { name: leafOf(to) || share }));
        onRestored(to);
      };
      // what takes long goes on in the window of the transfers: this one closes at once
      if (!ended) over();
      else {
        ended.then(over).catch((err) => {
          if (!err.cancelled) toast(err.message, "error");
          onRestored(null);
        });
      }
    } catch (err) {
      // a part of a folder may have been put back
      onRestored(null);
      throw err;
    }
  };
  openDialog({
    title: t("versions.restore_title", { name }),
    body: h("p", {}, t("versions.restore_text", { name, date })),
    actions: [
      { label: t(!current ? "files.restore" : version.kind === "dir" ? "files.merge" : "versions.replace"), kind: "primary", run: put(false) },
      ...(current && path ? [{ label: t("versions.beside"), run: put(true) }] : []),
    ],
  });
}

/**
 * The window of the previous versions of `path`. `go(share, path)` moves the explorer; `onRestored(path)` is called
 * when something was put back (`null`: perhaps only a part).
 */
export async function openVersions({ share, path, canChange, dates, go, onRestored }) {
  let data;
  try {
    data = await api.versions(share, path);
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  const name = leafOf(path) || share;
  const when = (seconds) => dates.format(new Date(seconds * 1000));
  const tools = h("div", { class: "fx-versions-tools" });
  const box = h("div", { class: "fx-versions" });
  const floating = openFloating({ title: t("versions.title", { name }), body: box, tools, width: 720, height: 420 });

  const save = (version, at, entry) => download(api.versionUrl(share, version.id, at), entry.kind === "file" ? leafOf(at) : "");
  const look = (version, at) => window.open(api.versionUrl(share, version.id, at, true), "_blank", "noopener");
  /** Draws again what the window shows. */
  let redraw = showList;
  /** After something was put back: what is identical, and what would be replaced, changed. */
  const changed = async (to) => {
    onRestored(to);
    data = await api.versions(share, path).catch(() => data);
    if (box.isConnected) redraw();
  };

  /** A list whose rows are selected by a click and opened by a double click; `draw(row)` redraws the buttons. */
  function table(columns, rows, { empty, draw, open }) {
    let chosen = null;
    const wrap = grid(columns, rows, {
      empty,
      label: name,
      isSelected: () => false,
      onSelect: (row) => {
        chosen = row;
        wrap.querySelectorAll("tbody tr").forEach((line, i) => {
          line.classList.toggle("selected", rows[i] === row);
          line.setAttribute("aria-selected", String(rows[i] === row));
        });
        draw(row);
      },
    });
    wrap.addEventListener("dblclick", (e) => e.target.closest("tbody tr") && chosen && open(chosen));
    // Enter selects a row, then opens it
    wrap.addEventListener(
      "keydown",
      (e) => {
        if (e.key !== "Enter" || !chosen || !e.target.classList.contains("selected")) return;
        e.preventDefault();
        e.stopPropagation();
        open(chosen);
      },
      true,
    );
    draw(null);
    return wrap;
  }

  const restore = (version, at, current) => restoreDialog({ share, path: at, version, date: when(version.time), current, onRestored: changed });

  function showList() {
    redraw = showList;
    const anyFile = data.versions.some((v) => v.kind === "file");
    const open = (v) => {
      if (v.kind === "dir") showFolder(v, path);
      else if (v.kind === "file" && showable({ kind: "file", name })) look(v, path);
    };
    const several = new Set(data.versions.map((v) => v.job)).size > 1;
    const stateOf = (v) => (v.kind === null ? t("versions.absent") : v.same ? t("versions.same") : "");
    const draw = (v) => {
      const there = v && present(v);
      tools.replaceChildren(
        button(t("files.open"), { iconName: "folder", disabled: !there || (v.kind === "file" && !showable({ kind: "file", name })), onClick: () => open(v) }),
        ...(v && v.place
          ? [
              button(t("versions.show"), {
                iconName: "forward",
                onClick: () => {
                  floating.close();
                  go(v.place.share, v.kind === "dir" ? v.place.path : parentOf(v.place.path));
                },
              }),
            ]
          : []),
        button(t("files.download"), { iconName: "download", disabled: !there, onClick: () => save(v, path, v) }),
        button(t("versions.restore"), { iconName: "history", disabled: !there || !canChange || v.same, onClick: () => restore(v, path, data.kind !== null) }),
      );
    };
    box.replaceChildren(
      table(
        [
          { title: t("versions.date"), cell: (v) => when(v.time) },
          ...(anyFile
            ? [
                { title: t("files.col.size"), cell: (v) => (v.kind === "file" ? fmt.size(v.size) : "") },
                { title: t("files.col.modified"), cell: (v) => (v.kind === "file" ? when(v.modified) : "") },
              ]
            : []),
          ...(several ? [{ title: t("versions.backup"), cell: (v) => v.job }] : []),
          { title: t("versions.state"), cell: (v) => h("span", { class: "muted" }, stateOf(v)) },
        ],
        data.versions,
        { empty: t("versions.none"), draw, open },
      ),
    );
  }

  async function showFolder(version, at) {
    let entries;
    let now;
    try {
      entries = (await api.versionFolder(share, version.id, at)).entries;
      // what is there today, to know what would be replaced; the folder itself may be gone
      now = new Set((await api.files(share, at).catch(() => ({ entries: [] }))).entries.map((e) => e.name));
    } catch (err) {
      toast(err.message, "error");
      return;
    }
    redraw = () => showFolder(version, at);
    const pathOf = (e) => joinPath(at, e.name);
    const open = (e) => {
      if (e.kind === "dir") showFolder(version, pathOf(e));
      else if (showable(e)) look(version, pathOf(e));
    };
    const draw = (e) => {
      const there = e && present(e);
      tools.replaceChildren(
        button(t("files.back"), { iconName: "back", onClick: () => (at === path ? showList() : showFolder(version, parentOf(at))) }),
        button(t("files.open"), { iconName: "folder", disabled: !there || (e.kind === "file" && !showable(e)), onClick: () => open(e) }),
        button(t("files.download"), { iconName: "download", disabled: !there, onClick: () => save(version, pathOf(e), e) }),
        button(t("versions.restore"), { iconName: "history", disabled: !there || !canChange, onClick: () => restore({ ...version, kind: e.kind }, pathOf(e), now.has(e.name)) }),
      );
    };
    box.replaceChildren(
      h("div", { class: "fx-versions-where" }, icon("folder"), `${when(version.time)} · ${share}${at ? `/${at}` : ""}`),
      table(
        [
          { title: t("files.col.name"), cell: (e) => h("span", { class: "fx-versions-name" }, fileIcon(e.name, e.kind, 16), e.name) },
          { title: t("files.col.size"), cell: (e) => (e.kind === "file" ? fmt.size(e.size) : "") },
          { title: t("files.col.modified"), cell: (e) => (e.kind === "file" ? when(e.modified) : "") },
        ],
        entries,
        { empty: t("versions.empty"), draw, open },
      ),
    );
  }

  showList();
}
