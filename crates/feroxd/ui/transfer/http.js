// The two ways the transfers talk to the server: a call that answers with JSON, and a request whose progress is
// followed (XMLHttpRequest, the only one that tells how much of a body went out).

import { t } from "../i18n.js";
import { ApiError } from "../api.js";

/** A call with a JSON body (or none) and a JSON answer; an error carries the status and the words of the server. */
export function call(method, url, body) {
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

/**
 * One request with its progress. `onProgress(loaded)` is told how many bytes of the body went out (or, for a download,
 * came in). `job.xhr` holds the request while it runs, so that a cancel can stop it. Resolves to
 * `{status, data, header(name)}`; `data` is the parsed JSON, or the bytes when `bytes` is set.
 */
export function request(job, { method, url, headers = {}, body, bytes = false, onProgress }) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    job.xhr = xhr;
    xhr.open(method, url);
    xhr.withCredentials = true;
    if (bytes) xhr.responseType = "arraybuffer";
    for (const [k, v] of Object.entries(headers)) xhr.setRequestHeader(k, v);
    if (onProgress) (bytes ? xhr : xhr.upload).addEventListener("progress", (e) => onProgress(e.loaded));
    xhr.addEventListener("error", () => reject(new ApiError(0, t("err.network"))));
    xhr.addEventListener("abort", () => reject(new ApiError(-1, "aborted")));
    xhr.addEventListener("load", () => {
      job.xhr = null;
      const ok = xhr.status >= 200 && xhr.status < 300;
      let data = null;
      if (bytes && ok) data = xhr.response;
      else {
        try {
          data = JSON.parse(bytes ? new TextDecoder().decode(xhr.response) : xhr.responseText);
        } catch {
          // no JSON
        }
      }
      if (ok) resolve({ status: xhr.status, data, header: (n) => xhr.getResponseHeader(n) });
      else reject(new ApiError(xhr.status, (data && data.error) || t("err.generic")));
    });
    xhr.send(body);
  });
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Is this a failure worth trying again (the network, a busy server, a block that arrived damaged)? */
export function worthRetrying(e) {
  return !(e.status >= 400 && e.status < 500 && e.status !== 409 && e.status !== 422 && e.status !== 408 && e.status !== 429);
}
