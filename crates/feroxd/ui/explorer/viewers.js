// The windows that show a file of a share: text editor, image viewer, PDF reader (the one of the browser), sound and
// video player (the ones of the browser). Each is a floating window: several stay open while the explorer is used.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { button, openDialog, openFloating, notice, toast, checkbox } from "../components.js";
import { extensionOf } from "./model.js";

export const TEXT = new Set(["txt", "md", "log", "csv", "tsv", "json", "toml", "yaml", "yml", "ini", "conf", "cfg", "xml", "html", "htm", "svg", "css", "js", "mjs", "ts", "py", "rs", "c", "h", "cpp", "hpp", "java", "go", "rb", "php", "sh", "bash", "bat", "ps1", "sql", "srt", "vtt", "nfo", "properties", "env", "gitignore"]);
export const IMAGE = new Set(["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "ico"]);
export const AUDIO = new Set(["mp3", "ogg", "oga", "opus", "wav", "flac", "m4a", "aac"]);
export const VIDEO = new Set(["mp4", "m4v", "webm", "ogv", "mov"]);
const EDIT_LIMIT = 8 * 1024 * 1024;

/** What a file is, to choose how it opens: dir, image, text, pdf, audio, video, archive or file. */
export function kindOf(entry) {
  if (entry.kind === "dir") return "dir";
  if (entry.kind !== "file") return "other";
  const ext = extensionOf(entry.name);
  if (IMAGE.has(ext)) return "image";
  if (TEXT.has(ext)) return "text";
  if (ext === "pdf") return "pdf";
  if (AUDIO.has(ext)) return "audio";
  if (VIDEO.has(ext)) return "video";
  return "file";
}

/** Whether the browser can show the file by itself (in a tab of its own). */
export function showable(entry) {
  return ["image", "text", "pdf", "audio", "video"].includes(kindOf(entry));
}

export const rawUrl = (share, path, inline = false) => `/api/files/${encodeURIComponent(share)}/raw?path=${encodeURIComponent(path)}${inline ? "&inline=true" : ""}`;

/** The file, alone in a new tab of the browser (images, sound, video, PDF, and any text as plain text). */
export function openInBrowser(share, path) {
  window.open(rawUrl(share, path, true), "_blank", "noopener");
}

export function download(href, name) {
  const a = h("a", { href, download: name || "" });
  document.body.append(a);
  a.click();
  a.remove();
}

function downloadButton(share, path, name) {
  return h("a", { class: "btn", href: rawUrl(share, path), download: name }, icon("download"), t("files.download"));
}

function browserButton(share, path) {
  return button(t("files.open_browser"), { iconName: "external", onClick: () => openInBrowser(share, path) });
}

// ---------------------------------------------------------------------------------------------------- text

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

/** Asks whether to close a window that holds changes; resolves to true to close. */
function confirmLoss(name) {
  return new Promise((resolve) => {
    openDialog({
      title: t("files.unsaved_title", { name }),
      body: h("p", {}, t("files.unsaved_text")),
      actions: [{ label: t("files.close_anyway"), kind: "danger", run: () => resolve(true) }],
      onClose: () => resolve(false),
    });
  });
}

/** The text editor: a floating window, the encoding and the line endings chosen above. */
export async function openEditor({ share, path, entry, canWrite, onSaved, force = false }) {
  const name = path.split("/").pop();
  if (!force && entry.size > 0) {
    // the beginning says whether it is text: a big file that is not is not fetched whole for nothing
    const head = await fetch(rawUrl(share, path), { credentials: "same-origin", headers: { range: "bytes=0-8191" } });
    if (!head.ok) {
      toast(t("err.generic"), "error");
      return;
    }
    if (sniff(new Uint8Array(await head.arrayBuffer())).binary) {
      const actions = [{ label: t("files.download"), run: () => download(rawUrl(share, path), name) }];
      if (entry.size <= EDIT_LIMIT) actions.push({ label: t("files.read_anyway"), kind: "primary", run: () => openEditor({ share, path, entry, canWrite, onSaved, force: true }) });
      openDialog({ title: name, body: notice("warn", t("files.binary_title"), h("p", {}, t("files.binary_text"))), actions });
      return;
    }
  }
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
  const encoding = h("select", { "aria-label": t("files.encoding") }, [["utf-8", "UTF-8"], ["latin1", "Latin-1 (Windows-1252)"], ["utf-16le", "UTF-16 LE"]].map(([v, l]) => h("option", { value: v }, l)));
  const endings = h("select", { "aria-label": t("files.endings") }, [["lf", "LF (\\n, Linux)"], ["crlf", "CRLF (\\r\\n, Windows)"], ["cr", "CR (\\r)"]].map(([v, l]) => h("option", { value: v }, l)));
  const wrapId = `fx-wrap-${Math.random().toString(36).slice(2)}`;
  const wrap = checkbox(wrapId, t("files.wrap"), true);
  const area = h("textarea", { class: "editor", spellcheck: "false", readonly: !canWrite });
  let dirty = false;
  encoding.value = found.encoding;
  const fill = () => {
    const text = decode(bytes, encoding.value).replace(/^﻿/, "");
    endings.value = lineEnding(text);
    area.value = text.replace(/\r\n?/g, "\n");
    dirty = false;
  };
  fill();
  encoding.addEventListener("change", fill);
  wrap.input.addEventListener("change", () => area.classList.toggle("nowrap", !wrap.input.checked));
  area.addEventListener("input", () => {
    if (!dirty) win.setTitle(`${name} *`);
    dirty = true;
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
        if (onSaved) onSaved();
      } catch (e) {
        toast(e.message, "error");
      }
    },
  });
  const win = openFloating({
    title: name,
    tools: [h("label", { class: "small" }, t("files.encoding"), " ", encoding), h("label", { class: "small" }, t("files.endings"), " ", endings), wrap.input, h("label", { for: wrapId, class: "small" }, t("files.wrap")), h("span", { class: "spacer" }), canWrite ? null : h("span", { class: "muted small" }, t("files.read_only")), save],
    body: area,
    beforeClose: () => (dirty ? confirmLoss(name) : true),
  });
  area.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      save.click();
    }
  });
  area.focus();
}

// --------------------------------------------------------------------------------------------------- images

/**
 * The image viewer: ← and → go to the other images of the folder, the wheel zooms (centred on the mouse), a double
 * click switches between "fit the window" and 100 %. `images`: the names of the images of the folder, in order.
 */
export function openImage({ share, dir, name, images }) {
  let index = Math.max(0, images.indexOf(name));
  const img = h("img", { class: "viewer-img", alt: "", draggable: "false" });
  const stage = h("div", { class: "viewer", tabindex: "0" }, img);
  const counter = h("span", { class: "muted small" });
  const zoomText = h("span", { class: "muted small viewer-zoom" });
  let scale = 0; // 0 = fit the window
  let rotate = 0;
  const pathOf = (n) => (dir ? `${dir}/${n}` : n);
  const apply = () => {
    img.style.transform = `rotate(${rotate}deg)`;
    if (scale === 0) {
      img.classList.add("fit");
      img.style.width = "";
      zoomText.textContent = "";
    } else {
      img.classList.remove("fit");
      img.style.width = `${img.naturalWidth * scale}px`;
      zoomText.textContent = `${Math.round(scale * 100)} %`;
    }
  };
  const show = () => {
    const current = images[index];
    img.src = `/api/files/${encodeURIComponent(share)}/raw?path=${encodeURIComponent(pathOf(current))}&inline=true`;
    img.alt = current;
    counter.textContent = images.length > 1 ? `${index + 1} / ${images.length}` : "";
    win.setTitle(current);
    scale = 0;
    rotate = 0;
    apply();
  };
  const step = (d) => {
    if (images.length < 2) return;
    index = (index + d + images.length) % images.length;
    show();
  };
  const zoomBy = (factor) => {
    const fitScale = img.naturalWidth ? img.getBoundingClientRect().width / img.naturalWidth : 1;
    const from = scale || fitScale;
    scale = Math.min(16, Math.max(0.05, from * factor));
    apply();
  };
  const tools = [
    button("", { iconName: "back", onClick: () => step(-1) }),
    button("", { iconName: "forward", onClick: () => step(1) }),
    counter,
    h("span", { class: "spacer" }),
    button("", { iconName: "zoomout", onClick: () => zoomBy(1 / 1.25) }),
    zoomText,
    button("", { iconName: "zoomin", onClick: () => zoomBy(1.25) }),
    button(t("files.fit"), {
      onClick: () => {
        scale = 0;
        apply();
      },
    }),
    button("", {
      iconName: "rotate",
      onClick: () => {
        rotate = (rotate + 90) % 360;
        apply();
      },
    }),
    browserButton(share, pathOf(images[index])),
    downloadButton(share, pathOf(images[index]), images[index]),
  ];
  const win = openFloating({ title: name, body: stage, width: 900, height: 640, tools });
  img.addEventListener("load", apply);
  stage.addEventListener("wheel", (e) => {
    e.preventDefault();
    zoomBy(e.deltaY < 0 ? 1.15 : 1 / 1.15);
  }, { passive: false });
  stage.addEventListener("dblclick", () => {
    scale = scale ? 0 : 1;
    apply();
  });
  win.win.addEventListener("keydown", (e) => {
    if (e.key === "ArrowLeft") step(-1);
    else if (e.key === "ArrowRight") step(1);
    else if (e.key === "+" || e.key === "=") zoomBy(1.25);
    else if (e.key === "-") zoomBy(1 / 1.25);
    else if (e.key === "0") {
      scale = 0;
      apply();
    } else return;
    e.preventDefault();
  });
  show();
  stage.focus();
}

// ------------------------------------------------------------------------------------- PDF, sound, video

/** A PDF in the reader of the browser, inside a window. */
export function openPdf({ share, path }) {
  const name = path.split("/").pop();
  const frame = h("iframe", { class: "viewer-frame", src: rawUrl(share, path, true), title: name });
  openFloating({ title: name, body: frame, width: 900, height: 700, tools: [h("span", { class: "spacer" }), browserButton(share, path), downloadButton(share, path, name)] });
}

/** Sound or video with the player of the browser (it reads the file by parts: moving in it is immediate). */
export function openMedia({ share, path, video }) {
  const name = path.split("/").pop();
  const player = h(video ? "video" : "audio", { class: video ? "viewer-video" : "viewer-audio", src: rawUrl(share, path, true), controls: true, autoplay: true, preload: "metadata" });
  player.addEventListener("error", () => toast(t("files.cannot_play"), "error"));
  const win = openFloating({
    title: name,
    body: h("div", { class: video ? "viewer" : "viewer audio" }, player),
    width: video ? 860 : 520,
    height: video ? 560 : 200,
    tools: [h("span", { class: "spacer" }), browserButton(share, path), downloadButton(share, path, name)],
    onClose: () => player.pause(),
  });
  void win;
}

/**
 * The preview pane: what the one thing selected looks like (an image, the beginning of a text, a PDF, a player), or
 * how many things are selected. `show(entry|null, count)` changes it; nothing is fetched until it is asked.
 */
export function previewPane({ share, pathOf, fileIconOf, thumbOf = null }) {
  const body = h("div", { class: "fx-preview-body" });
  const pane = h("aside", { class: "fx-preview", "aria-label": t("files.preview") }, body);
  let token = 0;
  let timer = 0;
  const message = (text) => body.replaceChildren(h("p", { class: "muted pad center-text" }, text));
  message(t("files.preview_none"));
  function show(entry, count) {
    clearTimeout(timer);
    const mine = ++token;
    timer = setTimeout(() => fill(entry, count, mine), 150);
  }
  async function fill(entry, count, mine) {
    if (!entry) {
      message(count > 1 ? t("files.n_selected", { n: count }) : t("files.preview_none"));
      return;
    }
    const path = pathOf(entry);
    const kind = kindOf(entry);
    const title = h("div", { class: "fx-preview-title" }, fileIconOf(entry), h("strong", {}, entry.name));
    const info = h("p", { class: "muted small" }, entry.kind === "file" ? fmt.size(entry.size) : "");
    if (kind === "image") {
      body.replaceChildren(h("img", { class: "fx-preview-img", src: rawUrl(share, path, true), alt: entry.name }), title, info);
    } else if (kind === "pdf") {
      body.replaceChildren(h("iframe", { class: "fx-preview-frame", src: rawUrl(share, path, true), title: entry.name }), title);
    } else if (kind === "audio" || kind === "video") {
      body.replaceChildren(h(kind, { class: "fx-preview-media", src: rawUrl(share, path, true), controls: true, preload: "metadata" }), title, info);
    } else if (kind === "text") {
      body.replaceChildren(title, info, h("p", { class: "muted small" }, t("files.loading")));
      try {
        // only the beginning: a part of the file is enough to see it
        const r = await fetch(rawUrl(share, path), { credentials: "same-origin", headers: { Range: "bytes=0-65535" } });
        const bytes = new Uint8Array(await r.arrayBuffer());
        if (mine !== token) return;
        const found = sniff(bytes);
        const text = found.binary ? t("files.binary_title") : decode(bytes, found.encoding);
        body.replaceChildren(title, info, h("pre", { class: "fx-preview-text" }, text));
      } catch {
        if (mine === token) message(t("err.generic"));
      }
    } else {
      // a document with a picture of its first page shows it
      const big = fileIconOf(entry, 96);
      const thumb = thumbOf ? thumbOf(entry) : null;
      if (thumb) {
        const img = h("img", { class: "fx-preview-img", src: thumb, alt: entry.name });
        img.addEventListener("error", () => img.replaceWith(h("div", { class: "fx-preview-big" }, big)), { once: true });
        body.replaceChildren(img, title, info);
      } else body.replaceChildren(h("div", { class: "fx-preview-big" }, big), title, info);
    }
  }
  return { el: pane, show };
}
