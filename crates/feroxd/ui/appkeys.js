// The keys of my account: for WebDAV and FTP, a long secret per program (a drive of Windows, a scanner), and the access
// keys of S3 for the backup tools, taken back one by one; for rsync, a single one.

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { button, openDialog, panel, properties, toast, field } from "./components.js";

function copyAction(label, text, kind = "primary") {
  return {
    label,
    kind,
    run: async () => {
      await navigator.clipboard.writeText(text).catch(() => {
        throw new Error(t("passgen.copy_failed"));
      });
      toast(t("passgen.copied"));
    },
  };
}

function shownOnce(key) {
  openDialog({
    title: key.label,
    body: h("div", {}, h("code", { class: "app-key-secret" }, key.secret)),
    actions: [copyAction(t("appkeys.copy"), key.secret)],
  });
}

/** An S3 key: what the program asks for, all of it. */
function s3ShownOnce(key) {
  const rows = [
    [t("s3keys.access"), h("code", { class: "app-key-secret" }, key.id)],
    [t("s3keys.secret"), h("code", { class: "app-key-secret" }, key.secret)],
  ];
  if (key.port) rows.push([t("s3keys.address"), h("code", {}, `${key.tls ? "https" : "http"}://${location.hostname}:${key.port}`)]);
  rows.push([t("s3keys.region"), h("code", {}, key.region)]);
  openDialog({ title: key.label, body: properties(rows), actions: [copyAction(t("s3keys.copy"), key.secret)] });
}

export function appKeysPanel() {
  return keysPanel({ id: "app-key-label", title: t("appkeys.title"), hint: t("appkeys.label"), list: api.appKeys, make: api.appKeyMake, revoke: api.appKeyRevoke, show: shownOnce });
}

export function s3KeysPanel() {
  return keysPanel({ id: "s3-key-label", title: t("s3keys.title"), hint: t("s3keys.label"), list: api.s3Keys, make: api.s3KeyMake, revoke: api.s3KeyRevoke, show: s3ShownOnce, ids: true });
}

function keysPanel(kind) {
  const list = h("ul", { class: "app-key-list" });
  const label = h("input", { id: kind.id, type: "text", maxlength: "40", autocomplete: "off", placeholder: kind.hint });
  const fill = async () => {
    try {
      const keys = await kind.list();
      list.replaceChildren(
        ...keys.map((k) =>
          h(
            "li",
            {},
            h("strong", {}, k.label),
            " ",
            kind.ids ? h("code", {}, k.id) : null,
            " ",
            h("span", { class: "muted" }, new Date(k.created * 1000).toLocaleDateString()),
            " ",
            button(t("appkeys.revoke"), {
              onClick: async () => {
                try {
                  await kind.revoke(k.id);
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
        const key = await kind.make(label.value);
        label.value = "";
        kind.show(key);
        await fill();
      } catch (e) {
        toast(e.message, "error");
      }
    },
  });
  fill();
  return panel(kind.title, list, h("div", { class: "inline-form" }, field(kind.id, kind.hint, label), h("div", { class: "form-actions" }, make)));
}

/** The rsync key of the account; `state` is null when it cannot be known. Nothing is shown to who has no use for it. */
export function rsyncKeyPanel(state, reload) {
  if (!state || !(state.available || state.created)) return null;
  const act = (run) => async () => {
    try {
      await run();
    } catch (e) {
      toast(e.message, "error");
    }
    reload();
  };
  const make = button(t(state.created ? "rsynckey.replace" : "appkeys.make"), {
    kind: state.created ? "" : "primary",
    onClick: act(async () => {
      const made = await api.rsyncKeyMake();
      shownOnce({ label: t("rsynckey.title"), secret: made.secret });
    }),
  });
  return panel(
    t("rsynckey.title"),
    state.created ? properties([[t("rsynckey.created"), new Date(state.created * 1000).toLocaleDateString()]]) : null,
    h("p", {}, state.available ? make : null, " ", state.created ? button(t("appkeys.revoke"), { onClick: act(() => api.rsyncKeyRevoke()) }) : null),
  );
}
