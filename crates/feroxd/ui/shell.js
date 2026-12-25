// Writing a path into a shell as one word: typed into a terminal, it must not run anything by itself.

/**
 * `path` quoted for a POSIX shell. A name with control characters (a new line would press Enter) is written with the
 * escapes of `$'...'`, so that nothing but printable text is ever typed.
 */
export function shellQuote(path) {
  if (!/[\x00-\x1f\x7f-\x9f]/.test(path)) return `'${path.replaceAll("'", "'\\''")}'`;
  const escaped = path.replace(/[\\'\x00-\x1f\x7f-\x9f]/g, (c) => {
    if (c === "\\" || c === "'") return `\\${c}`;
    const code = c.charCodeAt(0);
    return code < 0x80 ? `\\x${code.toString(16).padStart(2, "0")}` : `\\u${code.toString(16).padStart(4, "0")}`;
  });
  return `$'${escaped}'`;
}
