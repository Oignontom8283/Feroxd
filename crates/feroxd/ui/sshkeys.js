// The public SSH keys of an account (SFTP): the lines of an authorized_keys file, checked by the server, with the
// kind and the fingerprint of each key shown under them (as `ssh-keygen -l` writes it, to compare with the computer).

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { toast } from "./components.js";

/**
 * An editor of keys. `load()` resolves to {keys, parsed}; `save(text)` stores them. Returns its element; it fills
 * itself.
 */
export function keysEditor({ load, save, readOnly = false }) {
  const area = h("textarea", { class: "ssh-keys", rows: "5", spellcheck: "false", autocomplete: "off", placeholder: "ssh-ed25519 AAAA… name@computer", "aria-label": t("keys.title") });
  area.readOnly = readOnly;
  const list = h("ul", { class: "ssh-key-list" });
  const store = h("button", { type: "button", class: "btn primary" }, t("files.save"));
  const show = (view) => {
    area.value = view.keys;
    list.replaceChildren(...view.parsed.map((k) => h("li", {}, h("strong", {}, k.kind), " ", h("code", {}, k.fingerprint), k.comment ? h("span", { class: "muted" }, ` ${k.comment}`) : null)));
  };
  const fill = () =>
    load()
      .then(show)
      .catch((e) => list.replaceChildren(h("li", { class: "muted" }, e.message)));
  store.addEventListener("click", async () => {
    store.disabled = true;
    try {
      await save(area.value);
      toast(t("keys.saved"));
      await fill();
    } catch (e) {
      toast(e.message, "error");
    }
    store.disabled = false;
  });
  fill();
  return h("div", { class: "ssh-keys-box" }, area, list, readOnly ? null : h("p", {}, store));
}
