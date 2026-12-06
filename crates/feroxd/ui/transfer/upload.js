// An upload in blocks. The file is cut in blocks (the size is the server's: 25 MiB by default, well under the 100 MB a
// request may weigh behind Cloudflare). Each block is read, its SHA-256 worked out, and sent on its own with that
// fingerprint: the server writes it at its place, checks the fingerprint, and says which blocks it has. A cut costs
// the block that was under way; the file sent again finds its session and skips the blocks that are already there
// (they are checked against the fingerprints of the file as it is now). When every block is there the server reads
// the file again, checks every block and the fingerprint of the whole (the SHA-256 of the fingerprints of the blocks),
// and only then gives the file its name: the page asks how that goes.
//
// `job` is changed as it goes (the window draws from it): blocks, blockIndex, blockBytes, doneBytes, sent, phase,
// digests (the fingerprint of each block), verified, fingerprint.

import { ApiError } from "../api.js";
import { call, request, sleep, worthRetrying } from "./http.js";
import { sha256, toHex, treeHash } from "./sha256.js";
import { blockSpan } from "./blocks.js";

const TRIES = 5;
/** How many times the check may send a block again before the upload is given up. */
const ROUNDS = 3;

export async function uploadBlocks(job, changed) {
  const base = `/api/files/${encodeURIComponent(job.share)}/uploads`;
  const cancelled = () => job.state === "cancelled";
  const size = job.file.size;

  job.phase = "starting";
  changed();
  let info = null;
  if (job.id) {
    try {
      info = await call("GET", `${base}/${job.id}`);
    } catch (e) {
      if (e.status !== 404) throw e;
      job.id = null;
    }
  }
  if (!info) {
    info = await call("POST", base, { path: job.path, size, modified: Math.floor(job.file.lastModified / 1000), replace: job.replace });
    job.digests = [];
  }
  job.id = info.id;
  // cancelled before the server had answered: there was nothing to give up yet
  if (cancelled()) {
    call("DELETE", `${base}/${info.id}`).catch(() => {});
    return;
  }
  job.block = info.block;
  job.blocks = info.blocks;
  job.resumed = Boolean(info.resumed);
  job.digests = job.digests && job.digests.length === info.blocks ? job.digests : new Array(info.blocks).fill(null);
  let have = info.hashes;

  const prepare = async (i) => {
    const { start, end } = blockSpan(size, job.block, i);
    const buffer = await job.file.slice(start, end).arrayBuffer();
    if (!job.digests[i]) job.digests[i] = toHex(await sha256(buffer));
    return { buffer, hash: job.digests[i] };
  };

  const sendMissing = async () => {
    job.doneBytes = 0;
    job.skipped = 0;
    let next = job.blocks ? prepare(0) : null;
    for (let i = 0; i < job.blocks; i += 1) {
      if (cancelled()) return;
      job.blockIndex = i;
      job.blockBytes = 0;
      job.phase = "hashing";
      job.sent = job.doneBytes;
      changed();
      const { buffer, hash } = await next;
      next = i + 1 < job.blocks ? prepare(i + 1) : null;
      if (next) next.catch(() => {});
      if (have[i] === hash) {
        job.doneBytes += buffer.byteLength;
        job.skipped += 1;
        job.sent = job.doneBytes;
        // what was there already says nothing of the speed
        job.mark = null;
        continue;
      }
      job.phase = "sending";
      changed();
      for (let tries = 1; ; tries += 1) {
        try {
          await request(job, {
            method: "PUT",
            url: `${base}/${job.id}/blocks/${i}`,
            headers: { "content-type": "application/octet-stream", "x-feroxd-sha256": hash },
            body: buffer,
            onProgress: (loaded) => {
              job.blockBytes = loaded;
              job.sent = job.doneBytes + loaded;
              changed();
            },
          });
          break;
        } catch (e) {
          if (cancelled()) return;
          if (tries >= TRIES || !worthRetrying(e)) throw e;
          job.retrying = tries;
          changed();
          await sleep(1000 * 2 ** (tries - 1));
          // the block may have landed although the answer did not: ask which ones the server has
          try {
            have = (await call("GET", `${base}/${job.id}`)).hashes;
          } catch (e2) {
            if (e2.status === 404) throw e2;
          }
          if (have[i] === hash) break;
        }
      }
      job.retrying = 0;
      have[i] = hash;
      job.doneBytes += buffer.byteLength;
      job.sent = job.doneBytes;
      job.blockBytes = buffer.byteLength;
      changed();
    }
  };

  for (let round = 1; round <= ROUNDS; round += 1) {
    await sendMissing();
    if (cancelled()) return;
    job.fingerprint = await treeHash(job.digests);
    job.phase = "verifying";
    job.verified = 0;
    changed();
    await call("POST", `${base}/${job.id}/finish`, { sha256: job.fingerprint });
    for (;;) {
      await sleep(job.verified ? 700 : 400);
      if (cancelled()) return;
      const s = await call("GET", `${base}/${job.id}`);
      job.verified = s.verified;
      changed();
      if (s.state === "done") return;
      if (s.state === "failed") throw new ApiError(500, s.error);
      if (s.state === "receiving") {
        // the check found a block that is not what arrived: only that one is sent again
        have = s.hashes;
        job.error = s.error;
        break;
      }
    }
  }
  throw new ApiError(500, job.error || "the file could not be checked");
}
