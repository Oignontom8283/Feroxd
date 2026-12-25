// Shares page: the shares of Feroxd (shares.toml) in a grid, with a column of the services that serve each one, who
// may do what, and whether its folder is prepared. The shares written by hand in smb.conf are shown below, and left
// alone. A window adds or changes a share: the settings common to every service first, then those of each service.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, field, checkbox, openDialog, toast, button, grid, pageBar, panel } from "../components.js";
import { accessTags } from "../access-tags.js";
import { can } from "../perm.js";
import { isSystem } from "../disk-model.js";
import * as fmt from "../format.js";

let selectedName = null;
/** A share to show at once, asked from elsewhere (the explorer's "Edit the share"): selected and lit up. */
let flashName = null;

/** Shows this share when the page opens next: selected, scrolled to and briefly lit up. */
export function focusShare(name) {
  selectedName = name;
  flashName = name;
}

/** The services a share can have, in the order they are shown. */
const SERVICES = [
  { id: "smb", label: "SMB", icon: "smb", byDefault: true },
  { id: "sftp", label: "SFTP", icon: "lock", byDefault: false },
  { id: "webdav", label: "WebDAV", icon: "network", byDefault: false },
  { id: "ftp", label: "FTP", icon: "network", byDefault: false },
  { id: "nfs", label: "NFS", icon: "network", byDefault: false },
  { id: "dlna", label: "DLNA", icon: "network", byDefault: false },
  { id: "rsync", label: "rsync", icon: "network", byDefault: false },
  { id: "s3", label: "S3", icon: "network", byDefault: false },
];

export async function load() {
  // the folders worth suggesting come from the summary, which not everybody may see
  const [samba, summary, accounts, sftp, services] = await Promise.all([api.samba(), api.summary().catch(() => null), api.accounts().catch(() => null), api.sftp().catch(() => null), api.services().catch(() => null)]);
  samba.status.sftp_installed = Boolean(sftp && sftp.installed);
  samba.status.dlna_installed = Boolean(services && services.some((s) => s.id === "dlna" && s.installed));
  samba.status.ftp_ready = !samba.ftp.problem;
  samba.status.rsync_installed = Boolean(services && services.some((s) => s.id === "rsync" && s.installed && s.enabled));
  samba.status.s3_on = Boolean(samba.s3_port);
  samba.status.nfs_installed = Boolean(services && services.some((s) => s.id === "nfs" && s.installed));
  return { samba, summary, accounts };
}

/** Folders worth suggesting: what is mounted, except what carries the system or Feroxd (the server refuses those). */
function suggestions(summary) {
  const found = new Set();
  if (!summary) return [];
  for (const disk of summary.disks) {
    if (!isSystem(disk)) disk.mounted_at.forEach((m) => found.add(m));
    for (const p of disk.partitions) if (!isSystem(p)) p.mounted_at.forEach((m) => found.add(m));
  }
  return [...found].filter((m) => m !== "/").sort();
}

/** Is this service there and ready on the machine? */
function serviceReady(status, id) {
  if (id === "smb") return status.installed && status.include_enabled && (status.support === "full" || status.support === "cautious");
  if (id === "sftp") return status.sftp_installed;
  // served by Feroxd itself
  if (id === "webdav") return true;
  if (id === "ftp") return status.ftp_ready;
  if (id === "nfs") return status.nfs_installed;
  if (id === "dlna") return status.dlna_installed;
  if (id === "rsync") return status.rsync_installed;
  if (id === "s3") return status.s3_on;
  return false;
}

function serviceIcons(share, status) {
  return h(
    "span",
    { class: "svc-icons" },
    SERVICES.filter((s) => share.services.includes(s.id)).map((s) => {
      const ready = serviceReady(status, s.id);
      return h("span", { class: `svc ${ready ? "" : "off"}`, title: ready ? s.label : t("shares.svc_off", { service: s.label }) }, icon(s.icon), s.label);
    }),
  );
}

function quotaCell(share, used) {
  if (!share.quota) return h("span", { class: "muted" }, "–");
  const full = used !== undefined && used >= share.quota;
  return h("span", { class: full ? "state warn" : "" }, used === undefined ? fmt.size(share.quota) : `${fmt.size(used)} / ${fmt.size(share.quota)}`);
}

function accessCell(share) {
  const entries = Object.entries(share.access);
  if (!entries.length) return h("span", { class: "muted" }, t("shares.nobody"));
  return h(
    "span",
    { class: "tags small" },
    entries.map(([who, right]) =>
      h("span", { class: `tag ${who === "*" ? "everyone" : who.startsWith("@") ? "group" : "user"}` }, h("span", { class: "tag-name" }, who === "*" ? t("access.everyone") : who), h("span", { class: `tag-right ${right}` }, t(`access.${right}.short`))),
    ),
  );
}

function folderCell(share, prepared) {
  return h(
    "span",
    {},
    h("code", {}, share.path),
    " ",
    prepared ? h("span", { class: "state free", title: t("shares.prepared_help") }, icon("check"), t("shares.folder_ready")) : h("span", { class: "state warn", title: t("shares.unprepared_help") }, icon("warn"), t("shares.folder_unprepared")),
  );
}

/** Opens the window of a share; the volumes are asked first (an account that cannot see them types the folder). */
async function openShare(data, share, reload) {
  let volumes = [];
  try {
    volumes = (await api.volumes()).filter((v) => v.mounted);
  } catch {
    // no right to see the volumes: the folder is typed by hand
  }
  shareDialog(data, share, reload, volumes);
}

/** The window to add or change a share. `share` is null for a new one. */
function shareDialog(data, share, reload, volumes = []) {
  const status = data.samba.status;
  const cautious = status.support === "cautious";
  const isNew = !share;
  const name = h("input", { id: "f-name", type: "text", maxlength: "80", autocomplete: "off", required: true, "aria-describedby": "f-name-help" });
  const path = h("input", { id: "f-path", type: "text", list: "f-path-list", autocomplete: "off", required: true, placeholder: "/srv/volumes/data/photos", "aria-describedby": "f-path-help" });
  // a share lives in a folder of a volume, of which only the name is asked; the manual mode types the whole path
  const MANUAL = "";
  const volume = h("select", { id: "f-volume" }, [...volumes.map((v) => h("option", { value: v.name }, v.name)), h("option", { value: MANUAL }, t("shares.f.manual"))]);
  const home = share && volumes.find((v) => share.path.startsWith(`${v.mount_point}/`) && !share.path.slice(v.mount_point.length + 1).includes("/"));
  const leaf = home ? share.path.slice(home.mount_point.length + 1) : "";
  const folder = h("input", { id: "f-folder", type: "text", maxlength: "80", autocomplete: "off", spellcheck: "false" });
  const prefix = h("code", {});
  const nfsMoved = h("p", { class: "help", hidden: true }, t("shares.f.folder_nfs"));
  // the folder takes the name of the share as long as the two were the same and the folder was not typed
  let linked = !share || leaf === share.name;
  folder.value = leaf;
  const manual = () => (isNew ? volume.value === MANUAL : !home);
  let folderRow = null;
  let pathRow = null;
  const showFolder = () => {
    if (linked) folder.value = name.value.trim();
    const v = isNew ? volumes.find((x) => x.name === volume.value) : home;
    prefix.textContent = v ? `${v.mount_point}/` : "";
    if (folderRow) folderRow.hidden = manual();
    if (pathRow) pathRow.hidden = !manual();
    folder.required = !manual();
    path.required = manual();
    nfsMoved.hidden = isNew || manual() || folder.value.trim() === leaf || !share.services.includes("nfs");
  };
  folder.addEventListener("input", () => {
    linked = false;
    showFolder();
  });
  const list = h("datalist", { id: "f-path-list" }, suggestions(data.summary).map((m) => h("option", { value: m })));
  // the size: a number and its unit (empty: only the room of the volume limits the share)
  const UNITS = [["MiB", 2 ** 20], ["GiB", 2 ** 30], ["TiB", 2 ** 40]];
  const quota = h("input", { id: "f-quota", type: "number", min: "0", step: "any", class: "num-input", placeholder: t("shares.f.no_limit"), autocomplete: "off" });
  const quotaUnit = h("select", { id: "f-quota-unit", "aria-label": t("shares.f.quota") }, UNITS.map(([name]) => h("option", { value: name }, name)));
  quotaUnit.value = "GiB";
  if (share && share.quota) {
    const [name, factor] = [...UNITS].reverse().find(([, f]) => share.quota >= f) || UNITS[0];
    quotaUnit.value = name;
    quota.value = String(Math.round((share.quota / factor) * 100) / 100);
  }
  const quotaBytes = () => {
    const n = Number(quota.value);
    if (!quota.value.trim() || !(n > 0)) return null;
    return Math.round(n * UNITS.find(([name]) => name === quotaUnit.value)[1]);
  };
  const description = h("input", { id: "f-description", type: "text", maxlength: "200", autocomplete: "off" });
  if (share) {
    name.value = share.name;
    path.value = share.path;
    description.value = share.description || "";
  }
  volume.addEventListener("change", showFolder);
  name.addEventListener("input", showFolder);
  const access = accessTags(data.accounts, share ? share.access : {}, { id: "f-access" });
  const services = SERVICES.map((s) => {
    const box = checkbox(`f-svc-${s.id}`, s.label, share ? share.services.includes(s.id) : s.byDefault);
    const ready = serviceReady(status, s.id);
    if (!ready) box.row.querySelector(".fcontrol").append(h("p", { class: "help" }, t("shares.svc_not_ready", { service: s.label })));
    return { ...s, box };
  });
  const guest = checkbox("f-guest", t("shares.f.guest"), share ? share.guest : false);
  guest.row.querySelector(".fcontrol").append(h("p", { class: "help" }, t("shares.f.guest_help")));
  const recycle = checkbox("f-recycle", t("shares.f.recycle"), share ? share.recycle !== false : true);
  const encrypt = checkbox("f-encrypt", t("shares.f.smb_encrypt"), share ? share.smb_encrypt !== false : true);
  const timeMachine = checkbox("f-time-machine", t("shares.f.time_machine"), share ? share.time_machine === true : false);
  // a guest has no key to encrypt with
  const fitEncrypt = () => {
    encrypt.input.disabled = guest.input.checked;
    encrypt.row.title = guest.input.checked ? t("shares.f.smb_encrypt_guest") : "";
  };
  guest.input.addEventListener("change", fitEncrypt);
  fitEncrypt();
  const prepare = isNew ? checkbox("f-prepare", t("shares.f.prepare"), true) : null;
  // rsync: what is typed after the files to copy
  const rsyncAddress = h("code", {});
  const showRsync = () => (rsyncAddress.textContent = `${t("shares.f.rsync_user")}@${location.hostname}::${name.value.trim() || "…"}/`);
  name.addEventListener("input", showRsync);
  showRsync();
  const rsyncPart = h("div", {}, h("h4", { class: "form-h" }, "rsync"), field("f-rsync-address", t("shares.f.rsync_address"), rsyncAddress));
  const rsyncBox = services.find((s) => s.id === "rsync").box.input;
  const fitRsync = () => (rsyncPart.hidden = !rsyncBox.checked);
  rsyncBox.addEventListener("change", fitRsync);
  fitRsync();
  // WebDAV: the address of the drive, and what it needs to work from Windows
  const davAddress = h("code", {});
  const davPort = h("input", { id: "f-dav-port", type: "number", min: "1", max: "65535", step: "1", class: "num-input", placeholder: "/dav/", autocomplete: "off" });
  if (share && share.webdav_port) davPort.value = String(share.webdav_port);
  const showDav = () => {
    const port = davPort.value.trim();
    davAddress.textContent = port
      ? `${data.samba.webdav_tls ? "https" : "http"}://${location.hostname}:${port}/`
      : `${location.origin}/dav/${name.value.trim() || "…"}/`;
  };
  name.addEventListener("input", showDav);
  davPort.addEventListener("input", showDav);
  showDav();
  const webdavPart = h(
    "div",
    {},
    h("h4", { class: "form-h" }, "WebDAV"),
    field("f-dav-port", t("shares.f.dav_port"), davPort),
    field("f-dav-address", t("shares.f.dav_address"), davAddress),
    notice("warn", t("shares.f.dav_warn_title"), h("p", {}, t("shares.f.dav_warn"))),
  );
  const davBox = services.find((s) => s.id === "webdav").box.input;
  const fitDav = () => (webdavPart.hidden = !davBox.checked);
  davBox.addEventListener("change", fitDav);
  fitDav();
  // FTP: its address, and what is missing for it to be served
  const ftpAddress = h("code", {});
  const showFtp = () => {
    const port = data.samba.ftp.port === 21 ? "" : `:${data.samba.ftp.port}`;
    ftpAddress.textContent = `ftp://${location.hostname}${port}/${name.value.trim() || "…"}/`;
  };
  name.addEventListener("input", showFtp);
  showFtp();
  const ftpPart = h(
    "div",
    {},
    h("h4", { class: "form-h" }, "FTP"),
    field("f-ftp-address", t("shares.f.ftp_address"), ftpAddress),
    data.samba.ftp.problem ? notice("warn", t("shares.f.ftp_off_title"), h("p", {}, t("shares.f.ftp_off"))) : null,
  );
  const ftpBox = services.find((s) => s.id === "ftp").box.input;
  const fitFtp = () => (ftpPart.hidden = !ftpBox.checked);
  ftpBox.addEventListener("change", fitFtp);
  fitFtp();
  // S3: the address of the service, and the name of the bucket (as the server makes it from the name of the share)
  const s3Bucket = h("code", {});
  const showBucket = () => (s3Bucket.textContent = name.value.trim().toLowerCase().replace(/[^a-z0-9.]/gu, "-") || "…");
  name.addEventListener("input", showBucket);
  showBucket();
  const s3Part = h(
    "div",
    {},
    h("h4", { class: "form-h" }, "S3"),
    data.samba.s3_port ? field("f-s3-address", t("s3keys.address"), h("code", {}, `${data.samba.webdav_tls ? "https" : "http"}://${location.hostname}:${data.samba.s3_port}`)) : null,
    field("f-s3-bucket", t("shares.f.s3_bucket"), s3Bucket),
  );
  const s3Box = services.find((s) => s.id === "s3").box.input;
  const fitS3 = () => (s3Part.hidden = !s3Box.checked);
  s3Box.addEventListener("change", fitS3);
  fitS3();
  // NFS: one computer a line, HOST=r or HOST=rw (rw when nothing is said)
  const nfsClients = h("textarea", { id: "f-nfs-clients", rows: "3", spellcheck: "false", placeholder: "192.168.1.0/24=rw" });
  nfsClients.value = Object.entries((share && share.nfs_clients) || {})
    .map(([who, right]) => `${who}=${right}`)
    .join("\n");
  const nfsSquash = h(
    "select",
    { id: "f-nfs-squash" },
    ["root", "none", "all"].map((v) => h("option", { value: v }, t(`shares.f.nfs_squash_${v}`))),
  );
  nfsSquash.value = (share && share.nfs_squash) || "root";
  const nfsValue = () => {
    const out = {};
    for (const line of nfsClients.value.split("\n").map((l) => l.trim()).filter(Boolean)) {
      const at = line.lastIndexOf("=");
      const right = at > 0 ? line.slice(at + 1).trim() : "rw";
      out[(at > 0 ? line.slice(0, at) : line).trim()] = right === "r" ? "r" : "rw";
    }
    return out;
  };
  const nfsPart = h(
    "div",
    {},
    h("h4", { class: "form-h" }, "NFS"),
    field("f-nfs-clients", t("shares.f.nfs_clients"), nfsClients),
    field("f-nfs-squash", t("shares.f.nfs_squash"), nfsSquash),
  );
  const nfsBox = services.find((s) => s.id === "nfs").box.input;
  const fitNfs = () => (nfsPart.hidden = !nfsBox.checked);
  nfsBox.addEventListener("change", fitNfs);
  fitNfs();
  const confirm = cautious ? checkbox("f-confirm", t("shares.f.confirm"), false) : null;

  folderRow = field("f-folder", t("shares.f.folder"), h("span", {}, prefix, " ", folder, nfsMoved));
  pathRow = field("f-path", t("shares.f.path"), h("span", {}, path, list));
  showFolder();

  const body = h(
    "form",
    { onsubmit: (e) => e.preventDefault() },
    h("h4", { class: "form-h" }, t("shares.f.common")),
    field("f-name", t("shares.f.name"), name, t("shares.f.name_help")),
    isNew && volumes.length ? field("f-volume", t("shares.f.volume"), volume) : null,
    folderRow,
    pathRow,
    field("f-quota", t("shares.f.quota"), h("span", {}, quota, " ", quotaUnit)),
    field("f-description", t("shares.f.description"), description),
    field("f-access", t("shares.f.access"), access.node, t("shares.f.access_help")),
    prepare ? prepare.row : null,
    h("h4", { class: "form-h" }, t("shares.f.services")),
    ...services.map((s) => s.box.row),
    h("h4", { class: "form-h" }, "SMB"),
    guest.row,
    encrypt.row,
    recycle.row,
    timeMachine.row,
    confirm ? confirm.row : null,
    webdavPart,
    ftpPart,
    nfsPart,
    rsyncPart,
    s3Part,
  );

  openDialog({
    title: isNew ? t("shares.add") : t("shares.edit_title", { name: share.name }),
    body,
    actions: [
      {
        label: isNew ? t("shares.create") : t("shares.save"),
        kind: "primary",
        run: async () => {
          const value = {
            name: name.value.trim(),
            path: manual() ? path.value.trim() : isNew ? "" : share.path,
            volume: isNew && !manual() ? volume.value : null,
            folder: manual() ? null : folder.value.trim(),
            description: description.value.trim(),
            services: services.filter((s) => s.box.input.checked).map((s) => s.id),
            guest: guest.input.checked,
            recycle: recycle.input.checked,
            smb_encrypt: encrypt.input.checked,
            time_machine: timeMachine.input.checked,
            nfs_clients: nfsValue(),
            nfs_squash: nfsSquash.value,
            webdav_port: davPort.value.trim() ? Number(davPort.value) : null,
            enabled: share ? share.enabled !== false : true,
            quota: quotaBytes(),
            access: access.value(),
            confirm: confirm ? confirm.input.checked : false,
          };
          const answer = isNew ? await api.addShare(value) : await api.updateShare(share.name, value);
          selectedName = value.name;
          if (answer && answer.warning) toast(answer.warning, "error");
          else toast(t(isNew ? "shares.created" : "shares.saved", { name: value.name }));
          if (prepare && prepare.input.checked) {
            await api.prepareShare(value.name);
            toast(t("shares.preparing"));
          }
          reload();
        },
      },
    ],
  });
}

/** Closes a share (nothing serves it, everything is kept) or serves it again. */
function toggleDialog(share, cautious, reload) {
  const turnOn = share.enabled === false;
  const apply = async (confirm) => {
    await api.setShareEnabled(share.name, turnOn, confirm);
    selectedName = share.name;
    toast(t(turnOn ? "shares.enabled_done" : "shares.disabled_done", { name: share.name }));
    reload();
  };
  if (!cautious) {
    apply(false).catch((e) => toast(e.message, "error"));
    return;
  }
  const confirm = checkbox("t-confirm", t("shares.f.confirm"), false);
  openDialog({
    title: t(turnOn ? "shares.enable_title" : "shares.disable_title", { name: share.name }),
    body: h("div", {}, confirm.row),
    actions: [{ label: t(turnOn ? "shares.enable" : "shares.disable"), kind: "primary", run: () => apply(confirm.input.checked) }],
  });
}

function removeDialog(share, cautious, reload) {
  const confirm = cautious ? checkbox("r-confirm", t("shares.f.confirm"), false) : null;
  openDialog({
    title: t("shares.remove_title", { name: share.name }),
    body: h("div", {}, h("p", {}, t("shares.remove_text", { path: share.path })), confirm ? confirm.row : null),
    actions: [
      {
        label: t("app.remove"),
        kind: "danger",
        run: async () => {
          await api.removeShare(share.name, confirm ? confirm.input.checked : false);
          selectedName = null;
          toast(t("shares.removed", { name: share.name }));
          reload();
        },
      },
    ],
  });
}

function prepareFolderDialog(share, reload) {
  openDialog({
    title: t("shares.prepare_folder_title", { name: share.name }),
    body: notice("warn", "", t("shares.prepare_folder_text", { path: share.path })),
    actions: [
      {
        label: t("shares.prepare_folder"),
        kind: "primary",
        run: async () => {
          await api.prepareShare(share.name);
          toast(t("shares.preparing"));
          setTimeout(reload, 1500);
        },
      },
    ],
  });
}

function sambaNotice(status, reload) {
  if (!status.installed) return notice("warn", "", t("shares.not_installed"));
  if (status.support !== "full" && status.support !== "cautious") return notice("error", "", t("shares.support", { explanation: status.explanation }));
  if (status.include_enabled) return status.support === "cautious" ? notice("warn", "", t("shares.support", { explanation: status.explanation })) : null;
  const cautious = status.support === "cautious";
  const confirm = cautious ? checkbox("e-confirm", t("shares.f.confirm"), false) : null;
  const run = button(t("shares.prepare"), { kind: "primary" });
  run.addEventListener("click", async () => {
    run.disabled = true;
    try {
      await api.enableSamba(confirm ? confirm.input.checked : false);
      toast(t("shares.prepared"));
      reload();
    } catch (e) {
      toast(e.message, "error");
      run.disabled = false;
    }
  });
  return notice("warn", t("shares.prepare_title"), h("p", {}, t("shares.prepare_text", { file: status.include_file, config: status.config_file })), confirm ? confirm.row : null, h("p", {}, run));
}

export function render(data, { reload }) {
  const { samba } = data;
  const status = samba.status;
  const prepared = new Set(samba.prepared || []);
  const root = h("div", { class: "page" });
  const manage = can("shares.manage");
  const shares = samba.shares || [];
  if (!shares.some((s) => s.name === selectedName)) selectedName = null;
  const selected = shares.find((s) => s.name === selectedName) || null;
  const cautious = status.support === "cautious";
  const flash = flashName;
  flashName = null;

  const add = button(t("app.add"), { iconName: "plus", disabled: !manage, onClick: () => openShare(data, null, reload) });
  const edit = button(t("shares.edit"), { iconName: "gear", disabled: !(manage && selected), onClick: () => openShare(data, selected, reload) });
  const prep = button(t("shares.prepare_folder"), { iconName: "folder", disabled: !(manage && selected && !prepared.has(selected.name)), onClick: () => prepareFolderDialog(selected, reload) });
  const toggle = button(selected && selected.enabled === false ? t("shares.enable") : t("shares.disable"), { iconName: selected && selected.enabled === false ? "check" : "lock", disabled: !(manage && selected), onClick: () => toggleDialog(selected, cautious, reload) });
  const remove = button(t("app.remove"), { iconName: "trash", disabled: !(manage && selected), onClick: () => removeDialog(selected, cautious, reload) });
  root.append(pageBar(t("shares.title"), add, edit, toggle, prep, remove, button(t("app.reload"), { iconName: "refresh", onClick: reload })));

  const warning = sambaNotice(status, reload);
  if (warning) root.append(warning);

  root.append(
    grid(
      [
        { title: t("shares.name"), cell: (s) => h("span", { class: "strong" }, icon("folder"), s.name, s.enabled === false ? h("span", { class: "state off", title: t("shares.disabled_help") }, icon("lock"), t("shares.disabled")) : null) },
        { title: t("shares.services"), cell: (s) => serviceIcons(s, status) },
        { title: t("shares.folder"), cell: (s) => folderCell(s, prepared.has(s.name)) },
        { title: t("shares.quota"), cell: (s) => quotaCell(s, (samba.quota_used || {})[s.name]) },
        { title: t("shares.access"), cell: accessCell },
        { title: t("shares.f.description"), cell: (s) => s.description || "" },
      ],
      shares,
      {
        empty: t("shares.none"),
        label: t("shares.title"),
        onSelect: (s) => {
          selectedName = s.name;
          reload();
        },
        isSelected: (s) => s.name === selectedName,
        rowClass: (s) => (s.name === flash ? "flash" : ""),
        menu: (s) => [
          { label: t("shares.edit"), iconName: "gear", disabled: !manage, reason: t("app.not_allowed"), onClick: () => openShare(data, s, reload) },
          { label: s.enabled === false ? t("shares.enable") : t("shares.disable"), iconName: s.enabled === false ? "check" : "lock", disabled: !manage, reason: t("app.not_allowed"), onClick: () => toggleDialog(s, cautious, reload) },
          { label: t("shares.open_files"), iconName: "folder", disabled: s.enabled === false, reason: t("shares.disabled"), onClick: () => (location.hash = `#/files/${encodeURIComponent(s.name)}`) },
          { label: t("shares.prepare_folder"), iconName: "folder", disabled: !manage || prepared.has(s.name), reason: manage ? t("shares.prepared_already") : t("app.not_allowed"), onClick: () => prepareFolderDialog(s, reload) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage, reason: t("app.not_allowed"), onClick: () => removeDialog(s, cautious, reload) },
        ],
        emptyMenu: () => [
          { label: t("app.add"), iconName: "plus", disabled: !manage, reason: t("app.not_allowed"), onClick: () => openShare(data, null, reload) },
          { label: t("app.reload"), iconName: "refresh", onClick: reload },
        ],
      },
    ),
  );
  if (flash) requestAnimationFrame(() => root.querySelector("tr.flash")?.scrollIntoView({ block: "nearest" }));

  if (samba.error) root.append(notice("error", "", t("shares.unreadable", { error: samba.error })));
  const foreign = samba.foreign || [];
  if (foreign.length) {
    root.append(
      panel(
        t("shares.foreign"),
        grid(
          [
            { title: t("shares.name"), cell: (s) => h("span", { class: "strong" }, icon("lock"), s.name) },
            { title: t("shares.folder"), cell: (s) => h("code", {}, s.path) },
            { title: t("shares.f.description"), cell: (s) => s.comment || "" },
          ],
          foreign,
          {},
        ),
      ),
    );
  }
  return root;
}
