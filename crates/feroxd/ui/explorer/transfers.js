// The transfers of the explorer, in one window: what goes up and what comes down, with the operations of the server
// (archives). A file travels in blocks of 25 MiB, each checked by its SHA-256 (see ../transfer/): three files at a
// time, a block that fails is sent again after a pause, and after a few failures the file waits for "Retry", which
// goes on from the last good block. The window shows, for each file, the progress of the whole, which block it is at
// and how far in it, how many are done, what the transfer is doing (calculating a fingerprint, sending, the check of
// the NAS) and, when it is over, the fingerprint of the file. What ends well stays a few seconds, what failed stays
// until it is retried or dismissed, and the window closes itself when nothing is left. Closing it stops nothing: a
// button of the header bar (transfersButton) brings it back. The browser warns before leaving the page while something
// travels.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api, setTaskFollower } from "../api.js";
import * as fmt from "../format.js";
import { openFloating } from "../components.js";
import { call } from "../transfer/http.js";
import { uploaders, downloaders, pick } from "../transfer/index.js";
import { shortHash } from "../transfer/blocks.js";

const PARALLEL = 3;
const TRIES = 5;
/** How long a finished transfer stays in the list, to be read. */
const LINGER = 6000;
/** The most blocks drawn one by one in the map of a file. */
const MAP_MAX = 120;

const jobs = [];
let win = null;
let listEl = null;
let summaryEl = null;
let drawQueued = false;
/** The row of each job: kept from one drawing to the next, so that a button is not replaced under the pointer. */
const rows = new WeakMap();
let reopenButton = null;
let reopenCount = null;
const finishedListeners = new Set();

/** Called with {share, path} each time a file arrived whole (the explorer reads its folder again). */
export function onFinished(listener) {
  finishedListeners.add(listener);
  return () => finishedListeners.delete(listener);
}

/**
 * The speed is the average since the transfer began (or since it went on after a stop or after blocks that were
 * already there): a block that waits for the NAS to work its fingerprint out must not make the time left jump.
 */
function measure(job) {
  const now = performance.now();
  if (!job.mark) job.mark = { time: now, bytes: job.sent };
  if (now - job.mark.time > 1500 && job.sent > job.mark.bytes) job.speed = ((job.sent - job.mark.bytes) * 1000) / (now - job.mark.time);
}

async function run(job) {
  job.state = "sending";
  job.error = "";
  job.mark = null;
  job.speed = 0;
  queueDraw();
  const way = pick(job.kind === "down" ? downloaders : uploaders, job);
  try {
    if (!way) throw new Error(t("tr.too_big"));
    await way.run(job, () => {
      measure(job);
      queueDraw();
    });
    if (job.state === "cancelled") return;
    job.state = "done";
    job.phase = "done";
    job.sent = job.file.size;
    job.speed = 0;
    setTimeout(() => forget(job), LINGER);
    if (job.kind === "up") for (const l of finishedListeners) l({ share: job.share, path: job.path });
  } catch (e) {
    if (job.state === "cancelled") return;
    job.state = "failed";
    job.error = e.message;
    // a session the server gave up is begun again from nothing on retry
    if (e.status === 404 && job.kind === "up") job.id = null;
  } finally {
    job.xhr = null;
    queueDraw();
    pump();
  }
}

function pump() {
  let running = jobs.filter((j) => j.state === "sending").length;
  for (const job of jobs) {
    if (running >= PARALLEL) break;
    if (job.state === "waiting") {
      running += 1;
      run(job);
    }
  }
}

const fresh = (job) => ({ state: "waiting", sent: 0, speed: 0, error: "", phase: "", block: 0, blocks: 0, blockIndex: 0, blockBytes: 0, doneBytes: 0, ...job });

/** Adds files to send: [{file, share, path, replace}]. Opens the window. */
export function upload(items) {
  for (const item of items) jobs.push(fresh({ ...item, kind: "up", id: null }));
  show();
  pump();
}

/** Adds a file to receive in blocks: {share, path, name, size}. Opens the window. */
export function download(item) {
  jobs.push(fresh({ ...item, kind: "down", file: { size: item.size }, sink: null, digests: null, etag: "" }));
  show();
  pump();
}

/**
 * Follows a task of the server (an archive being made or opened) in the same window: its progress, a button to stop
 * it. `done(ok, error, cancelled)` is called at the end; when it answers true, a failure leaves the list.
 */
export function track({ task, title, done }) {
  const job = fresh({ op: true, kind: "op", task, path: title, share: "", file: { size: 100 }, state: "sending", done });
  jobs.push(job);
  show();
  const poll = async () => {
    try {
      const st = await api.myTask(task);
      if (st.progress !== null && st.progress !== undefined) job.sent = st.progress;
      if (st.state === "running") {
        setTimeout(poll, 600);
      } else {
        const cancelled = job.state === "cancelled";
        job.state = st.state === "succeeded" ? "done" : cancelled ? "cancelled" : "failed";
        job.error = st.detail || "";
        if (job.state !== "failed") forget(job);
        // a failure the caller takes care of (a password to ask) leaves the list
        if (done && done(job.state === "done", job.error, cancelled) === true && job.state === "failed") forget(job);
      }
    } catch (e) {
      job.state = "failed";
      job.error = e.message;
      if (done) done(false, job.error, false);
    }
    queueDraw();
  };
  poll();
}

// a copy or a move that takes long is shown here; who asked for it waits for its end (and says what went wrong)
setTaskFollower(
  ({ task, title }) =>
    new Promise((resolve, reject) => {
      const done = (ok, error, cancelled) => {
        if (ok) resolve();
        else reject(Object.assign(new Error(error), { cancelled }));
        return true;
      };
      track({ task, title, done });
    }),
);

/** Shows again what was still going on when the page was left. */
async function resume() {
  const running = await api.myTasks().catch(() => []);
  for (const { task, title } of running) if (!jobs.some((j) => j.task === task)) track({ task, title });
}

/** The button of the header bar that brings the window back; hidden while there is nothing in the list. */
export function transfersButton() {
  if (!reopenButton) {
    reopenCount = h("span");
    reopenButton = h("button", { type: "button", class: "tr-reopen", title: t("tr.title"), "aria-label": t("tr.title") }, icon("upload"), reopenCount);
    reopenButton.addEventListener("click", show);
    resume();
  }
  syncButton();
  return reopenButton;
}

function syncButton() {
  if (!reopenButton) return;
  reopenButton.hidden = !jobs.length;
  reopenCount.textContent = String(jobs.length);
  reopenButton.classList.toggle("bad", jobs.some((j) => j.state === "failed"));
}

/** Takes a job out of the list; the window goes away with the last one. */
function forget(job) {
  const at = jobs.indexOf(job);
  if (at >= 0) jobs.splice(at, 1);
  if (!jobs.length && win) {
    win.close(true);
    win = null;
  }
  queueDraw();
}

/** Whether something is being transferred (the page asks before it is left; the operations of the server go on). */
export function busy() {
  return jobs.some((j) => !j.op && (j.state === "sending" || j.state === "waiting"));
}

window.addEventListener("beforeunload", (e) => {
  if (busy()) e.preventDefault();
});

/** Stops a job under way, or dismisses one that failed. */
function cancel(job) {
  const was = job.state;
  job.state = "cancelled";
  forget(job);
  if (job.op) {
    if (was !== "failed") api.cancelMyTask(job.task).catch(() => {});
    return;
  }
  if (job.xhr) job.xhr.abort();
  if (job.kind === "up" && job.id) call("DELETE", `/api/files/${encodeURIComponent(job.share)}/uploads/${job.id}`).catch(() => {});
  if (job.kind === "down" && job.sink) job.sink.abort();
  pump();
}

function retry(job) {
  job.state = "waiting";
  job.error = "";
  queueDraw();
  pump();
}

function show() {
  if (win && win.win.isConnected) {
    queueDraw();
    return;
  }
  listEl = h("div", { class: "tr-list" });
  summaryEl = h("span", { class: "small" });
  win = openFloating({ title: t("tr.title"), body: listEl, tools: [summaryEl], width: 600, height: 400, onClose: () => (win = null) });
  queueDraw();
}

function queueDraw() {
  syncButton();
  if (drawQueued || !win) return;
  drawQueued = true;
  requestAnimationFrame(() => {
    drawQueued = false;
    draw();
  });
}

function timeLeft(job) {
  if (!job.speed) return "";
  const seconds = (job.file.size - job.sent) / job.speed;
  return seconds < 60 ? t("tr.seconds", { n: Math.ceil(seconds) }) : t("tr.minutes", { n: Math.ceil(seconds / 60) });
}

const transferring = (job) => job.state === "sending" && ["hashing", "sending", "receiving"].includes(job.phase);

/** The bytes the block under way holds (the last block is what is left). */
function currentBlockLength(job) {
  return Math.max(0, Math.min(job.block, job.file.size - job.blockIndex * job.block));
}

/** The line about the blocks: which one, how far in it, how many are done, what is going on. */
function blocksLine(job) {
  if (job.op || !job.blocks) return "";
  const parts = [];
  const all = job.phase === "verifying" || job.phase === "saving" || job.state === "done";
  if (job.state === "sending" && !all) {
    parts.push(t("tr.block", { n: job.blockIndex + 1, total: job.blocks }));
    const length = currentBlockLength(job);
    if (job.phase !== "hashing" && length) parts.push(t("tr.block_pct", { pct: Math.min(100, Math.floor((job.blockBytes / length) * 100)) }));
  } else if (job.state === "failed" || job.state === "waiting") {
    parts.push(t("tr.blocks_done", { n: job.blockIndex, total: job.blocks }));
  } else {
    parts.push(t("tr.blocks_total", { n: job.blocks }));
  }
  if (job.state === "sending" && !all) parts.push(t("tr.blocks_done", { n: job.blockIndex, total: job.blocks }));
  if (job.skipped) parts.push(t("tr.resumed", { n: job.skipped }));
  if (job.retrying) parts.push(t("tr.retrying", { n: job.retrying + 1, max: TRIES }));
  return parts.join(" · ");
}

/** A cell for each block: done, under way or to come. */
function blockMap(job) {
  if (job.op || !job.blocks || job.blocks < 2 || job.blocks > MAP_MAX) return null;
  const all = job.phase === "verifying" || job.phase === "saving" || job.state === "done";
  const cells = [];
  for (let i = 0; i < job.blocks; i += 1) {
    const kind = all || i < job.blockIndex ? "done" : i === job.blockIndex && job.state === "sending" ? "now" : "todo";
    cells.push(h("i", { class: kind }));
  }
  return h("span", { class: "tr-map", "aria-hidden": "true" }, cells);
}

function actionButton(name, label, run) {
  const b = h("button", { type: "button", class: "btn fx-btn icon-only", title: label, "aria-label": label }, icon(name));
  b.addEventListener("click", run);
  return b;
}

function makeRow(job) {
  const phase = h("span", { class: "tr-phase small muted" });
  const actions = h("span", { class: "tr-actions" });
  const fill = h("i");
  const line = h("span", { class: "tr-line small" });
  const details = h("span", { class: "tr-line small muted" });
  const map = h("span", { class: "tr-map-slot" });
  const fingerprint = h("span", { class: "tr-line small muted" });
  const title = job.op ? job.path : `${job.share}/${job.path}`;
  const direction = job.op ? icon("gear") : icon(job.kind === "down" ? "download" : "upload");
  const root = h(
    "div",
    {},
    h("div", { class: "tr-head" }, h("span", { class: "tr-dir" }, direction), h("span", { class: "tr-name", title }, job.op ? job.path : job.path.split("/").pop()), phase, actions),
    h("span", { class: "tr-bar" }, fill),
    line,
    details,
    map,
    fingerprint,
  );
  return { root, phase, actions, fill, line, details, map, fingerprint, state: "", cells: "" };
}

function updateRow(job, row) {
  const verifying = job.state === "sending" && job.phase === "verifying";
  const ratio = verifying ? (job.file.size ? job.verified / job.file.size : 0) : job.file.size ? job.sent / job.file.size : 1;
  row.root.className = `tr-item ${job.state}`;
  row.fill.className = verifying ? "verifying" : job.state;
  row.fill.style.width = `${Math.round(Math.min(1, ratio) * 100)}%`;
  let line;
  if (job.op && job.state === "sending") line = `${job.sent} %`;
  else if (job.state === "failed") line = job.error;
  else if (job.state === "done" && job.fingerprint) line = `${t("tr.state.done")} · ${fmt.size(job.file.size)}`;
  else if (verifying) line = `${fmt.size(job.verified)} / ${fmt.size(job.file.size)} · ${t("tr.verified", { pct: Math.floor(ratio * 100) })}`;
  else if (job.state === "sending") {
    const speed = transferring(job) && job.speed ? ` · ${fmt.size(job.speed)}/s · ${timeLeft(job)}` : "";
    line = `${fmt.size(job.sent)} / ${fmt.size(job.file.size)}${speed}`;
  } else line = t(`tr.state.${job.state}`);
  row.line.textContent = line;
  row.line.className = `tr-line small${job.state === "failed" ? " bad" : " muted"}`;
  row.phase.textContent = job.state === "sending" && !job.op && job.phase ? t(`tr.phase.${job.phase}`) : "";
  row.details.textContent = blocksLine(job);
  row.details.hidden = !row.details.textContent;
  const cells = `${job.state} ${job.phase === "verifying" || job.phase === "saving"} ${job.blocks} ${job.blockIndex}`;
  if (row.cells !== cells) {
    row.cells = cells;
    const map = blockMap(job);
    row.map.replaceChildren(...(map ? [map] : []));
  }
  const done = job.state === "done" && job.fingerprint;
  row.fingerprint.hidden = !done;
  row.fingerprint.textContent = done ? t("tr.fingerprint", { hash: shortHash(job.fingerprint) }) : "";
  row.fingerprint.title = done ? job.fingerprint : "";
  if (row.state !== job.state) {
    row.state = job.state;
    const actions = [];
    if (job.state === "failed" && !job.op) actions.push(actionButton("refresh", t("tr.retry"), () => retry(job)));
    if (job.state !== "done") actions.push(actionButton("close", job.state === "failed" ? t("tr.dismiss") : t("tr.cancel"), () => cancel(job)));
    row.actions.replaceChildren(...actions);
  }
}

function draw() {
  if (!win || !win.win.isConnected) return;
  const active = jobs.filter((j) => !j.op && (j.state === "sending" || j.state === "waiting"));
  const total = active.reduce((s, j) => s + j.file.size, 0);
  const sent = active.reduce((s, j) => s + j.sent, 0);
  summaryEl.textContent = active.length ? t("tr.summary", { n: active.length, sent: fmt.size(sent), total: fmt.size(total) }) : "";
  const wanted = jobs.map((job) => {
    if (!rows.has(job)) rows.set(job, makeRow(job));
    const row = rows.get(job);
    updateRow(job, row);
    return row.root;
  });
  // only what left or arrived is touched: moving a row would lose a click on it
  for (const node of [...listEl.children]) if (!wanted.includes(node)) node.remove();
  wanted.forEach((node, i) => {
    if (listEl.children[i] !== node) listEl.insertBefore(node, listEl.children[i] || null);
  });
}
