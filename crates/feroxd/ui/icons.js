// The coloured file and folder icons of the explorer, from Material Icon Theme (MIT; see /icons/LICENSE-material.txt
// and tools/icons/update.py). One compressed file holds every icon and the tables that say which icon a name gets;
// it is fetched once, then each icon is turned into an image (a data URL: an SVG shown as an image runs nothing).

import { h } from "./dom.js";

let bundle = null;
let loading = null;
const urls = new Map();

/** Loads the icons (once). The explorer waits for it before drawing; if it fails, plain icons are used. */
export function loadIcons() {
  if (bundle) return Promise.resolve(bundle);
  if (!loading) {
    loading = fetch("/icons/material.json.gz", { credentials: "same-origin" })
      .then((r) => (r.ok ? r.json() : null))
      .catch(() => null)
      .then((b) => {
        bundle = b || { icons: {}, extensions: {}, names: {}, folders: {}, foldersOpen: {}, file: "", folder: "", folderOpen: "" };
        return bundle;
      });
  }
  return loading;
}

/** Which icon a name gets: a folder by its name, a file by its whole name then by its longest extension. Pure. */
export function iconName(table, name, kind, open = false) {
  const lower = name.toLowerCase();
  if (kind === "dir") {
    const named = open ? table.foldersOpen[lower] : table.folders[lower];
    return named || (open ? table.folderOpen : table.folder);
  }
  if (table.names[lower]) return table.names[lower];
  // "archive.tar.gz" tries "tar.gz", then "gz"
  let dot = lower.indexOf(".", 1);
  while (dot !== -1) {
    const found = table.extensions[lower.slice(dot + 1)];
    if (found) return found;
    dot = lower.indexOf(".", dot + 1);
  }
  return table.file;
}

function urlOf(name) {
  let url = urls.get(name);
  if (!url) {
    const svg = bundle && bundle.icons[name];
    if (!svg) return "";
    url = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
    urls.set(name, url);
  }
  return url;
}

/** The icon of a thing of the explorer, as an image of `size` pixels (16, 20, 32, 48…: the icons are drawn on 16). */
export function fileIcon(name, kind, size = 16, open = false) {
  const img = h("img", { class: "ficon", width: String(size), height: String(size), alt: "", draggable: "false", decoding: "async" });
  setFileIcon(img, name, kind, open);
  return img;
}

/** Changes the icon an image shows (the list reuses its rows). */
export function setFileIcon(img, name, kind, open = false) {
  const url = bundle ? urlOf(iconName(bundle, name, kind, open)) : "";
  if (img.getAttribute("src") !== url) {
    if (url) img.setAttribute("src", url);
    else img.removeAttribute("src");
  }
}
