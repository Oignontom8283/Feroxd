// A download in blocks. The server cuts the file in blocks (25 MiB) and sends each followed by its SHA-256; the
// page works the fingerprint out of what arrived and takes the block only when they agree (a block that does not is
// asked again, alone). The blocks that are there stay there: after a cut, a retry asks only for the others. A mark of
// the version of the file goes with every request, so a file that changes meanwhile is noticed instead of being saved
// half old and half new. At the end the fingerprint of the whole (the SHA-256 of the fingerprints of the blocks) is
// worked out and shown, and the sink hands the file over.
//
// `job` is changed as it goes: blocks, blockIndex, blockBytes, doneBytes, sent, phase, digests, fingerprint.

import { ApiError } from "../api.js";
import { t } from "../i18n.js";
import { call, request, sleep, worthRetrying } from "./http.js";
import { sha256, toHex, treeHash } from "./sha256.js";
import { blockSpan } from "./blocks.js";
import { pickSink } from "./sinks.js";

const TRIES = 5;

export async function downloadBlocks(job, changed) {
  const root = `/api/files/${encodeURIComponent(job.share)}`;
  const q = `path=${encodeURIComponent(job.path)}`;
  const cancelled = () => job.state === "cancelled";

  job.phase = "starting";
  changed();
  const m = await call("GET", `${root}/blocks?${q}`);
  if (job.etag && job.etag !== m.etag) {
    // the file is not the one whose blocks are kept
    job.sink && job.sink.abort();
    job.sink = null;
    job.digests = null;
  }
  job.etag = m.etag;
  job.file = { size: m.size };
  job.block = m.block;
  job.blocks = m.blocks;
  job.sink = job.sink || (pickSink(m.size) && pickSink(m.size).create(job));
  if (!job.sink) throw new ApiError(0, t("tr.too_big"));
  job.digests = job.digests || new Array(m.blocks).fill(null);

  job.doneBytes = 0;
  for (let i = 0; i < job.blocks; i += 1) {
    if (cancelled()) return;
    const { start, end } = blockSpan(m.size, m.block, i);
    job.blockIndex = i;
    job.blockBytes = 0;
    if (job.sink.has(i) && job.digests[i]) {
      job.doneBytes += end - start;
      job.sent = job.doneBytes;
      job.skipped = (job.skipped || 0) + 1;
      job.mark = null;
      continue;
    }
    job.phase = "receiving";
    job.sent = job.doneBytes;
    changed();
    let buffer = null;
    let hash = "";
    for (let tries = 1; ; tries += 1) {
      try {
        const r = await request(job, {
          method: "GET",
          url: `${root}/blocks/${i}?${q}&block=${m.block}&etag=${encodeURIComponent(m.etag)}`,
          bytes: true,
          onProgress: (loaded) => {
            job.blockBytes = Math.min(loaded, end - start);
            job.sent = job.doneBytes + job.blockBytes;
            changed();
          },
        });
        job.phase = "hashing";
        changed();
        // the block, then the 32 bytes of its fingerprint
        const damaged = () => new ApiError(422, t("tr.block_damaged", { n: i + 1 }));
        if (r.data.byteLength !== end - start + 32) throw damaged();
        buffer = new Uint8Array(r.data, 0, end - start);
        hash = toHex(await sha256(buffer));
        if (hash !== toHex(new Uint8Array(r.data, end - start))) throw damaged();
        break;
      } catch (e) {
        if (cancelled()) return;
        // a file that changed is not a reason to try again
        if (tries >= TRIES || !worthRetrying(e)) throw e;
        job.retrying = tries;
        job.phase = "receiving";
        changed();
        await sleep(1000 * 2 ** (tries - 1));
      }
    }
    job.retrying = 0;
    await job.sink.write(i, buffer);
    job.digests[i] = hash;
    job.doneBytes += end - start;
    job.sent = job.doneBytes;
    job.blockBytes = end - start;
    changed();
  }
  if (cancelled()) return;
  job.fingerprint = await treeHash(job.digests);
  job.phase = "saving";
  changed();
  await job.sink.finish(job.name || job.path.split("/").pop());
}
