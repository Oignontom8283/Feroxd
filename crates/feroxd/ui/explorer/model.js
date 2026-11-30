// What the explorer computes without the page: where an address leads, how things are sorted, which rows a selection
// rectangle covers, how the columns are set. No DOM here, so that it is tested with Node.

/** The columns of the details view: id, the side the text keeps to, the width it starts with, the smallest one. */
export const COLUMNS = [
  { id: "name", align: "left", width: 300, min: 120 },
  { id: "modified", align: "left", width: 150, min: 70 },
  { id: "type", align: "left", width: 150, min: 60 },
  { id: "size", align: "right", width: 90, min: 50 },
  { id: "extension", align: "left", width: 80, min: 50 },
];
/** The columns of the results of a search. */
export const SEARCH_COLUMNS = [
  { id: "name", width: 260 },
  { id: "location", width: 280 },
  { id: "modified", width: 150 },
  { id: "size", width: 90 },
];
/** The columns of the recycle bin (not among the ones a person chooses). */
export const BIN_COLUMNS = [
  { id: "name", width: 280 },
  { id: "origin", width: 240 },
  { id: "deleted", width: 150 },
  { id: "size", width: 90 },
];
/** The columns of "This NAS", the list of the shares (as the drives of "This PC" in Windows). */
export const DRIVE_COLUMNS = [
  { id: "name", width: 220 },
  { id: "type", width: 170 },
  { id: "total", width: 110 },
  { id: "free", width: 110 },
  { id: "description", width: 260 },
];
export const DEFAULT_COLUMNS = ["name", "modified", "type", "size"];
export const VIEWS = ["details", "tiles", "list", "icons-small", "icons-medium", "icons-large"];

/** The settings of the explorer as the person left them, made safe whatever was stored. */
export function normalizePrefs(raw) {
  const p = raw && typeof raw === "object" ? raw : {};
  const known = new Map(COLUMNS.map((c) => [c.id, c]));
  const seen = new Set();
  let columns = Array.isArray(p.columns) ? p.columns : [];
  columns = columns
    .filter((c) => c && known.has(c.id) && !seen.has(c.id) && seen.add(c.id))
    .map((c) => ({ id: c.id, width: clamp(Math.round(Number(c.width) || known.get(c.id).width), known.get(c.id).min, 2000) }));
  if (!columns.length) columns = DEFAULT_COLUMNS.map((id) => ({ id, width: known.get(id).width }));
  // the name always comes first and is always there
  const name = columns.find((c) => c.id === "name") || { id: "name", width: known.get("name").width };
  columns = [name, ...columns.filter((c) => c.id !== "name")];
  return {
    view: VIEWS.includes(p.view) ? p.view : "details",
    columns,
    sort: known.has(p.sort) ? p.sort : "name",
    desc: p.desc === true,
    hidden: p.hidden === true,
    extensions: p.extensions !== false,
    compact: p.compact !== false,
    preview: p.preview === true,
    drives_view: VIEWS.includes(p.drives_view) ? p.drives_view : "tiles",
    folders: normalizeFolders(p.folders, known),
  };
}

/** How many folders keep a view or an order of their own; past it, the one changed longest ago is forgotten. */
export const FOLDER_LIMIT = 500;

function normalizeFolders(raw, known) {
  if (!Array.isArray(raw)) return [];
  const seen = new Set();
  const out = [];
  // the most recent last: read from the end so that the last of two copies wins
  for (const f of [...raw].reverse()) {
    if (!f || typeof f.place !== "string" || !f.place || seen.has(f.place)) continue;
    const kept = { place: f.place };
    if (VIEWS.includes(f.view)) kept.view = f.view;
    if (known.has(f.sort)) kept.sort = f.sort;
    if (typeof f.desc === "boolean") kept.desc = f.desc;
    if (Object.keys(kept).length === 1) continue;
    seen.add(f.place);
    out.unshift(kept);
  }
  return out.slice(-FOLDER_LIMIT);
}

/** The place of a folder in the settings: "Docs" for the top of a share, "Docs/Factures" below. */
export function placeOf(share, path = "") {
  return path ? `${share}/${path}` : share;
}

/** What a folder has of its own: {view?, sort?, desc?}. */
export function folderOwn(prefs, place) {
  const f = prefs.folders.find((x) => x.place === place);
  if (!f) return {};
  const { place: _, ...own } = f;
  return own;
}

/**
 * The folders after a change of one of them: `change` sets fields, `null` takes one away; the folder moves to the end
 * (the most recent), and leaves the list when nothing of its own is left.
 */
export function withFolder(folders, place, change) {
  const own = { ...(folders.find((x) => x.place === place) || {}) };
  for (const [k, v] of Object.entries(change)) {
    if (v === null || v === undefined) delete own[k];
    else own[k] = v;
  }
  delete own.place;
  const rest = folders.filter((x) => x.place !== place);
  if (!Object.keys(own).length) return rest;
  return [...rest, { place, ...own }].slice(-FOLDER_LIMIT);
}

/**
 * Whether a folder is mostly pictures (it then opens with large icons when it has no view of its own, as Windows
 * does with its folders of pictures): at least three, and two out of three of what it holds.
 */
export function mostlyPictures(entries, isPicture) {
  const pictures = entries.filter(isPicture).length;
  return pictures >= 3 && pictures * 3 >= entries.length * 2;
}

function clamp(v, lo, hi) {
  return Math.min(hi, Math.max(lo, v));
}

// --------------------------------------------------------------------------------------------------- addresses

/** `#/files/Docs/Factures/2025` → {share: "Docs", path: "Factures/2025"}; `#/files` → {share: null, path: ""}. */
export function parseRoute(hash) {
  const raw = (hash || "").replace(/^#/, "");
  if (raw !== "/files" && !raw.startsWith("/files/")) return null;
  const parts = raw.slice("/files".length).split("/").filter(Boolean).map(safeDecode);
  if (parts.some((p) => p === null || p === "." || p === "..")) return { share: null, path: "" };
  if (!parts.length) return { share: null, path: "" };
  return { share: parts[0], path: parts.slice(1).join("/") };
}

function safeDecode(part) {
  try {
    return decodeURIComponent(part);
  } catch {
    return null;
  }
}

/** The address of a folder (each part encoded: a name may hold "#", "?", "%" or "/"-free anything). */
export function routeOf(share, path = "") {
  if (!share) return "#/files";
  const parts = [share, ...(path ? path.split("/") : [])];
  return `#/files/${parts.map((p) => encodeURIComponent(p)).join("/")}`;
}

/**
 * Where a typed address leads: `/Docs/Factures/2025`, `Docs/Factures`, `\\NAS\Docs\Factures`, `smb://NAS/Docs/…`, or
 * an address of the page (`…#/files/Docs/…`). `/` alone is "This NAS". Returns {share, path} (share null: This NAS),
 * or null when it cannot lead anywhere (".." or "." in it).
 */
export function parseTypedPath(text) {
  let raw = String(text || "").trim();
  const hash = raw.indexOf("#/files");
  if (hash >= 0) return parseRoute(raw.slice(hash));
  raw = raw.replace(/\\/g, "/");
  // a network path names the server first: it is this NAS, whatever its name
  const network = /^(?:smb:\/\/|\/\/)[^/]*(.*)$/i.exec(raw);
  if (network) raw = network[1];
  const parts = raw.split("/").filter(Boolean);
  if (parts.some((p) => p === "." || p === "..")) return null;
  if (!parts.length) return { share: null, path: "" };
  return { share: parts[0], path: parts.slice(1).join("/") };
}

/** The address of a folder as it is typed and shown when the address bar is edited: `/`, `/Docs/Factures/2025`. */
export function displayPath(share, path = "") {
  if (!share) return "/";
  return `/${share}${path ? `/${path}` : ""}`;
}

export function joinPath(dir, name) {
  return dir ? `${dir}/${name}` : name;
}

export function parentOf(path) {
  const i = path.lastIndexOf("/");
  return i < 0 ? "" : path.slice(0, i);
}

// ------------------------------------------------------------------------------------------------------- order

export function extensionOf(name) {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

/** Folders first, then by the chosen column; equal values keep the order of names ("file 2" before "file 10"). */
export function sortEntries(entries, key, desc, typeText = (e) => extensionOf(e.name)) {
  const byName = (a, b) => collator.compare(a.name, b.name);
  const compare = {
    name: byName,
    modified: (a, b) => a.modified - b.modified || byName(a, b),
    size: (a, b) => a.size - b.size || byName(a, b),
    type: (a, b) => collator.compare(typeText(a), typeText(b)) || byName(a, b),
    extension: (a, b) => collator.compare(extensionOf(a.name), extensionOf(b.name)) || byName(a, b),
  }[key] || byName;
  return [...entries].sort((a, b) => (b.kind === "dir") - (a.kind === "dir") || (desc ? -compare(a, b) : compare(a, b)));
}

// --------------------------------------------------------------------------------------------------- selection

/** The rows a rectangle covers between two heights (in pixels from the top of the list), or null for none. */
export function rowsBetween(y0, y1, rowHeight, count) {
  const top = Math.min(y0, y1);
  const bottom = Math.max(y0, y1);
  if (bottom < 0 || count === 0) return null;
  const first = Math.max(0, Math.floor(top / rowHeight));
  const last = Math.min(count - 1, Math.floor((bottom - 0.001) / rowHeight));
  return first > last ? null : [first, last];
}

/**
 * The rows of the details view a rectangle touches: a row is as wide as its columns (`width`), so a rectangle drawn
 * only in the empty part beside them touches none. In order; empty when none.
 */
export function rowsInRect(rect, rowHeight, count, width) {
  if (rect.right <= 0 || rect.left >= width) return [];
  const range = rowsBetween(rect.top, rect.bottom, rowHeight, count);
  const out = [];
  if (range) for (let i = range[0]; i <= range[1]; i += 1) out.push(i);
  return out;
}

/**
 * The tiles of a grid (`cols` per row, `w`×`h` each) a rectangle touches, in order. A tile is its cell less a margin
 * (`inset` pixels left and right, `insetY` above and below): a rectangle in the gaps between tiles touches none.
 */
export function tilesInRect(rect, w, h, cols, count, inset = 0, insetY = 0) {
  const out = [];
  if (!count || rect.right <= 0 || rect.bottom <= 0) return out;
  const c0 = Math.max(0, Math.floor(rect.left / w));
  const c1 = Math.min(cols - 1, Math.floor((rect.right - 0.001) / w));
  const r0 = Math.max(0, Math.floor(rect.top / h));
  const r1 = Math.floor((rect.bottom - 0.001) / h);
  for (let r = r0; r <= r1; r += 1) {
    if (rect.bottom <= r * h + insetY || rect.top >= (r + 1) * h - insetY) continue;
    for (let c = c0; c <= c1; c += 1) {
      if (rect.right <= c * w + inset || rect.left >= (c + 1) * w - inset) continue;
      const i = r * cols + c;
      if (i < count) out.push(i);
    }
  }
  return out;
}

/** The selection after a rectangle that covers the items `indices`: added to (or, with Ctrl, switched in) `base`. */
export function selectionOf(base, names, indices, toggle) {
  const out = new Set(toggle ? base : []);
  for (const i of indices) {
    const n = names[i];
    if (toggle && base.has(n)) out.delete(n);
    else out.add(n);
  }
  return out;
}

/** The selection after a click: alone, with Ctrl (switch one), with Shift (from the anchor), with both. */
export function clickSelection(selection, names, index, anchor, { ctrl = false, shift = false } = {}) {
  if (shift && anchor !== null && anchor !== undefined) {
    const from = Math.min(anchor, index);
    const to = Math.max(anchor, index);
    const out = new Set(ctrl ? selection : []);
    for (let i = from; i <= to; i += 1) out.add(names[i]);
    return { selection: out, anchor };
  }
  if (ctrl) {
    const out = new Set(selection);
    if (out.has(names[index])) out.delete(names[index]);
    else out.add(names[index]);
    return { selection: out, anchor: index };
  }
  return { selection: new Set([names[index]]), anchor: index };
}

/** The first name after `from` that starts with what was typed (the jump to a name by its first letters). */
export function typeAhead(names, typed, from) {
  const t = typed.toLowerCase();
  const n = names.length;
  for (let step = 0; step < n; step += 1) {
    const i = (from + step) % n;
    if (names[i].toLowerCase().startsWith(t)) return i;
  }
  return -1;
}

/** The name of an archive without its end, or "" when it is not one that can be opened. */
export function archiveStem(name) {
  const m = /^(.+?)\.(tar\.gz|tar\.bz2|tar\.xz|tar\.zst|tgz|tbz2|txz|tzst|zip|7z|rar|tar)$/i.exec(name);
  return m ? m[1] : "";
}

/** The name an archive of an item takes, without its end: a folder's name, a file's name without its extension. */
export function archiveBase(entry) {
  if (entry.kind === "dir") return entry.name;
  return archiveStem(entry.name) || (entry.name.lastIndexOf(".") > 0 ? entry.name.slice(0, entry.name.lastIndexOf(".")) : entry.name);
}

/** A name not used yet in a folder: "Nouveau dossier", then "Nouveau dossier (2)"… (the extension stays at the end). */
export function freeName(wanted, taken) {
  if (!taken.has(wanted)) return wanted;
  const dot = wanted.lastIndexOf(".");
  const stem = dot > 0 ? wanted.slice(0, dot) : wanted;
  const ext = dot > 0 ? wanted.slice(dot) : "";
  for (let i = 2; ; i += 1) {
    const name = `${stem} (${i})${ext}`;
    if (!taken.has(name)) return name;
  }
}
