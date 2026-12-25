// The WebDAV and FTP keys of my account: a long secret per program (a drive of Windows, a phone), taken back one by one.

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { button, openDialog, panel, toast, field } from "./components.js";

function shownOnce(key) {
  const secret = h("code", { class: "app-key-secret" }, key.secret);
  openDialog({
    title: key.label,
    body: h("div", {}, secret),
    actions: [
      {
        label: t("appkeys.copy"),
        kind: "primary",
        run: async () => {
          await navigator.clipboard.writeText(key.secret).catch(() => {
            throw new Error(t("passgen.copy_failed"));
          });
          toast(t("passgen.copied"));
        },
      },
    ],
  });
}

export function appKeysPanel() {
  const list = h("ul", { class: "app-key-list" });
  const label = h("input", { id: "app-key-label", type: "text", maxlength: "40", autocomplete: "off", placeholder: t("appkeys.label") });
  const fill = async () => {
    try {
      const keys = await api.appKeys();
      list.replaceChildren(
        ...keys.map((k) =>
          h(
            "li",
            {},
            h("strong", {}, k.label),
            " ",
            h("span", { class: "muted" }, new Date(k.created * 1000).toLocaleDateString()),
            " ",
            button(t("appkeys.revoke"), {
              onClick: async () => {
                try {
                  await api.appKeyRevoke(k.id);
                  await fill();
                } catch (e) {
                  toast(e.message, "error");
                }
              },
            }),
          ),
        ),
      );
    } catch (e) {
      list.replaceChildren(h("li", { class: "muted" }, e.message));
    }
  };
  const make = button(t("appkeys.make"), {
    kind: "primary",
    onClick: async () => {
      try {
        const key = await api.appKeyMake(label.value);
        label.value = "";
        shownOnce(key);
        await fill();
      } catch (e) {
        toast(e.message, "error");
      }
    },
  });
  fill();
  return panel(t("appkeys.title"), list, h("div", { class: "inline-form" }, field("app-key-label", t("appkeys.label"), label), h("div", { class: "form-actions" }, make)));
}
