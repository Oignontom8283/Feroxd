import test from "node:test";
import assert from "node:assert/strict";
import { createHash, webcrypto } from "node:crypto";
import { Sha256, sha256, toHex, treeHash } from "../../crates/feroxd/ui/transfer/sha256.js";
import { blockCount, blockSpan, shortHash } from "../../crates/feroxd/ui/transfer/blocks.js";

const node = (bytes) => createHash("sha256").update(bytes).digest("hex");

test("the SHA-256 of the page agrees with the one of the system, for every length around a block of 64 bytes", () => {
  for (const n of [0, 1, 3, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129, 1000, 4096, 100003]) {
    const data = Uint8Array.from({ length: n }, (_, i) => (i * 31 + 7) & 255);
    assert.equal(toHex(new Sha256().update(data).digest()), node(data), `length ${n}`);
  }
  assert.equal(toHex(new Sha256().update(new TextEncoder().encode("abc")).digest()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
});

test("hashing in pieces gives the same as in one go", () => {
  const data = Uint8Array.from({ length: 10000 }, (_, i) => (i * 13) & 255);
  const parts = new Sha256();
  for (let at = 0; at < data.length; at += 777) parts.update(data.subarray(at, at + 777));
  assert.equal(toHex(parts.digest()), node(data));
});

test("without the browser's own SHA-256 (a page on plain HTTP) the slow way gives the same answer", async () => {
  const data = Uint8Array.from({ length: 9 * 1024 * 1024 }, (_, i) => (i * 7) & 255);
  const saved = Object.getOwnPropertyDescriptor(globalThis, "crypto");
  Object.defineProperty(globalThis, "crypto", { value: undefined, configurable: true });
  try {
    assert.equal(toHex(await sha256(data)), node(data));
  } finally {
    if (saved) Object.defineProperty(globalThis, "crypto", saved);
    else delete globalThis.crypto;
  }
  assert.equal(toHex(await sha256(data)), node(data), "and with it");
  void webcrypto;
});

test("the fingerprint of a whole file is the hash of the hashes of its blocks, as the server works it out", async () => {
  assert.equal(await treeHash([]), node(new Uint8Array(0)));
  const a = node(Buffer.from("first"));
  const b = node(Buffer.from("second"));
  const raw = Buffer.concat([Buffer.from(a, "hex"), Buffer.from(b, "hex")]);
  assert.equal(await treeHash([a, b]), node(raw));
  assert.notEqual(await treeHash([a, b]), await treeHash([b, a]));
});

test("the blocks of a file are counted and the last one is what is left", () => {
  const M = 1024 * 1024;
  assert.equal(blockCount(0, 25 * M), 0);
  assert.equal(blockCount(25 * M, 25 * M), 1);
  assert.equal(blockCount(25 * M + 1, 25 * M), 2);
  assert.deepEqual(blockSpan(60 * M, 25 * M, 2), { start: 50 * M, end: 60 * M });
  assert.equal(shortHash("0123456789abcdef"), "0123456789ab…");
});
