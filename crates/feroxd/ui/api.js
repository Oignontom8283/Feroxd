// Talking to the Feroxd API.

import { t } from "./i18n.js";

export class ApiError extends Error {
  constructor(status, message, retryAfter = null) {
    super(message);
    this.status = status;
    this.retryAfter = retryAfter;
  }
}

async function request(method, url, body) {
  let response;
  try {
    response = await fetch(url, {
      method,
      credentials: "same-origin",
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, t("err.network"));
  }
  let data = null;
  try {
    data = await response.json();
  } catch {
    // an answer without JSON: the status alone tells what happened
  }
  if (!response.ok) {
    const retry = Number(response.headers.get("retry-after")) || null;
    const error = new ApiError(response.status, (data && data.error) || t("err.generic"), retry);
    if (response.status === 401 && url !== "/api/login") {
      document.dispatchEvent(new CustomEvent("feroxd:unauthorized"));
    }
    throw error;
  }
  return data;
}

/** Sends a file as the body of a PUT, streamed by the browser, telling how far it got (0 to 1). */
function upload(url, data, onProgress) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("PUT", url);
    xhr.withCredentials = true;
    xhr.setRequestHeader("content-type", "application/octet-stream");
    if (onProgress) xhr.upload.addEventListener("progress", (e) => e.lengthComputable && onProgress(e.loaded / e.total));
    xhr.addEventListener("error", () => reject(new ApiError(0, t("err.network"))));
    xhr.addEventListener("load", () => {
      let body = null;
      try {
        body = JSON.parse(xhr.responseText);
      } catch {
        // no JSON: the status says enough
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(body);
      else {
        if (xhr.status === 401) document.dispatchEvent(new CustomEvent("feroxd:unauthorized"));
        reject(new ApiError(xhr.status, (body && body.error) || t("err.generic")));
      }
    });
    xhr.send(data);
  });
}

let follower = null;
/** Who shows an operation of the server that goes on after its request: given {task, title}, resolves at its end. */
export function setTaskFollower(follow) {
  follower = follow;
}

export const api = {
  health: () => request("GET", "/api/health"),
  login: (username, password, code = "") => request("POST", "/api/login", { username, password, code }),
  makeLink: (name, body) => request("POST", `/api/users/${encodeURIComponent(name)}/link`, body),
  linkLook: (token) => request("GET", `/api/link/${encodeURIComponent(token)}`),
  linkRedeem: (token, password) => request("POST", "/api/link/redeem", { token, password }),
  random: (bytes) => request("GET", `/api/random?bytes=${bytes}`),
  s3Keys: () => request("GET", "/api/me/s3-keys"),
  s3KeyMake: (label) => request("POST", "/api/me/s3-keys", { label }),
  s3KeyRevoke: (id) => request("DELETE", `/api/me/s3-keys/${encodeURIComponent(id)}`),
  appKeys: () => request("GET", "/api/me/keys"),
  appKeyMake: (label) => request("POST", "/api/me/keys", { label }),
  appKeyRevoke: (id) => request("DELETE", `/api/me/keys/${encodeURIComponent(id)}`),
  rsyncKey: () => request("GET", "/api/me/rsync-key"),
  rsyncKeyMake: () => request("POST", "/api/me/rsync-key", {}),
  rsyncKeyRevoke: () => request("DELETE", "/api/me/rsync-key"),
  totpStatus: () => request("GET", "/api/me/totp"),
  totpBegin: () => request("POST", "/api/me/totp/begin", {}),
  totpConfirm: (code) => request("POST", "/api/me/totp/confirm", { code }),
  totpDisable: (password) => request("POST", "/api/me/totp/disable", { password }),
  totpRecovery: (password) => request("POST", "/api/me/totp/recovery", { password }),
  me: () => request("GET", "/api/me"),
  permissions: () => request("GET", "/api/permissions"),
  changeOwnPassword: (current, password) => request("POST", "/api/me/password", { current, password }),
  setUserRequirements: (name, requirements) => request("PUT", `/api/users/${encodeURIComponent(name)}/requirements`, requirements),
  setUserPermissions: (name, permissions) => request("PUT", `/api/users/${encodeURIComponent(name)}/permissions`, { permissions }),
  logout: () => request("POST", "/api/logout"),
  summary: () => request("GET", "/api/summary"),
  journal: (limit = 200) => request("GET", `/api/journal?limit=${limit}`),
  journalInfo: () => request("GET", "/api/journal/info"),
  tasks: () => request("GET", "/api/tasks"),
  settings: () => request("GET", "/api/settings"),
  changeSettings: (changes) => request("PUT", "/api/settings", changes),
  metrics: () => request("GET", "/api/metrics"),
  home: () => request("GET", "/api/me/home"),
  setHome: (widgets) => request("PUT", "/api/me/home", { widgets }),
  updates: () => request("GET", "/api/updates"),
  runUpdate: () => request("POST", "/api/updates/run"),
  removeAdmin: (confirmations) => request("DELETE", "/api/admin", { confirmations }),
  names: () => request("GET", "/api/names"),
  setName: (id, name) => request("PUT", "/api/names", { id, name }),
  files: (share, path) => request("GET", `/api/files/${encodeURIComponent(share)}?path=${encodeURIComponent(path)}`),
  makeDir: (share, path) => request("POST", `/api/files/${encodeURIComponent(share)}/mkdir`, { path }),
  renameFile: (share, from, to) => request("POST", `/api/files/${encodeURIComponent(share)}/rename`, { from, to }),
  deleteFiles: (share, paths, forever = false) => request("POST", `/api/files/${encodeURIComponent(share)}/delete`, { paths, forever }),
  restoreFiles: (share, paths) => request("POST", `/api/files/${encodeURIComponent(share)}/restore`, { paths }),
  compress: (share, body) => request("POST", `/api/files/${encodeURIComponent(share)}/compress`, body),
  extract: (share, body) => request("POST", `/api/files/${encodeURIComponent(share)}/extract`, body),
  archiveTools: () => request("GET", "/api/me/archive-tools"),
  myTask: (id) => request("GET", `/api/me/tasks/${id}`),
  cancelMyTask: (id) => request("POST", `/api/me/tasks/${id}/cancel`),
  search: (share, path, q) => request("GET", `/api/files/${encodeURIComponent(share)}/search?path=${encodeURIComponent(path)}&q=${encodeURIComponent(q)}`),
  sizeOf: (share, path, names = null) => request("GET", `/api/files/${encodeURIComponent(share)}/size?path=${encodeURIComponent(path)}${names ? `&names=${encodeURIComponent(JSON.stringify(names))}` : ""}`),
  binInfo: (share) => request("GET", `/api/files/${encodeURIComponent(share)}/bin`),
  emptyBin: (share) => request("DELETE", `/api/files/${encodeURIComponent(share)}/bin`),
  pasteFiles: async (share, body) => {
    const answer = await request("POST", `/api/files/${encodeURIComponent(share)}/paste`, body);
    if (answer && answer.task !== undefined && follower) await follower(answer);
    return answer;
  },
  versions: (share, path) => request("GET", `/api/files/${encodeURIComponent(share)}/versions?path=${encodeURIComponent(path)}`),
  versionFolder: (share, id, path) => request("GET", `/api/files/${encodeURIComponent(share)}/versions/${encodeURIComponent(id)}/list?path=${encodeURIComponent(path)}`),
  versionUrl: (share, id, path, inline = false) => `/api/files/${encodeURIComponent(share)}/versions/${encodeURIComponent(id)}/raw?path=${encodeURIComponent(path)}${inline ? "&inline=true" : ""}`,
  /** `ended`: a promise of its end, when it goes on after the answer. */
  restoreVersion: async (share, id, path, beside) => {
    const answer = await request("POST", `/api/files/${encodeURIComponent(share)}/versions/${encodeURIComponent(id)}/restore`, { path, beside });
    return answer.task !== undefined && follower ? { ...answer, ended: follower(answer) } : answer;
  },
  myTasks: () => request("GET", "/api/me/tasks"),
  operations: () => request("GET", "/api/operations"),
  cancelOperations: (filter) => request("POST", "/api/operations/cancel", filter),
  uploadFile: (share, path, data, replace = false, onProgress = null) => upload(`/api/files/${encodeURIComponent(share)}/upload?path=${encodeURIComponent(path)}&replace=${replace}`, data, onProgress),
  explorerPrefs: () => request("GET", "/api/me/explorer"),
  setExplorerPrefs: (prefs) => request("PUT", "/api/me/explorer", prefs),
  myShares: () => request("GET", "/api/me/shares"),
  services: () => request("GET", "/api/services"),
  serviceAct: (id, action) => request("POST", `/api/services/${encodeURIComponent(id)}/${action}`),
  powerAbilities: () => request("GET", "/api/power"),
  power: (action) => request("POST", "/api/power", { action }),
  restartFeroxd: () => request("POST", "/api/restart"),
  diskSmart: (name) => request("GET", `/api/disks/${encodeURIComponent(name)}/smart`),
  diskSmartTest: (name, kind) => request("POST", `/api/disks/${encodeURIComponent(name)}/smart/test`, { kind }),
  testNotify: () => request("POST", "/api/notify/test"),
  backups: () => request("GET", "/api/backups"),
  saveBackup: (job) => request("POST", "/api/backups", job),
  removeBackup: (name) => request("DELETE", `/api/backups/${encodeURIComponent(name)}`),
  runBackup: (name) => request("POST", `/api/backups/${encodeURIComponent(name)}/run`),
  iscsi: () => request("GET", "/api/iscsi"),
  createIscsi: (body) => request("POST", "/api/iscsi", body),
  changeIscsi: (name, body) => request("POST", `/api/iscsi/${encodeURIComponent(name)}`, body),
  renewIscsiSecret: (name) => request("POST", `/api/iscsi/${encodeURIComponent(name)}/secret`),
  removeIscsi: (name, deleteImage) => request("DELETE", `/api/iscsi/${encodeURIComponent(name)}?delete_image=${deleteImage}`),
  backupSnapshots: (name) => request("GET", `/api/backups/${encodeURIComponent(name)}/snapshots`),
  schedule: () => request("GET", "/api/schedule"),
  saveScheduled: (task) => request("POST", "/api/schedule", task),
  removeScheduled: (name) => request("DELETE", `/api/schedule/${encodeURIComponent(name)}`),
  runScheduled: (name) => request("POST", `/api/schedule/${encodeURIComponent(name)}/run`),
  devices: () => request("GET", "/api/network/devices"),
  device: (id) => request("GET", `/api/network/devices/${encodeURIComponent(id)}`),
  addDevice: (body) => request("POST", "/api/network/devices", body),
  changeDevice: (id, body) => request("PUT", `/api/network/devices/${encodeURIComponent(id)}`, body),
  forgetDevice: (id) => request("DELETE", `/api/network/devices/${encodeURIComponent(id)}`),
  scanDevices: () => request("POST", "/api/network/scan"),
  acceptDevices: () => request("POST", "/api/network/accept"),
  wakeDevice: (id) => request("POST", `/api/network/devices/${encodeURIComponent(id)}/wake`),
  pingDevice: (id, count = 4) => request("POST", `/api/network/devices/${encodeURIComponent(id)}/ping`, { count }),
  devicePorts: (id, ports, confirm = false) => request("POST", `/api/network/devices/${encodeURIComponent(id)}/ports`, { ports, confirm }),
  traceDevice: (id) => request("POST", `/api/network/devices/${encodeURIComponent(id)}/trace`),
  openTerminal: (body) => request("POST", "/api/terminal", body),
  closeTerminal: (id) => request("DELETE", `/api/terminal/${id}`),
  sshKeyNames: () => request("GET", "/api/terminal/ssh-keys"),
  ups: () => request("GET", "/api/ups"),
  detectUps: () => request("GET", "/api/ups/detect"),
  saveUps: (settings, newClient) => request("PUT", `/api/ups?new_client=${newClient}`, settings),
  forgetUps: () => request("DELETE", "/api/ups"),
  testUps: () => request("POST", "/api/ups/test"),
  clock: () => request("GET", "/api/time"),
  clockZones: () => request("GET", "/api/time/zones"),
  setClock: (change) => request("PUT", "/api/time", change),
  snmp: () => request("GET", "/api/snmp"),
  saveSnmp: (body) => request("PUT", "/api/snmp", body),
  disableSnmp: () => request("DELETE", "/api/snmp"),
  addSnmpUser: (name) => request("POST", "/api/snmp/users", { name }),
  removeSnmpUser: (name) => request("DELETE", `/api/snmp/users/${encodeURIComponent(name)}`),
  wol: () => request("GET", "/api/wol"),
  setWol: (card, enabled) => request("PUT", "/api/wol", { card, enabled }),
  restoreConfiguration: (copy) => request("POST", "/api/settings/restore", copy),
  firewall: () => request("GET", "/api/firewall"),
  firewallText: () => request("GET", "/api/firewall/text"),
  setFirewall: (settings) => request("PUT", "/api/firewall/settings", settings),
  saveFirewallRule: (rule) => request("POST", "/api/firewall/rules", rule),
  removeFirewallRule: (id) => request("DELETE", `/api/firewall/rules/${id}`),
  moveFirewallRule: (id, up) => request("POST", `/api/firewall/rules/${id}/move`, { up }),
  applyFirewall: () => request("POST", "/api/firewall/apply"),
  confirmFirewall: (id) => request("POST", "/api/firewall/confirm", { id }),
  revertFirewall: () => request("POST", "/api/firewall/revert"),
  stopFirewall: () => request("POST", "/api/firewall/off"),
  unbanAddress: (ip) => request("DELETE", `/api/firewall/banned/${encodeURIComponent(ip)}`),
  vpn: () => request("GET", "/api/vpn"),
  setVpn: (settings) => request("PUT", "/api/vpn/settings", settings),
  addVpnPeer: (peer) => request("POST", "/api/vpn/peers", peer),
  removeVpnPeer: (name) => request("DELETE", `/api/vpn/peers/${encodeURIComponent(name)}`),
  renewVpnPeer: (name) => request("POST", `/api/vpn/peers/${encodeURIComponent(name)}/renew`),
  enableVpnPeer: (name, enabled) => request("POST", `/api/vpn/peers/${encodeURIComponent(name)}/enabled`, { enabled }),
  vpnPeerConfig: (name) => request("GET", `/api/vpn/peers/${encodeURIComponent(name)}/config`),
  shareLinks: (all) => request("GET", `/api/share-links${all ? "?all=true" : ""}`),
  createShareLink: (body) => request("POST", "/api/share-links", body),
  changeShareLink: (token, body) => request("PUT", `/api/share-links/${encodeURIComponent(token)}`, body),
  removeShareLink: (token) => request("DELETE", `/api/share-links/${encodeURIComponent(token)}`),
  volumes: () => request("GET", "/api/volumes"),
  partitionDisk: (name, partitions, confirm) => request("POST", `/api/disks/${encodeURIComponent(name)}/partition`, { partitions, confirm }),
  formatDevice: (name, label, confirm) => request("POST", `/api/devices/${encodeURIComponent(name)}/format`, { label, confirm }),
  createRaid: (name, level, devices, confirm) => request("POST", "/api/raid", { name, level, devices, confirm }),
  addToRaid: (array, device, confirm) => request("POST", `/api/raid/${encodeURIComponent(array)}/add`, { device, confirm }),
  addPartition: (disk, startSector, sizeMib) => request("POST", `/api/disks/${encodeURIComponent(disk)}/partitions`, { start_sector: startSector, size_mib: sizeMib }),
  deletePartition: (name, confirm) => request("POST", `/api/partitions/${encodeURIComponent(name)}/delete`, { confirm }),
  dissolveRaid: (array, confirm) => request("POST", `/api/raid/${encodeURIComponent(array)}/dissolve`, { confirm }),
  stopRaid: (array) => request("POST", `/api/raid/${encodeURIComponent(array)}/stop`, {}),
  createVolume: (name, device, confirm, keep = false) => request("POST", "/api/volumes", { name, device, confirm, keep }),
  deviceUsage: (name) => request("GET", `/api/devices/${encodeURIComponent(name)}/usage`),
  unmountDevice: (name) => request("POST", `/api/devices/${encodeURIComponent(name)}/unmount`),
  mountVolume: (name) => request("POST", `/api/volumes/${encodeURIComponent(name)}/mount`),
  removeVolume: (name) => request("DELETE", `/api/volumes/${encodeURIComponent(name)}`),
  accounts: () => request("GET", "/api/accounts"),
  addUser: (body) => request("POST", "/api/users", body),
  setUserPassword: (name, password, confirm) =>
    request("POST", `/api/users/${encodeURIComponent(name)}/password`, { password, confirm }),
  removeUser: (name, confirm) => request("DELETE", `/api/users/${encodeURIComponent(name)}?confirm=${confirm ? "true" : "false"}`),
  addGroup: (name, confirm) => request("POST", "/api/groups", { name, confirm }),
  removeGroup: (name, confirm) => request("DELETE", `/api/groups/${encodeURIComponent(name)}?confirm=${confirm ? "true" : "false"}`),
  addMember: (group, user, confirm) =>
    request("PUT", `/api/groups/${encodeURIComponent(group)}/members/${encodeURIComponent(user)}?confirm=${confirm ? "true" : "false"}`),
  removeMember: (group, user, confirm) =>
    request("DELETE", `/api/groups/${encodeURIComponent(group)}/members/${encodeURIComponent(user)}?confirm=${confirm ? "true" : "false"}`),
  updateShare: (name, share) => request("PUT", `/api/shares/${encodeURIComponent(name)}`, share),
  setShareEnabled: (name, enabled, confirm = false) => request("POST", `/api/shares/${encodeURIComponent(name)}/enabled`, { enabled, confirm }),
  prepareShare: (name) => request("POST", `/api/shares/${encodeURIComponent(name)}/prepare`),
  samba: () => request("GET", "/api/samba"),
  setSambaSettings: (body) => request("PUT", "/api/samba/settings", body),
  sftp: () => request("GET", "/api/sftp"),
  resizeStorage: (name, sizeMib) => request("POST", `/api/storage/${encodeURIComponent(name)}/resize`, { size_mib: sizeMib }),
  certs: () => request("GET", "/api/certs"),
  certAuthority: (body) => request("POST", "/api/certs/authority", body),
  certCreate: (body) => request("POST", "/api/certs/certificate", body),
  certImport: (body) => request("POST", "/api/certs/import", body),
  certRenew: (name) => request("POST", `/api/certs/${encodeURIComponent(name)}/renew`),
  certRemove: (name) => request("DELETE", `/api/certs/${encodeURIComponent(name)}`),
  certUse: (name) => request("PUT", "/api/certs/use", { name }),
  rsync: () => request("GET", "/api/rsync"),
  setRsyncSettings: (body) => request("PUT", "/api/rsync/settings", body),
  setSftpSettings: (body) => request("PUT", "/api/sftp/settings", body),
  ownKeys: () => request("GET", "/api/me/ssh-keys"),
  setOwnKeys: (keys) => request("PUT", "/api/me/ssh-keys", { keys }),
  userKeys: (name) => request("GET", `/api/users/${encodeURIComponent(name)}/ssh-keys`),
  setUserKeys: (name, keys) => request("PUT", `/api/users/${encodeURIComponent(name)}/ssh-keys`, { keys }),
  enableSamba: (confirm) => request("POST", `/api/samba/enable?confirm=${confirm ? "true" : "false"}`),
  addShare: (share) => request("POST", "/api/shares", share),
  removeShare: (name, confirm) =>
    request("DELETE", `/api/shares/${encodeURIComponent(name)}?confirm=${confirm ? "true" : "false"}`),
};
