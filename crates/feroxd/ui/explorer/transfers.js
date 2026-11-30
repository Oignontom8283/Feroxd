// The uploads of the explorer: a queue, three files at a time, each sent in parts (16 MiB: well under the 100 MB a
// request may weigh behind Cloudflare). A part that fails is sent again after a pause; after a few failures the
// file waits for "Retry", which asks the server how much arrived and goes on from there. A window lists what is under
// way with its progress, speed and time left: what ends well leaves the list at once, what failed stays until it is
// retried or dismissed, and the window closes itself when nothing is left. The browser warns before leaving the page
// while something is sent.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { ApiError, api } from "../api.js";
import * as fmt from "../format.js";
import { openFloating } from "../components.js";

const PARALLEL = 3;
const TRIES = 5;

const jobs = [];
let win = null;
let listEl = null;
let summaryEl = null;
let drawQueued = false;
const finishedListeners = new Set();

/** Called with {share, path} each time a file arrived whole (the explorer reads its folder again). */
export function onFinished(listener) {
  finishedListeners.add(listener);
  return () => finishedListeners.delete(listener);
}

function call(method, url, body) {
  return fetch(url, {
    method,
    credentials: "same-origin",
    headers: body === undefined ? {} : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  }).then(async (r) => {
    let data = null;
    try {
      data = await r.json();
    } catch {
      // no JSON
    }
    if (!r.ok) {
      if (r.status === 401) document.dispatchEvent(new CustomEvent("feroxd:unauthorized"));
      throw new ApiError(r.status, (data && data.error) || t("err.generic"));
    }
    return data;
  });
}

/** One part, with the progress of its bytes; resolves to what the server received in all. */
function sendPart(job, offset, blob) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    job.xhr = xhr;
    xhr.open("PUT", `${base(job)}/${job.id}?offset=${offset}`);
    xhr.withCredentials = true;
    xhr.setRequestHeader("content-type", "application/octet-stream");
    xhr.upload.addEventListener("progress", (e) => {
      job.sent = offset + e.loaded;
      measure(job);
      queueDraw();
    });
    xhr.addEventListener("error", () => reject(new ApiError(0, t("err.network"))));
    xhr.addEventListener("abort", () => reject(new ApiError(-1, "aborted")));
    xhr.addEventListener("load", () => {
      let data = null;
      try {
        data = JSON.parse(xhr.responseText);
      } catch {
        // no JSON
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(data.received);
      else reject(new ApiError(xhr.status, (data && data.error) || t("err.generic")));
    });
    xhr.send(blob);
  });
}

const base = (job) => `/api/files/${encodeURIComponent(job.share)}/uploads`;

function measure(job) {
  const now = performance.now();
  if (!job.mark || now - job.mark.time > 1000) {
    if (job.mark) job.speed = ((job.sent - job.mark.bytes) * 1000) / (now - job.mark.time);
    job.mark = { time: now, bytes: job.sent };
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function run(job) {
  job.state = "sending";
  job.error = "";
  queueDraw();
  try {
    if (!job.id) {
      const started = await call("POST", base(job), { path: job.path, size: job.file.size, modified: Math.floor(job.file.lastModified / 1000), replace: job.replace });
      job.id = started.id;
      job.part = started.part;
      job.received = 0;
    } else {
      // after a stop: from what the server has
      job.received = (await call("GET", `${base(job)}/${job.id}`)).received;
    }
    let tries = 0;
    while (job.received < job.file.size) {
      if (job.state === "cancelled") return;
      const end = Math.min(job.file.size, job.received + job.part);
      try {
        job.received = await sendPart(job, job.received, job.file.slice(job.received, end));
        tries = 0;
      } catch (e) {
        if (job.state === "cancelled") return;
        tries += 1;
        if (tries >= TRIES || (e.status >= 400 && e.status < 500 && e.status !== 409)) throw e;
        await sleep(1000 * 2 ** tries);
        job.received = (await call("GET", `${base(job)}/${job.id}`)).received;
      }
    }
    await call("POST", `${base(job)}/${job.id}/finish`, {});
    job.state = "done";
    job.sent = job.file.size;
    forget(job);
    for (const l of finishedListeners) l({ share: job.share, path: job.path });
  } catch (e) {
    if (job.state === "cancelled") return;
    job.state = "failed";
    job.error = e.message;
    // a session the server gave up is begun again from nothing on retry
    if (e.status === 404) job.id = null;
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

/** Adds files to send: [{file, share, path, replace}]. Opens the window. */
export function upload(items) {
  for (const item of items) {
    jobs.push({ ...item, state: "waiting", sent: 0, received: 0, speed: 0, id: null, error: "" });
  }
  show();
  pump();
}

/**
 * Follows a task of the server (an archive being made or opened) in the same window: its progress, a button to stop
 * it. `done(ok, error)` is called at the end; when it answers true, a failure leaves the list.
 */
export function track({ task, title, done }) {
  const job = { op: true, task, path: title, share: "", file: { size: 100 }, state: "sending", sent: 0, received: 0, speed: 0, error: "", done };
  jobs.push(job);
  show();
  const poll = async () => {
    try {
      const st = await api.myTask(task);
      if (st.progress !== null && st.progress !== undefined) job.sent = st.progress;
      if (st.state === "running") {
        setTimeout(poll, 600);
      } else {
        job.state = st.state === "succeeded" ? "done" : job.state === "cancelled" ? "cancelled" : "failed";
        job.error = st.detail || "";
        if (job.state !== "failed") forget(job);
        // a failure the caller takes care of (a password to ask) leaves the list
        if (done && done(job.state === "done", job.error) === true && job.state === "failed") forget(job);
      }
    } catch (e) {
      job.state = "failed";
      job.error = e.message;
    }
    queueDraw();
  };
  poll();
}

/** Takes a job out of the list; the window goes away with the last one. */
function forget(job) {
  const at = jobs.indexOf(job);
  if (at >= 0) jobs.splice(at, 1);
  if (!jobs.length && win) {
    win.close(true);
    win = null;
  } else queueDraw();
}

/** Whether something is being sent (the page asks before it is left). */
export function busy() {
  return jobs.some((j) => j.state === "sending" || j.state === "waiting");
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
  if (job.id) call("DELETE", `${base(job)}/${job.id}`).catch(() => {});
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
  win = openFloating({ title: t("tr.title"), body: listEl, tools: [summaryEl], width: 560, height: 360, onClose: () => (win = null) });
  queueDraw();
}

function queueDraw() {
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

function draw() {
  if (!win || !win.win.isConnected) return;
  const active = jobs.filter((j) => !j.op && (j.state === "sending" || j.state === "waiting"));
  const total = active.reduce((s, j) => s + j.file.size, 0);
  const sent = active.reduce((s, j) => s + j.sent, 0);
  summaryEl.textContent = active.length ? t("tr.summary", { n: active.length, sent: fmt.size(sent), total: fmt.size(total) }) : "";
  listEl.replaceChildren(
    ...jobs.map((job) => {
      const ratio = job.file.size ? job.sent / job.file.size : 1;
      const fill = h("i", { class: job.state });
      fill.style.width = `${Math.round(ratio * 100)}%`;
      const line =
        job.op && job.state === "sending"
          ? `${job.sent} %`
          : job.state === "sending"
            ? `${fmt.size(job.sent)} / ${fmt.size(job.file.size)}${job.speed ? ` · ${fmt.size(job.speed)}/s · ${timeLeft(job)}` : ""}`
            : job.state === "failed"
              ? job.error
              : t(`tr.state.${job.state}`);
      const actions = [];
      if (job.state === "failed" && !job.op) {
        const b = h("button", { type: "button", class: "btn fx-btn icon-only", title: t("tr.retry"), "aria-label": t("tr.retry") }, icon("refresh"));
        b.addEventListener("click", () => retry(job));
        actions.push(b);
      }
      {
        const what = job.state === "failed" ? t("tr.dismiss") : t("tr.cancel");
        const b = h("button", { type: "button", class: "btn fx-btn icon-only", title: what, "aria-label": what }, icon("close"));
        b.addEventListener("click", () => cancel(job));
        actions.push(b);
      }
      return h(
        "div",
        { class: `tr-item ${job.state}` },
        h("div", { class: "tr-head" }, h("span", { class: "tr-name", title: job.op ? job.path : `${job.share}/${job.path}` }, job.op ? job.path : job.path.split("/").pop()), h("span", { class: "tr-actions" }, actions)),
        h("span", { class: "tr-bar" }, fill),
        h("span", { class: `tr-line small${job.state === "failed" ? " bad" : " muted"}` }, line),
      );
    }),
  );
}
