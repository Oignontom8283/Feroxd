// Settings page: the settings of the configuration file, changed in place (they are written into the file, comments
// kept), Samba, and the automatic updates.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, notice, pageBar, button, toast, field, openDialog, checkbox } from "../components.js";
import { can, whoAmI } from "../perm.js";

export async function load() {
  const [settings, samba, updates, services, sftp, rsync, wol] = await Promise.all([
    api.settings(),
    api.samba(),
    can("updates.view") ? api.updates().catch(() => null) : Promise.resolve(null),
    api.services().catch(() => []),
    api.sftp().catch(() => null),
    api.rsync().catch(() => null),
    api.wol().catch(() => null),
  ]);
  return { settings, samba, updates, services, sftp, rsync, wol };
}

/** The settings that can be changed, as the form shows them: [key, kind, label, help]. */
const FIELDS = [
  ["bind", "text", "settings.bind", "settings.h.bind"],
  ["https_bind", "text", "settings.https_bind", "settings.h.https_bind"],
  ["http", "choice:serve,redirect,off", "settings.http", "settings.h.http"],
  ["trusted_proxies", "list", "settings.proxies", "settings.h.proxies"],
  ["web", "bool", "settings.web", "settings.h.web"],
  ["session", "choice:hours,never,browser", "settings.session", ""],
  ["session_hours", "number", "settings.session_h", "settings.h.session"],
  ["password_min_length", "number", "settings.pw_min", "settings.h.pw"],
  ["password_max_length", "number", "settings.pw_max", "settings.h.pw"],
  ["password_level", "choice:weak,medium,high", "settings.pw_level", "settings.h.pw_level"],
  ["require_totp", "bool", "settings.require_totp", "settings.h.require_totp"],
  ["login_failures_per_address", "number", "settings.fail_address", "settings.h.fail"],
  ["log_retention_days", "number", "settings.log_days", "settings.h.zero"],
  ["log_max_megabytes", "number", "settings.log_mb", "settings.h.zero"],
  ["recycle_days", "number", "settings.recycle_days", "settings.h.recycle"],
  ["transfer_block_mib", "number", "settings.block_mib", "settings.h.block"],
  ["verify_uploads", "bool", "settings.verify_uploads", ""],
  ["mdns", "bool", "settings.mdns", ""],
  ["random_beacons", "bool", "settings.random_beacons", "settings.h.random_beacons"],
  ["wsd", "bool", "settings.wsd", ""],
  ["ftp_bind", "text", "settings.ftp_bind", ""],
  ["ftp_passive_ports", "text", "settings.ftp_passive_ports", ""],
  ["ftp_plain", "bool", "settings.ftp_plain", "settings.h.ftp_plain"],
  ["devices_scan", "bool", "settings.devices_scan", ""],
  ["devices_scan_minutes", "number", "settings.devices_scan_minutes", ""],
  ["devices_ports", "text", "settings.devices_ports", ""],
  ["devices_alert_new", "bool", "settings.devices_alert_new", ""],
  ["s3_bind", "text", "settings.s3_bind", "settings.h.s3_bind"],
  ["s3_region", "text", "settings.s3_region", ""],
  ["notify_url", "text", "settings.notify_url", "settings.h.notify_url"],
  ["notify_format", "choice:ntfy,json", "settings.notify_format", ""],
  ["notify_mail_server", "text", "settings.notify_mail_server", "settings.h.notify_mail_server"],
  ["notify_mail_from", "text", "settings.notify_mail_from", ""],
  ["notify_mail_to", "list", "settings.notify_mail_to", ""],
  ["notify_mail_username", "text", "settings.notify_mail_username", "settings.h.notify_mail_username"],
  ["notify_events", "set:backup-failed,backup-ok,smart-warning,task-failed,update-failed,login-new-address,new-device,power", "settings.notify_events", ""],
  ["updates.enabled", "bool", "updates.enabled", ""],
  ["updates.interval_days", "number", "settings.upd_days", ""],
  ["updates.hour", "number", "settings.upd_hour", "settings.h.hour"],
];

function valueOf(settings, key) {
  const dot = key.indexOf(".");
  const [a, b] = dot < 0 ? [key, null] : [key.slice(0, dot), key.slice(dot + 1)];
  return b ? (settings[a] || {})[b] : settings[a];
}

function configPanel(info, reload) {
  const s = info.settings;
  const editable = can("settings.manage");
  const inputs = new Map();
  // a setting the server does not show is not offered: an empty box would write a wrong value
  const rows = FIELDS.filter(([key]) => (info.editable || []).includes(key) && valueOf(s, key) !== undefined).map(([key, kind, label, help]) => {
    const id = `set-${key.replaceAll(".", "-")}`;
    const now = valueOf(s, key);
    let input;
    if (kind.startsWith("set:")) {
      const boxes = kind.slice(4).split(",").map((v) => {
        const box = h("input", { id: `${id}-${v}`, type: "checkbox", value: v, disabled: !editable });
        box.checked = (now || []).includes(v);
        return box;
      });
      input = h("div", { id, class: "check-set", role: "group", "aria-label": t(label) }, boxes.map((b) => h("div", {}, b, h("label", { for: b.id }, t(`settings.${key}.${b.value}`)))));
      inputs.set(key, { input, kind, now, boxes });
    } else if (kind === "bool") {
      input = h("input", { id, type: "checkbox" });
      input.checked = Boolean(now);
    } else if (kind.startsWith("choice:")) {
      input = h("select", { id }, kind.slice(7).split(",").map((v) => h("option", { value: v }, t(`settings.${key}.${v}`))));
      input.value = now;
    } else {
      input = h("input", { id, type: kind === "number" ? "number" : "text", autocomplete: "off", spellcheck: "false" });
      input.value = kind === "list" ? (now || []).join(" ") : now ?? "";
    }
    if (!inputs.has(key)) {
      input.disabled = !editable;
      inputs.set(key, { input, kind, now });
    }
    const restart = (info.restart_needed || []).includes(key);
    return field(id, t(label), h("span", {}, input, restart ? h("span", { class: "state warn small" }, " ", t("settings.after_restart")) : null), help ? t(help) : "");
  });
  const save = button(t("settings.save"), {
    kind: "primary",
    disabled: !editable,
    onClick: async () => {
      const changes = {};
      for (const [key, { input, kind, now, boxes }] of inputs) {
        let value;
        if (kind === "bool") value = input.checked;
        else if (kind === "number") value = Number(input.value);
        else if (boxes) value = boxes.filter((b) => b.checked).map((b) => b.value);
        else if (kind === "list") value = input.value.trim() ? input.value.trim().split(/\s+/) : [];
        else value = input.value.trim();
        const same = boxes ? JSON.stringify([...value].sort()) === JSON.stringify([...(now || [])].sort()) : kind === "list" ? JSON.stringify(value) === JSON.stringify(now || []) : value === now;
        if (!same) changes[key] = value;
      }
      if (!Object.keys(changes).length) return toast(t("settings.nothing"));
      const send = async () => {
        const answer = await api.changeSettings(changes);
        toast(answer.warning || t("settings.saved"), answer.warning ? "error" : "ok");
        reload();
      };
      if (changes.web === false) {
        // without the web interface, only the command line on the machine can turn it back on
        openDialog({
          title: t("settings.web_off_title"),
          body: notice("warn", "", t("settings.web_off_text", { file: s.config_file })),
          actions: [{ label: t("settings.web_off_ok"), kind: "danger", run: send }],
        });
        return undefined;
      }
      save.disabled = true;
      try {
        await send();
      } catch (e) {
        toast(e.message, "error");
        save.disabled = false;
      }
      return undefined;
    },
  });
  const test = button(t("settings.notify_test"), {
    disabled: !(s.notify_url || s.notify_mail_server),
    onClick: async () => {
      test.disabled = true;
      try {
        await api.testNotify();
        toast(t("settings.notify_tested"));
      } catch (e) {
        toast(e.message, "error");
      }
      test.disabled = false;
    },
  });
  return panel(
    t("settings.feroxd"),
    properties([
      [t("dash.version"), info.version],
      [t("settings.file"), h("code", {}, s.config_file)],
      [t("settings.auth"), s.auth === "none" ? t("settings.auth.none") : t("settings.auth.password")],
      [t("settings.https"), s.certificate || s.cert ? h("code", {}, s.certificate || s.cert) : t("settings.https_off")],
    ]),
    h("form", { class: "settings-form", onsubmit: (e) => e.preventDefault() }, ...rows),
    editable ? h("p", { class: "btnrow" }, save, test, restartButton(reload)) : null,
    editable ? null : h("p", { class: "muted small" }, t("settings.edit_hint")),
  );
}

/** The button that restarts Feroxd; the page waits for it to answer again, then shows itself anew. */
function restartButton(reload) {
  return button(t("settings.restart"), {
    iconName: "power",
    onClick: () =>
      openDialog({
        title: t("settings.restart_title"),
        body: h("p", {}, t("settings.restart_text")),
        actions: [
          {
            label: t("settings.restart"),
            kind: "danger",
            run: async () => {
              await api.restartFeroxd();
              toast(t("settings.restart_wait"));
              // gone for a moment (the answers fail), then back: the page is read again
              const started = Date.now();
              const until = started + 90 * 1000;
              let wasAway = false;
              const poll = async () => {
                const up = await api.health().then(() => true, () => false);
                if (!up) wasAway = true;
                if (up && (wasAway || Date.now() - started > 8000)) {
                  toast(t("settings.restart_back"));
                  reload();
                } else if (Date.now() < until) setTimeout(poll, 1500);
                else toast(t("settings.restart_late"), "error");
              };
              setTimeout(poll, 2000);
            },
          },
        ],
      }),
  });
}

/** The services that serve the shares: a tag says how each is, a button changes it, the bin removes it. */
function servicesPanel(services, reload) {
  const manage = can("settings.manage");
  const act = (svc, action, title, text, danger) =>
    openDialog({
      title,
      body: h("p", {}, text),
      actions: [
        {
          label: t(`services.${action}`),
          kind: danger ? "danger" : "primary",
          run: async () => {
            const started = await api.serviceAct(svc.id, action);
            toast(t("services.started"));
            // the page follows the task, and shows the new state once it has ended
            const until = Date.now() + 30 * 60 * 1000;
            const poll = async () => {
              const tasks = await api.tasks().catch(() => []);
              const task = tasks.find((x) => x.id === started.task);
              if (task && task.state !== "running") {
                if (task.state !== "succeeded") toast(task.detail || t("err.generic"), "error");
                reload();
              } else if (Date.now() < until) setTimeout(poll, 1500);
            };
            setTimeout(poll, 1500);
          },
        },
      ],
    });
  const rows = services.map((svc) => {
    const tag = !svc.installed ? ["off", t("services.not_installed")] : svc.tool ? ["on", t("services.installed")] : svc.active ? ["on", t("services.active")] : ["stopped", t("services.stopped")];
    const buttons = [];
    if (svc.tool && svc.installed) {
      // a tool is installed or removed, never started or stopped
    } else if (!svc.installed) {
      buttons.push(button(t("services.install"), { iconName: "plus", kind: "primary", disabled: !manage || !svc.can_install, onClick: () => act(svc, "install", t("services.install_title", { name: svc.label }), t("services.install_text"), false) }));
    } else if (svc.active) {
      buttons.push(button(t("services.stop"), { iconName: "power", disabled: !manage, onClick: () => act(svc, "stop", t("services.stop_title", { name: svc.label }), t("services.stop_text"), true) }));
    } else {
      buttons.push(button(t("services.start"), { iconName: "power", disabled: !manage, onClick: () => act(svc, "start", t("services.start_title", { name: svc.label }), t("services.start_text"), false) }));
    }
    if (svc.installed && svc.removable) {
      const bin = button("", { iconName: "trash", disabled: !manage || !svc.can_install, onClick: () => act(svc, "remove", t("services.remove_title", { name: svc.label }), t("services.remove_text"), true) });
      bin.title = t("services.remove");
      bin.setAttribute("aria-label", t("services.remove"));
      buttons.push(bin);
    }
    return h("div", { class: "svc-row" }, h("strong", {}, svc.label), h("span", { class: `svc-tag ${tag[0]}` }, tag[1]), h("span", { class: "spacer" }), ...buttons);
  });
  return panel(t("services.title"), h("div", { class: "svc-list" }, rows.length ? rows : h("p", { class: "muted" }, t("app.unknown"))), !services.some((s) => s.can_install) ? h("p", { class: "muted small panel-text" }, t("services.no_apt")) : null);
}

function sambaPanel(samba, reload) {
  const st = samba.status;
  // every exchange signed: SMB 3 is always asked, the signing is the one choice (it costs speed on an old processor)
  const signing = checkbox("samba-signing", t("settings.samba.signing"), samba.smb ? samba.smb.signing : true);
  signing.input.disabled = !can("shares.manage");
  signing.input.addEventListener("change", async () => {
    signing.input.disabled = true;
    try {
      const answer = await api.setSambaSettings({ signing: signing.input.checked });
      if (answer && answer.warning) toast(answer.warning, "error");
      else toast(t("settings.saved"));
    } catch (e) {
      toast(e.message, "error");
      signing.input.checked = !signing.input.checked;
    }
    signing.input.disabled = false;
    reload();
  });
  return panel(
    t("settings.samba"),
    st.installed
      ? properties([
          [t("settings.samba.version"), st.version || t("app.unknown")],
          [t("settings.samba.support"), st.explanation],
          [t("settings.samba.config"), h("code", {}, st.config_file)],
          [t("settings.samba.include"), `${st.include_enabled ? t("settings.samba.included") : t("settings.samba.not_included")} (${st.include_file})`],
          [t("settings.samba.protocol"), "SMB 3"],
        ])
      : h("p", { class: "muted" }, t("shares.not_installed")),
    st.installed ? h("div", { class: "settings-form" }, signing.row) : null,
  );
}

/** SFTP: how the accounts log in, and the keys of this machine to check the first connection. */
function sftpPanel(sftp, reload) {
  if (!sftp || !sftp.installed) return null;
  const passwords = checkbox("sftp-passwords", t("settings.sftp.passwords"), sftp.settings.passwords);
  passwords.input.disabled = !can("shares.manage");
  passwords.input.addEventListener("change", async () => {
    passwords.input.disabled = true;
    try {
      const answer = await api.setSftpSettings({ passwords: passwords.input.checked });
      if (answer && answer.warning) toast(answer.warning, "error");
      else toast(t("settings.saved"));
    } catch (e) {
      toast(e.message, "error");
      passwords.input.checked = !passwords.input.checked;
    }
    reload();
  });
  return panel(
    "SFTP",
    sftp.problem ? notice("warn", t("settings.sftp.problem"), h("p", {}, sftp.problem)) : null,
    properties(sftp.host_keys.map((k) => [k.kind, h("code", {}, k.fingerprint)])),
    h("div", { class: "settings-form" }, passwords.row),
  );
}

/** The network cards that wake the NAS when it is off. */
function wolPanel(wol, reload) {
  if (!wol || !wol.installed || !wol.cards.length) return null;
  const rows = wol.cards.map((card) => {
    const box = checkbox(`wol-${card.name}`, `${card.name} – ${card.mac}${card.supported ? "" : ` (${t("settings.wol.unsupported")})`}`, card.enabled);
    box.input.disabled = !can("settings.manage") || (!card.supported && !card.enabled);
    box.input.addEventListener("change", async () => {
      box.input.disabled = true;
      try {
        await api.setWol(card.name, box.input.checked);
        toast(t("settings.saved"));
      } catch (e) {
        toast(e.message, "error");
      }
      reload();
    });
    return box.row;
  });
  return panel("Wake-on-LAN", h("div", { class: "settings-form" }, rows));
}

/** rsync: the networks that may connect to the daemon, one a line. */
function rsyncPanel(rsync, reload) {
  if (!rsync || !rsync.installed) return null;
  const networks = h("textarea", { id: "rsync-networks", rows: "4", spellcheck: "false" });
  networks.value = rsync.networks.join("\n");
  networks.disabled = !can("shares.manage");
  const store = (list) => async () => {
    try {
      const answer = await api.setRsyncSettings({ networks: list() });
      if (answer && answer.warning) toast(answer.warning, "error");
      else toast(t("settings.rsync.saved"));
      reload();
    } catch (e) {
      toast(e.message, "error");
    }
  };
  return panel(
    "rsync",
    h("div", { class: "settings-form" }, field("rsync-networks", t("settings.rsync.networks"), networks)),
    can("shares.manage")
      ? h(
          "p",
          {},
          button(t("shares.save"), { kind: "primary", onClick: store(() => networks.value.split(/\s+/).filter(Boolean)) }),
          " ",
          rsync.default ? null : button(t("settings.rsync.default"), { onClick: store(() => []) }),
        )
      : null,
  );
}

function updatesPanel(updates, reload) {
  if (!updates) return null;
  const last = updates.last;
  const run = button(t("updates.run"), { iconName: "refresh", disabled: !(can("updates.manage") && updates.capable) || updates.running });
  run.addEventListener("click", async () => {
    run.disabled = true;
    try {
      await api.runUpdate();
      toast(t("updates.started"));
    } catch (e) {
      toast(e.message, "error");
    }
    setTimeout(reload, 1500);
  });
  return panel(
    t("updates.title"),
    properties([
      [t("updates.enabled"), updates.enabled ? t("updates.on") : t("updates.off")],
      [t("updates.method"), updates.command.length ? `${t("updates.method.command")}: ${updates.command.join(" ")}` : t("updates.method.apt")],
      [t("updates.capable"), updates.capable ? t("updates.can") : updates.problem],
      [t("updates.every"), t("updates.every_value", { n: updates.interval_days, hour: String(updates.hour).padStart(2, "0") })],
      [t("updates.last"), last ? `${new Date(last.time * 1000).toLocaleString()} – ${last.ok ? t("updates.ok") : t("updates.failed")}: ${last.summary}` : t("updates.never")],
    ]),
    updates.running ? h("p", { class: "muted" }, t("updates.running")) : null,
    h("p", {}, run),
    h("p", { class: "muted small" }, t("updates.hint")),
  );
}

/** A copy of the whole configuration: taken away as a file, and put back from one. */
function copyButtons() {
  const file = h("input", { type: "file", accept: ".json,application/json", class: "offscreen", "aria-label": t("settings.copy_restore") });
  file.addEventListener("change", () => {
    const chosen = file.files[0];
    file.value = "";
    if (!chosen) return;
    openDialog({
      title: t("settings.copy_restore"),
      body: h("p", {}, t("settings.copy_restore_text", { name: chosen.name })),
      actions: [
        {
          label: t("settings.copy_restore"),
          kind: "danger",
          run: async () => {
            let copy;
            try {
              copy = JSON.parse(await chosen.text());
            } catch {
              throw new Error(t("settings.copy_bad"));
            }
            await api.restoreConfiguration(copy);
            toast(t("settings.copy_restored"));
          },
        },
      ],
    });
  });
  return [
    button(t("settings.copy_download"), { iconName: "download", onClick: () => location.assign("/api/settings/backup") }),
    button(t("settings.copy_restore"), { iconName: "upload", onClick: () => file.click() }),
    file,
  ];
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" }, pageBar(t("settings.title"), ...(whoAmI().admin ? copyButtons() : [])));
  if (data.samba.status.support === "refused" || data.samba.status.support === "unknown") {
    root.append(notice("warn", "", data.samba.status.explanation));
  }
  root.append(
    h(
      "div",
      { class: "cols" },
      h("div", { class: "col" }, configPanel(data.settings, reload)),
      h("div", { class: "col" }, servicesPanel(data.services, reload), sambaPanel(data.samba, reload), sftpPanel(data.sftp, reload), rsyncPanel(data.rsync, reload), wolPanel(data.wol, reload), updatesPanel(data.updates, reload)),
    ),
  );
  return root;
}
