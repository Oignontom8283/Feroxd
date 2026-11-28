// Texts of the interface, in English and French. The language follows the browser; the button in the top bar
// changes it and the choice is remembered in the browser.

const TEXTS = {
  en: {
    "app.connecting": "Connecting…",
    "app.unreachable": "Feroxd cannot be reached.",
    "app.retry": "Retry",
    "app.language": "Language",
    "app.logout": "Log out",
    "app.refresh": "Refresh",
    "app.close": "Close",
    "app.cancel": "Cancel",
    "app.remove": "Remove",
    "app.unknown": "unknown",
    "app.yes": "yes",
    "app.no": "no",

    "login.title": "Log in",
    "login.password": "Password",
    "login.submit": "Log in",
    "login.wrong": "Wrong password.",
    "login.wait": "Too many attempts. Try again in {seconds} s.",
    "login.hint": "The administrator password is in the configuration file (feroxd config show) or was set with feroxd set-password.",

    "nav.dashboard": "Summary",
    "nav.disks": "Disks",
    "nav.shares": "Shares",
    "nav.journal": "Journal",
    "nav.server": "Server",

    "dash.title": "Summary",
    "dash.system": "System",
    "dash.host": "Host",
    "dash.uptime": "Uptime",
    "dash.load": "Load (1, 5, 15 min)",
    "dash.version": "Feroxd version",
    "dash.memory": "Memory",
    "dash.ram": "RAM",
    "dash.swap": "Swap",
    "dash.noswap": "none",
    "dash.used_of": "{used} of {total}",
    "dash.storage": "Storage",
    "dash.disks_count": "{n} disks and volumes",
    "dash.protected_count": "Protected: {n}",
    "dash.free_count": "Free: {n}",
    "dash.places": "Places Feroxd never alters",
    "dash.warnings": "Feroxd could not read everything",

    "disks.title": "Disks",
    "disks.legend": "Legend",
    "disks.kind.disk": "Disk",
    "disks.kind.raid": "RAID array",
    "disks.kind.virtual": "Virtual device",
    "disks.protected": "Protected",
    "disks.free": "Free",
    "disks.in_use": "In use",
    "disks.mounted": "Mounted",
    "disks.unallocated": "Unallocated",
    "disks.no_partitions": "No partition found",
    "disks.none": "No disk found.",
    "disks.details": "Details",
    "disks.name": "Name",
    "disks.size": "Size",
    "disks.start": "Starts at sector",
    "disks.mounted_at": "Mounted at",
    "disks.used_by": "Used by",
    "disks.model": "Model",
    "disks.type": "Type",
    "disks.removable": "Removable",
    "disks.rotational": "Spinning disk",
    "disks.reasons": "Why it is protected",
    "disks.nothing_protects": "Nothing uses it: it can be changed.",
    "disks.partitions": "Partitions",
    "disks.read_only_note": "Changing disks is not available in this version. Protection is already enforced: whatever the system, Feroxd or a mounted volume uses will be refused when changes arrive.",
    "disks.select": "Select a disk or a partition to see its details.",
    "disks.part": "Partition {n}",

    "shares.title": "Shares",
    "shares.name": "Name",
    "shares.path": "Folder",
    "shares.access": "Access",
    "shares.users": "Users",
    "shares.managed": "Managed by Feroxd",
    "shares.read_only": "read-only",
    "shares.read_write": "read-write",
    "shares.guest": "no password",
    "shares.everyone": "every Samba user",
    "shares.in_smb_conf": "In smb.conf: shown, not changed by Feroxd.",
    "shares.none": "No share yet.",
    "shares.add": "Add a share",
    "shares.remove_title": "Stop sharing {name}?",
    "shares.remove_text": "Clients will no longer see this share. The files in {path} are not touched.",
    "shares.created": "Share {name} created.",
    "shares.removed": "Share {name} removed.",
    "shares.not_installed": "Samba is not installed on this machine.",
    "shares.support": "{explanation}",
    "shares.prepare_title": "Samba is not prepared for Feroxd yet",
    "shares.prepare_text": "Feroxd keeps the shares it creates in {file}. One line has to be added to {config} so that Samba reads it; a copy of the original is kept.",
    "shares.prepare": "Prepare Samba",
    "shares.prepared": "Samba is prepared.",
    "shares.unreadable": "The shares cannot be read: {error}",
    "shares.f.name": "Name",
    "shares.f.name_help": "What clients see. Letters, digits, space, - _ and .",
    "shares.f.path": "Folder to share",
    "shares.f.path_help": "An existing folder, for example /srv/photos. Feroxd refuses the system and its own files.",
    "shares.f.comment": "Description (optional)",
    "shares.f.users": "Who may use it (optional)",
    "shares.f.users_help": "Users or @groups, separated by spaces. Empty: every Samba user.",
    "shares.f.read_only": "Read-only",
    "shares.f.guest": "Visitors without a password",
    "shares.f.confirm": "I accept to change this Samba version, which is newer than the tested ones",
    "shares.create": "Create the share",

    "journal.title": "Journal",
    "journal.time": "Time",
    "journal.level": "Level",
    "journal.source": "Source",
    "journal.message": "Message",
    "journal.filter": "Filter",
    "journal.all_levels": "All levels",
    "journal.empty": "Nothing recorded yet.",
    "journal.files": "Older entries are in the journal files (see log_dir in the configuration).",

    "panel.tasks": "Tasks",
    "panel.journal": "Journal",
    "panel.toggle": "Show or hide the panel",
    "tasks.title": "Task",
    "tasks.started": "Started",
    "tasks.finished": "Finished",
    "tasks.state": "Status",
    "tasks.empty": "No task since Feroxd started.",
    "tasks.state.running": "running",
    "tasks.state.succeeded": "done",
    "tasks.state.failed": "failed",
    "tasks.state.stopped": "stopped",

    "err.network": "Feroxd did not answer.",
    "err.session": "Your session has ended. Log in again.",
    "err.generic": "Something went wrong.",
  },

  fr: {
    "app.connecting": "Connexion…",
    "app.unreachable": "Feroxd est injoignable.",
    "app.retry": "Réessayer",
    "app.language": "Langue",
    "app.logout": "Se déconnecter",
    "app.refresh": "Actualiser",
    "app.close": "Fermer",
    "app.cancel": "Annuler",
    "app.remove": "Retirer",
    "app.unknown": "inconnu",
    "app.yes": "oui",
    "app.no": "non",

    "login.title": "Connexion",
    "login.password": "Mot de passe",
    "login.submit": "Se connecter",
    "login.wrong": "Mot de passe incorrect.",
    "login.wait": "Trop d'essais. Réessayez dans {seconds} s.",
    "login.hint": "Le mot de passe administrateur est dans le fichier de configuration (feroxd config show) ou a été défini avec feroxd set-password.",

    "nav.dashboard": "Résumé",
    "nav.disks": "Disques",
    "nav.shares": "Partages",
    "nav.journal": "Journal",
    "nav.server": "Serveur",

    "dash.title": "Résumé",
    "dash.system": "Système",
    "dash.host": "Machine",
    "dash.uptime": "Allumée depuis",
    "dash.load": "Charge (1, 5, 15 min)",
    "dash.version": "Version de Feroxd",
    "dash.memory": "Mémoire",
    "dash.ram": "RAM",
    "dash.swap": "Swap",
    "dash.noswap": "aucun",
    "dash.used_of": "{used} sur {total}",
    "dash.storage": "Stockage",
    "dash.disks_count": "{n} disques et volumes",
    "dash.protected_count": "Protégés : {n}",
    "dash.free_count": "Libres : {n}",
    "dash.places": "Endroits que Feroxd ne modifie jamais",
    "dash.warnings": "Feroxd n'a pas pu tout lire",

    "disks.title": "Disques",
    "disks.legend": "Légende",
    "disks.kind.disk": "Disque",
    "disks.kind.raid": "Grappe RAID",
    "disks.kind.virtual": "Périphérique virtuel",
    "disks.protected": "Protégé",
    "disks.free": "Libre",
    "disks.in_use": "Utilisé",
    "disks.mounted": "Monté",
    "disks.unallocated": "Non alloué",
    "disks.no_partitions": "Aucune partition trouvée",
    "disks.none": "Aucun disque trouvé.",
    "disks.details": "Détails",
    "disks.name": "Nom",
    "disks.size": "Taille",
    "disks.start": "Commence au secteur",
    "disks.mounted_at": "Monté sur",
    "disks.used_by": "Utilisé par",
    "disks.model": "Modèle",
    "disks.type": "Type",
    "disks.removable": "Amovible",
    "disks.rotational": "Disque à plateaux",
    "disks.reasons": "Pourquoi il est protégé",
    "disks.nothing_protects": "Rien ne l'utilise : il peut être modifié.",
    "disks.partitions": "Partitions",
    "disks.read_only_note": "La modification des disques n'est pas encore disponible dans cette version. La protection est déjà en place : tout ce qu'utilisent le système, Feroxd ou un volume monté sera refusé quand les modifications arriveront.",
    "disks.select": "Choisissez un disque ou une partition pour voir ses détails.",
    "disks.part": "Partition {n}",

    "shares.title": "Partages",
    "shares.name": "Nom",
    "shares.path": "Dossier",
    "shares.access": "Accès",
    "shares.users": "Utilisateurs",
    "shares.managed": "Géré par Feroxd",
    "shares.read_only": "lecture seule",
    "shares.read_write": "lecture et écriture",
    "shares.guest": "sans mot de passe",
    "shares.everyone": "tous les utilisateurs Samba",
    "shares.in_smb_conf": "Dans smb.conf : affiché, pas modifié par Feroxd.",
    "shares.none": "Aucun partage pour le moment.",
    "shares.add": "Ajouter un partage",
    "shares.remove_title": "Arrêter de partager {name} ?",
    "shares.remove_text": "Les clients ne verront plus ce partage. Les fichiers de {path} ne sont pas touchés.",
    "shares.created": "Partage {name} créé.",
    "shares.removed": "Partage {name} retiré.",
    "shares.not_installed": "Samba n'est pas installé sur cette machine.",
    "shares.support": "{explanation}",
    "shares.prepare_title": "Samba n'est pas encore préparé pour Feroxd",
    "shares.prepare_text": "Feroxd garde les partages qu'il crée dans {file}. Une ligne doit être ajoutée à {config} pour que Samba le lise ; une copie de l'original est conservée.",
    "shares.prepare": "Préparer Samba",
    "shares.prepared": "Samba est préparé.",
    "shares.unreadable": "Les partages ne peuvent pas être lus : {error}",
    "shares.f.name": "Nom",
    "shares.f.name_help": "Ce que voient les clients. Lettres, chiffres, espace, - _ et .",
    "shares.f.path": "Dossier à partager",
    "shares.f.path_help": "Un dossier existant, par exemple /srv/photos. Feroxd refuse le système et ses propres fichiers.",
    "shares.f.comment": "Description (facultatif)",
    "shares.f.users": "Qui peut l'utiliser (facultatif)",
    "shares.f.users_help": "Utilisateurs ou @groupes, séparés par des espaces. Vide : tous les utilisateurs Samba.",
    "shares.f.read_only": "Lecture seule",
    "shares.f.guest": "Visiteurs sans mot de passe",
    "shares.f.confirm": "J'accepte de modifier cette version de Samba, plus récente que celles qui ont été testées",
    "shares.create": "Créer le partage",

    "journal.title": "Journal",
    "journal.time": "Heure",
    "journal.level": "Niveau",
    "journal.source": "Source",
    "journal.message": "Message",
    "journal.filter": "Filtrer",
    "journal.all_levels": "Tous les niveaux",
    "journal.empty": "Rien d'enregistré pour le moment.",
    "journal.files": "Les entrées plus anciennes sont dans les fichiers du journal (voir log_dir dans la configuration).",

    "panel.tasks": "Tâches",
    "panel.journal": "Journal",
    "panel.toggle": "Afficher ou masquer le panneau",
    "tasks.title": "Tâche",
    "tasks.started": "Début",
    "tasks.finished": "Fin",
    "tasks.state": "État",
    "tasks.empty": "Aucune tâche depuis le démarrage de Feroxd.",
    "tasks.state.running": "en cours",
    "tasks.state.succeeded": "terminée",
    "tasks.state.failed": "échouée",
    "tasks.state.stopped": "arrêtée",

    "err.network": "Feroxd n'a pas répondu.",
    "err.session": "Votre session est terminée. Reconnectez-vous.",
    "err.generic": "Une erreur est survenue.",
  },
};

const KEY = "feroxd.lang";
let current = "en";

function detect() {
  try {
    const saved = localStorage.getItem(KEY);
    if (saved && TEXTS[saved]) return saved;
  } catch {
    // storage may be blocked: the browser language is enough
  }
  return (navigator.language || "en").toLowerCase().startsWith("fr") ? "fr" : "en";
}

export function initLanguage() {
  current = detect();
  document.documentElement.lang = current;
}

export function lang() {
  return current;
}

export function setLanguage(code) {
  if (!TEXTS[code]) return;
  current = code;
  document.documentElement.lang = code;
  try {
    localStorage.setItem(KEY, code);
  } catch {
    // not remembered, still applied
  }
}

export function otherLanguage() {
  return current === "en" ? "fr" : "en";
}

/** The text for a key, with {name} placeholders replaced. A missing text shows its key, never nothing. */
export function t(key, vars = {}) {
  const text = TEXTS[current][key] ?? TEXTS.en[key] ?? key;
  return text.replace(/\{(\w+)\}/g, (_, name) => (name in vars ? String(vars[name]) : `{${name}}`));
}

/** Every key of every language, for the tests. */
export function allTexts() {
  return TEXTS;
}
