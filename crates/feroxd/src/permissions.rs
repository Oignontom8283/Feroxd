//! What a user of the interface may do.
//!
//! A new user has the permissions of [`DEFAULTS`]: they see their own shares, and nothing of the machine. The account
//! called `admin` (its password is in the configuration file) holds `*`, which is every permission. A permission is a
//! word such as `shares.manage`; `shares.*` stands for all the permissions of a group and `*` for all of them.
//!
//! Permissions are about what can be done in Feroxd. Who can open a share is another matter, set on the share itself.

/// One permission that can be granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Permission {
    /// The word used to grant it.
    pub id: &'static str,
    /// The group it belongs to (the part before the dot).
    pub group: &'static str,
    /// The permissions it includes: managing something includes seeing it.
    pub includes: &'static [&'static str],
}

/// Everything that can be granted.
pub const CATALOG: &[Permission] = &[
    Permission {
        id: "home.view",
        group: "home",
        includes: &[],
    },
    Permission {
        id: "logs.view",
        group: "logs",
        includes: &[],
    },
    Permission {
        id: "disks.view",
        group: "disks",
        includes: &[],
    },
    Permission {
        id: "shares.view",
        group: "shares",
        includes: &[],
    },
    Permission {
        id: "shares.manage",
        group: "shares",
        includes: &["shares.view"],
    },
    Permission {
        id: "users.view",
        group: "users",
        includes: &[],
    },
    Permission {
        id: "users.manage",
        group: "users",
        includes: &["users.view"],
    },
    Permission {
        id: "disks.manage",
        group: "disks",
        includes: &["disks.view"],
    },
    Permission {
        id: "raid.manage",
        group: "raid",
        includes: &["disks.view"],
    },
    Permission {
        id: "volumes.manage",
        group: "volumes",
        includes: &["disks.view"],
    },
    Permission {
        id: "links.use",
        group: "links",
        includes: &[],
    },
    Permission {
        id: "links.manage",
        group: "links",
        includes: &["links.use"],
    },
    Permission {
        id: "backups.view",
        group: "backups",
        includes: &[],
    },
    Permission {
        id: "backups.manage",
        group: "backups",
        includes: &["backups.view"],
    },
    Permission {
        id: "schedule.view",
        group: "schedule",
        includes: &[],
    },
    Permission {
        id: "schedule.manage",
        group: "schedule",
        includes: &["schedule.view"],
    },
    Permission {
        id: "firewall.view",
        group: "firewall",
        includes: &[],
    },
    Permission {
        id: "firewall.manage",
        group: "firewall",
        includes: &["firewall.view"],
    },
    Permission {
        id: "vpn.view",
        group: "vpn",
        includes: &[],
    },
    Permission {
        id: "vpn.manage",
        group: "vpn",
        includes: &["vpn.view"],
    },
    Permission {
        id: "ups.view",
        group: "ups",
        includes: &[],
    },
    Permission {
        id: "ups.manage",
        group: "ups",
        includes: &["ups.view"],
    },
    Permission {
        id: "snmp.manage",
        group: "snmp",
        includes: &[],
    },
    Permission {
        id: "time.view",
        group: "time",
        includes: &[],
    },
    Permission {
        id: "time.manage",
        group: "time",
        includes: &["time.view"],
    },
    Permission {
        id: "iscsi.view",
        group: "iscsi",
        includes: &[],
    },
    Permission {
        id: "iscsi.manage",
        group: "iscsi",
        includes: &["iscsi.view"],
    },
    Permission {
        id: "settings.view",
        group: "settings",
        includes: &[],
    },
    Permission {
        id: "updates.view",
        group: "updates",
        includes: &[],
    },
    Permission {
        id: "updates.manage",
        group: "updates",
        includes: &["updates.view"],
    },
    Permission {
        id: "settings.manage",
        group: "settings",
        includes: &["settings.view"],
    },
    Permission {
        id: "system.power",
        group: "system",
        includes: &[],
    },
    Permission {
        id: "shares.stats",
        group: "shares",
        includes: &[],
    },
    Permission {
        id: "files.browse",
        group: "files",
        includes: &[],
    },
    Permission {
        id: "terminal.use",
        group: "terminal",
        includes: &[],
    },
    Permission {
        id: "devices.view",
        group: "devices",
        includes: &[],
    },
    Permission {
        id: "devices.manage",
        group: "devices",
        includes: &["devices.view"],
    },
    Permission {
        id: "devices.ssh",
        group: "devices",
        includes: &["devices.view"],
    },
];

/// What a new user may do: see how full the shares they may open are, and open them in the file explorer of the
/// interface (with no more rights than the shares give them).
pub const DEFAULTS: &[&str] = &["files.browse", "shares.stats"];

/// The permissions that are ticked for a new user, as text.
#[must_use]
#[cfg(test)]
pub fn defaults() -> Vec<String> {
    DEFAULTS.iter().map(|p| (*p).to_owned()).collect()
}

/// Every permission.
pub const ALL: &str = "*";

/// Does this list of permissions let somebody do `needed`?
#[must_use]
pub fn allows(granted: &[String], needed: &str) -> bool {
    granted.iter().any(|g| {
        if g == ALL || g == needed {
            return true;
        }
        if let Some(group) = g.strip_suffix(".*") {
            return needed
                .strip_prefix(group)
                .is_some_and(|rest| rest.starts_with('.'));
        }
        CATALOG
            .iter()
            .any(|p| p.id == g && p.includes.contains(&needed))
    })
}

/// Does this list let somebody do at least one of these things?
#[must_use]
pub fn allows_any(granted: &[String], needed: &[&str]) -> bool {
    needed.iter().any(|n| allows(granted, n))
}

/// Checks a list of permissions that somebody wants to grant, and puts it in order without repeats.
///
/// # Errors
/// If a word is not a permission.
pub fn validate(list: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for word in list {
        let known = word == ALL
            || CATALOG.iter().any(|p| p.id == word)
            || word
                .strip_suffix(".*")
                .is_some_and(|g| CATALOG.iter().any(|p| p.group == g));
        if !known {
            return Err(format!("{word:?} is not a permission"));
        }
        if !out.contains(word) {
            out.push(word.clone());
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn nobody_can_do_anything_without_a_permission() {
        assert!(!allows(&[], "shares.view"));
        assert!(!allows(&list(&[]), "*"));
    }

    #[test]
    fn the_star_is_everything() {
        for p in CATALOG {
            assert!(allows(&list(&["*"]), p.id), "{}", p.id);
        }
        assert!(allows(&list(&["*"]), "something.new.in.the.future"));
    }

    #[test]
    fn a_group_star_covers_its_group_only() {
        let g = list(&["shares.*"]);
        assert!(allows(&g, "shares.view") && allows(&g, "shares.manage"));
        assert!(!allows(&g, "users.view"));
        assert!(
            !allows(&g, "sharesx.view"),
            "a longer word is not the same group"
        );
    }

    #[test]
    fn managing_includes_seeing_but_not_the_other_way() {
        assert!(allows(&list(&["shares.manage"]), "shares.view"));
        assert!(!allows(&list(&["shares.view"]), "shares.manage"));
        assert!(!allows(&list(&["shares.manage"]), "users.view"));
        assert!(allows_any(
            &list(&["disks.view"]),
            &["home.view", "disks.view"]
        ));
        assert!(!allows_any(
            &list(&["logs.view"]),
            &["home.view", "disks.view"]
        ));
    }

    #[test]
    fn only_known_permissions_can_be_granted_and_the_list_is_tidied() {
        assert_eq!(
            validate(&list(&["users.view", "shares.*", "users.view", "*"])).unwrap(),
            vec!["*", "shares.*", "users.view"]
        );
        assert!(validate(&list(&["shares.destroy"])).is_err());
        assert!(validate(&list(&["nothing.*"])).is_err());
        assert!(validate(&list(&[""])).is_err());
        assert!(validate(&[]).unwrap().is_empty());
    }

    #[test]
    fn the_catalog_has_no_repeat_and_includes_only_known_permissions() {
        for (i, p) in CATALOG.iter().enumerate() {
            assert!(!CATALOG[..i].iter().any(|q| q.id == p.id), "{}", p.id);
            assert!(p.id.starts_with(p.group) && p.id[p.group.len()..].starts_with('.'));
            for inc in p.includes {
                assert!(CATALOG.iter().any(|q| q.id == *inc), "{inc}");
            }
        }
    }
}
