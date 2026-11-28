// What the person logged in may do. The server checks every request; this only decides what the interface shows.

let me = { user: "", admin: false, permissions: [], hostname: null, password_min_length: 5, password_max_length: 128 };
let catalog = [];

export function setMe(newMe, newCatalog) {
  me = newMe;
  catalog = newCatalog;
}

/** The numbers to put in the texts about the length of a password. */
export function passwordLimits() {
  return { min: me.password_min_length, max: me.password_max_length };
}

export function whoAmI() {
  return me;
}

export function permissionCatalog() {
  return catalog;
}

/** Does the person hold `needed`? The star is everything, `group.*` a whole group, and managing includes seeing. */
export function can(needed) {
  return me.permissions.some((granted) => {
    if (granted === "*" || granted === needed) return true;
    if (granted.endsWith(".*")) return needed.startsWith(granted.slice(0, -1));
    const known = catalog.find((p) => p.id === granted);
    return Boolean(known && known.includes.includes(needed));
  });
}

export function canAny(list) {
  return list.some(can);
}
