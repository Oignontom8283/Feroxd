// How a file is cut for a transfer in blocks. The size of the blocks is the server's choice (25 MiB unless the page
// asks for another one); the last block is what is left.

export const BLOCK = 25 * 1024 * 1024;

/** How many blocks a file of `size` bytes makes. */
export function blockCount(size, block) {
  return block > 0 ? Math.ceil(size / block) : 0;
}

/** Where block `n` starts and ends (end excluded), in bytes. */
export function blockSpan(size, block, n) {
  const start = n * block;
  return { start, end: Math.min(size, start + block) };
}

/** A short form of a fingerprint to show: the first 12 digits. */
export function shortHash(hex) {
  return hex ? `${hex.slice(0, 12)}…` : "";
}
