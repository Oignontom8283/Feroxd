// A generator of strong passwords next to a password field. The characters are drawn from the random bytes of the
// browser mixed (XOR) with random bytes from the NAS: the result is as unpredictable as the better of the two.

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { toast } from "./components.js";

const SETS = {
  lower: "abcdefghijklmnopqrstuvwxyz",
  upper: "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
  digits: "0123456789",
  symbols: "!#$%&()*+,-./:;<=>?@[]^_{|}~",
};
const PRESETS = [6, 12, 24, 128];

/** `count` random bytes: those of the browser, XOR those of the NAS when it answers. */
async function randomBytes(count) {
  const bytes = crypto.getRandomValues(new Uint8Array(count));
  try {
    const { hex } = await api.random(count);
    if (hex.length === count * 2) for (let i = 0; i < count; i++) bytes[i] ^= parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  } catch {
    // not logged in, or the NAS is not there: the browser's bytes are good on their own
  }
  return bytes;
}

/** A password of `length` characters from `pools`, with at least one of each pool when the length allows it. */
export async function generate(length, pools) {
  const alphabet = pools.join("");
  if (!alphabet) return "";
  const limit = 256 - (256 % alphabet.length);
  for (;;) {
    const out = [];
    while (out.length < length) {
      for (const b of await randomBytes(length * 2 + 16)) {
        if (b < limit && out.length < length) out.push(alphabet[b % alphabet.length]);
      }
    }
    const text = out.join("");
    if (length < pools.length || pools.every((p) => [...p].some((c) => text.includes(c)))) return text;
  }
}

/**
 * The generator for the fields `targets` (each gets the same password). `limits` is {min, max} of the characters a
 * password may have.
 */
export function passwordGenerator(targets, limits) {
  const box = h("div", { class: "passgen" });
  const shown = h("code", { class: "passgen-out", "aria-live": "polite" });
  const length = h("input", { type: "number", class: "passgen-len", min: "1", max: "1024", value: String(Math.max(12, limits?.min ?? 12)), "aria-label": t("passgen.length") });
  const checks = Object.keys(SETS).map((name) => {
    const box = h("input", { type: "checkbox", checked: true });
    return { name, box, label: h("label", { class: "passgen-set" }, box, name === "lower" ? "a-z" : name === "upper" ? "A-Z" : name === "digits" ? "0-9" : "#$%") };
  });
  const run = async (n) => {
    const pools = checks.filter((c) => c.box.checked).map((c) => SETS[c.name]);
    if (!pools.length) return;
    const wanted = Math.min(Math.max(n, 1), 1024);
    length.value = String(wanted);
    const password = await generate(wanted, pools);
    for (const input of targets) input.value = password;
    shown.textContent = password;
    copy.hidden = false;
  };
  const copy = h("button", { type: "button", class: "btn", hidden: true, onclick: async () => {
    try {
      await navigator.clipboard.writeText(shown.textContent);
      toast(t("passgen.copied"));
    } catch {
      toast(t("passgen.copy_failed"), "error");
    }
  } }, t("passgen.copy"));
  const go = h("button", { type: "button", class: "btn", onclick: () => run(Number(length.value) || 12) }, t("passgen.generate"));
  box.append(
    h("div", { class: "passgen-row" }, go, length, ...PRESETS.map((n) => h("button", { type: "button", class: "btn", onclick: () => run(n) }, String(n)))),
    h("div", { class: "passgen-row" }, ...checks.map((c) => c.label), copy),
    shown,
  );
  return box;
}
