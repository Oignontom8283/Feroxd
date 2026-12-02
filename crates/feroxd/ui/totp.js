// Setting up the one-time code of an account: the QR code and the secret of an authenticator application, a code to
// prove it works, then the recovery codes (shown once).

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { button, field, notice, toast } from "./components.js";
import { whoAmI } from "./perm.js";

/** The text file of the recovery codes, named after the NAS: `{name}_feroxd-recovery.txt`. */
function saveCodes(codes) {
  const me = whoAmI();
  const name = (me.hostname || location.hostname || "feroxd").replace(/[^A-Za-z0-9._-]/g, "_");
  const text = [`${t("totp.file_title")} - ${me.hostname || location.hostname}`, `${t("login.username")}: ${me.user}`, new Date().toISOString().slice(0, 16).replace("T", " ") + " UTC", "", t("totp.recovery_text"), "", ...codes, ""].join("\n");
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" }));
  const a = h("a", { href: url, download: `${name}_feroxd-recovery.txt` });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

/** The recovery codes, to keep. */
export function recoveryCodes(codes) {
  const list = h("pre", { class: "recovery" }, codes.join("\n"));
  const copy = button(t("totp.copy"), {
    onClick: async () => {
      try {
        await navigator.clipboard.writeText(codes.join("\n"));
        toast(t("totp.copied"));
      } catch {
        // the codes stay selectable on screen
      }
    },
  });
  const save = button(t("totp.download"), { iconName: "download", onClick: () => saveCodes(codes) });
  return h("div", {}, notice("warn", t("totp.recovery_title"), h("p", {}, t("totp.recovery_text"))), list, h("p", { class: "btnrow" }, save, copy));
}

/**
 * The steps to set up an authenticator. `done` is called once the person has seen their recovery codes and said so.
 * Everything is made as soon as the node exists: a secret is asked from the server, but nothing is turned on until a
 * code of it is typed.
 */
export function totpSetup(done) {
  const root = h("div", { class: "totp-setup" });
  const code = h("input", { id: "totp-code", type: "text", inputmode: "numeric", autocomplete: "one-time-code", maxlength: "7", spellcheck: "false" });
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const confirm = button(t("totp.confirm"), { kind: "primary" });
  const showCodes = (codes) => {
    root.replaceChildren(recoveryCodes(codes), h("p", {}, button(t("totp.saved"), { kind: "primary", onClick: done })));
  };
  confirm.addEventListener("click", async () => {
    error.hidden = true;
    confirm.disabled = true;
    try {
      const answer = await api.totpConfirm(code.value.trim());
      showCodes(answer.recovery);
    } catch (e) {
      error.textContent = e.message;
      error.hidden = false;
      confirm.disabled = false;
      code.select();
    }
  });
  code.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      confirm.click();
    }
  });
  api
    .totpBegin()
    .then((begun) => {
      // an SVG shown as an image runs nothing (as the icons of the explorer)
      const picture = h("img", { class: "qr", alt: t("totp.qr"), src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(begun.qr)}` });
      root.replaceChildren(
        picture,
        field("totp-secret", t("totp.secret"), h("code", { id: "totp-secret", class: "totp-secret" }, begun.secret)),
        field("totp-code", t("totp.code"), code),
        error,
        h("p", {}, confirm),
      );
      code.focus();
    })
    .catch((e) => {
      root.replaceChildren(notice("error", "", e.message));
    });
  return root;
}
