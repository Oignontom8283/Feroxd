//! Links to share a file or a folder with people who have no account: whoever has the address gets in, with the rights
//! of the account that made the link, limited to what the link allows (see, receive, or both). The address holds a long
//! random token and is the only secret; it can end on a date, after a number of downloads, or be turned off.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Links one account may have.
const MAX_PER_ACCOUNT: usize = 200;
/// Distinct addresses counted for one link (the oldest are forgotten after that).
const MAX_ADDRESSES: usize = 500;

/// What the name of a visitor of a link starts with. No account can have a name with a colon.
pub const VISITOR: &str = "link:";

static LOCK: Mutex<()> = Mutex::new(());

/// What a link allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// See and download.
    Read,
    /// Only send files (nothing is shown of what is there).
    Upload,
    /// Both.
    Both,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Upload => "upload",
            Self::Both => "both",
        }
    }

    fn from_word(w: &str) -> Option<Self> {
        match w {
            "read" => Some(Self::Read),
            "upload" => Some(Self::Upload),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    #[must_use]
    pub fn reads(self) -> bool {
        matches!(self, Self::Read | Self::Both)
    }

    #[must_use]
    pub fn uploads(self) -> bool {
        matches!(self, Self::Upload | Self::Both)
    }
}

/// How a folder is shown to whoever opens the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// A plain page: the files to download, a place to send files.
    Simple,
    /// The file explorer of the interface, limited to the folder.
    Explorer,
}

/// One link.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Link {
    /// The secret of the address.
    pub token: String,
    /// The account whose rights it uses.
    pub owner: String,
    pub share: String,
    /// A file or a folder inside the share (empty: the share itself).
    pub path: String,
    pub label: String,
    pub mode: Mode,
    pub created: i64,
    /// When it ends (seconds since 1970), 0 for never.
    pub expires: i64,
    /// Downloads allowed in all, 0 for no limit.
    pub max_downloads: u64,
    /// Downloads allowed to one address, 0 for no limit.
    pub per_address: u64,
    pub enabled: bool,
    pub view: View,
}

/// How a link stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Active,
    Off,
    Expired,
    /// All its downloads were used.
    Used,
}

/// What was downloaded through a link.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Stats {
    pub downloads: u64,
    /// Different addresses seen.
    pub addresses: usize,
    /// Files received through it.
    pub uploads: u64,
}

/// Why a download is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NoSuchLink,
    Ended,
    Used,
    AddressUsed,
}

impl Link {
    /// How it stands at `now`, the downloads being `stats.downloads`.
    #[must_use]
    pub fn state(&self, stats: &Stats, now: i64) -> State {
        if !self.enabled {
            State::Off
        } else if self.expires != 0 && now >= self.expires {
            State::Expired
        } else if self.max_downloads != 0 && stats.downloads >= self.max_downloads {
            State::Used
        } else {
            State::Active
        }
    }
}

/// The links and what went through them, in the state folder.
pub struct Store {
    links: PathBuf,
    stats: PathBuf,
}

fn plain(text: &str) -> bool {
    !text.contains(['\t', '\n', '\r', '\0'])
}

/// Checks a link (not its token).
///
/// # Errors
/// What is wrong with it.
pub fn validate(link: &Link) -> Result<(), String> {
    if ![&link.owner, &link.share, &link.path, &link.label].iter().all(|t| plain(t)) || link.label.chars().count() > 80 {
        return Err("the label is 80 characters at most, without control characters".to_owned());
    }
    if link.owner.is_empty() || link.share.is_empty() {
        return Err("a link needs a share".to_owned());
    }
    let names = crate::files::split(&link.path).map_err(|e| e.to_string())?;
    if names.first() == Some(&crate::shares::RECYCLE_DIR) {
        return Err("a recycle bin cannot be shared".to_owned());
    }
    if link.view == View::Explorer && link.mode == Mode::Upload {
        return Err("the explorer needs a link that shows the folder".to_owned());
    }
    Ok(())
}

fn hash_of(address: std::net::IpAddr) -> String {
    // only a fingerprint of the address is kept
    let digest = Sha256::digest(format!("feroxd-link\0{address}").as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn new_token() -> Result<String, String> {
    let mut raw = [0_u8; 20];
    crate::random::fill(&mut raw)?;
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let (mut out, mut buffer, mut bits) = (String::new(), 0_u32, 0_u32);
    for b in raw {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    Ok(out)
}

/// Is this the shape of a token? (Anything else is not looked up.)
#[must_use]
pub fn is_token(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

impl Store {
    #[must_use]
    pub fn in_dir(state_dir: &Path) -> Self {
        Self {
            links: state_dir.join("share-links"),
            stats: state_dir.join("share-link-stats"),
        }
    }

    /// Every link, oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<Link> {
        let mut links: Vec<Link> = fs::read_to_string(&self.links)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Some(Link {
                    token: f.next()?.to_owned(),
                    owner: f.next()?.to_owned(),
                    share: f.next()?.to_owned(),
                    path: f.next()?.to_owned(),
                    label: f.next()?.to_owned(),
                    mode: Mode::from_word(f.next()?)?,
                    created: f.next()?.parse().ok()?,
                    expires: f.next()?.parse().ok()?,
                    max_downloads: f.next()?.parse().ok()?,
                    per_address: f.next()?.parse().ok()?,
                    enabled: f.next()? == "1",
                    view: if f.next() == Some("explorer") { View::Explorer } else { View::Simple },
                })
            })
            .collect();
        links.sort_by_key(|l| l.created);
        links
    }

    /// The name a visitor of a link goes by in the interface (`link:` and the start of the token: the journal shows it,
    /// and it is not enough to open the link).
    #[must_use]
    pub fn visitor_of(link: &Link) -> String {
        format!("{VISITOR}{}", &link.token[..12])
    }

    /// The link a visitor name stands for, if there is exactly one.
    #[must_use]
    pub fn of_visitor(&self, name: &str) -> Option<Link> {
        let start = name.strip_prefix(VISITOR).filter(|s| s.len() == 12)?;
        let mut found = self.list().into_iter().filter(|l| l.token.starts_with(start));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    /// One link by its token.
    #[must_use]
    pub fn get(&self, token: &str) -> Option<Link> {
        if !is_token(token) {
            return None;
        }
        self.list().into_iter().find(|l| l.token == token)
    }

    fn write(&self, links: &[Link]) -> Result<(), String> {
        let text: String = links
            .iter()
            .map(|l| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    l.token, l.owner, l.share, l.path, l.label, l.mode.word(), l.created, l.expires, l.max_downloads, l.per_address, u8::from(l.enabled), if l.view == View::Explorer { "explorer" } else { "simple" }
                )
            })
            .collect();
        crate::fsutil::write_private(&self.links, &text).map_err(|e| format!("cannot write the links: {e}"))
    }

    /// Makes a link. Gives it with its new token.
    ///
    /// # Errors
    /// If it is not valid, the account has too many, or the file cannot be written.
    pub fn create(&self, link: &Link) -> Result<Link, String> {
        validate(link)?;
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.list();
        if all.iter().filter(|l| l.owner == link.owner).count() >= MAX_PER_ACCOUNT {
            return Err(format!("{MAX_PER_ACCOUNT} links at most per account"));
        }
        let made = Link { token: new_token()?, ..link.clone() };
        all.push(made.clone());
        self.write(&all)?;
        Ok(made)
    }

    /// Changes the label, the limits, the date and the switch of a link (not where it leads).
    ///
    /// # Errors
    /// If there is no such link, or it cannot be written.
    pub fn change(&self, token: &str, edit: impl FnOnce(&mut Link)) -> Result<Link, String> {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.list();
        let link = all.iter_mut().find(|l| l.token == token).ok_or("no such link")?;
        edit(link);
        let done = link.clone();
        validate(&done)?;
        self.write(&all)?;
        Ok(done)
    }

    /// Removes one link, and what was counted for it.
    ///
    /// # Errors
    /// If there is no such link.
    pub fn remove(&self, token: &str) -> Result<(), String> {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.list();
        let before = all.len();
        all.retain(|l| l.token != token);
        if all.len() == before {
            return Err("no such link".to_owned());
        }
        self.write(&all)?;
        let mut stats = self.read_stats();
        stats.remove(token);
        self.write_stats(&stats);
        Ok(())
    }

    /// Removes the links that ended before `before`: those whose date passed by then, and those made before it that have
    /// no download left. A link turned off by hand stays. Gives how many went.
    ///
    /// # Errors
    /// If the list cannot be written.
    pub fn remove_ended(&self, before: i64) -> Result<usize, String> {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let all = self.list();
        let mut stats = self.read_stats();
        let ended = |l: &Link| {
            let downloads: u64 = stats.get(&l.token).map_or(0, |c| c.per.iter().map(|(_, n)| n).sum());
            (l.expires != 0 && l.expires < before)
                || (l.max_downloads != 0 && downloads >= l.max_downloads && l.created < before)
        };
        let (gone, kept): (Vec<Link>, Vec<Link>) = all.into_iter().partition(ended);
        if !gone.is_empty() {
            self.write(&kept)?;
            for l in &gone {
                stats.remove(&l.token);
            }
            self.write_stats(&stats);
        }
        Ok(gone.len())
    }

    /// Removes the links of an account (it was removed, or lost its rights).
    pub fn remove_of(&self, owner: &str) {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let all = self.list();
        let kept: Vec<Link> = all.iter().filter(|l| l.owner != owner).cloned().collect();
        if kept.len() != all.len() {
            let _ = self.write(&kept);
        }
    }

    fn read_stats(&self) -> BTreeMap<String, Counts> {
        fs::read_to_string(&self.stats)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                let token = f.next()?.to_owned();
                let uploads = f.next()?.parse().ok()?;
                let per: Vec<(String, u64)> = f
                    .next()
                    .unwrap_or("")
                    .split(',')
                    .filter_map(|p| p.split_once(':'))
                    .filter_map(|(a, n)| Some((a.to_owned(), n.parse().ok()?)))
                    .collect();
                Some((token, Counts { uploads, per }))
            })
            .collect()
    }

    fn write_stats(&self, stats: &BTreeMap<String, Counts>) {
        let text: String = stats
            .iter()
            .map(|(t, c)| {
                let per: Vec<String> = c.per.iter().map(|(a, n)| format!("{a}:{n}")).collect();
                format!("{t}\t{}\t{}\n", c.uploads, per.join(","))
            })
            .collect();
        let _ = crate::fsutil::write_private(&self.stats, &text);
    }

    /// What went through a link.
    #[must_use]
    pub fn stats(&self, token: &str) -> Stats {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.read_stats().get(token).map_or_else(Stats::default, |c| Stats {
            downloads: c.per.iter().map(|(_, n)| n).sum(),
            addresses: c.per.len(),
            uploads: c.uploads,
        })
    }

    /// Counts a download from `address` if the link allows it (all in one step, so that two at once cannot both take
    /// the last one).
    ///
    /// # Errors
    /// Why not.
    pub fn take_download(&self, token: &str, address: std::net::IpAddr, now: i64) -> Result<Link, Refused> {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let link = self.list().into_iter().find(|l| l.token == token).ok_or(Refused::NoSuchLink)?;
        let mut all = self.read_stats();
        let counts = all.entry(token.to_owned()).or_default();
        let total: u64 = counts.per.iter().map(|(_, n)| n).sum();
        let stats = Stats { downloads: total, addresses: counts.per.len(), uploads: counts.uploads };
        match link.state(&stats, now) {
            State::Active => {}
            State::Used => return Err(Refused::Used),
            State::Off | State::Expired => return Err(Refused::Ended),
        }
        let who = hash_of(address);
        let seen = counts.per.iter().position(|(a, _)| *a == who);
        if link.per_address != 0 && seen.is_some_and(|i| counts.per[i].1 >= link.per_address) {
            return Err(Refused::AddressUsed);
        }
        match seen {
            Some(i) => counts.per[i].1 += 1,
            None => {
                if counts.per.len() >= MAX_ADDRESSES {
                    counts.per.remove(0);
                }
                counts.per.push((who, 1));
            }
        }
        self.write_stats(&all);
        Ok(link)
    }

    /// Counts a file received.
    pub fn count_upload(&self, token: &str) {
        let _lock = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut all = self.read_stats();
        all.entry(token.to_owned()).or_default().uploads += 1;
        self.write_stats(&all);
    }
}

#[derive(Default, Clone)]
struct Counts {
    uploads: u64,
    /// Fingerprint of an address, and its downloads.
    per: Vec<(String, u64)>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn link() -> Link {
        Link {
            token: String::new(),
            owner: "anna".into(),
            share: "Docs".into(),
            path: "a/b.txt".into(),
            label: "report".into(),
            mode: Mode::Read,
            created: 10,
            expires: 0,
            max_downloads: 0,
            per_address: 0,
            enabled: true,
            view: View::Simple,
        }
    }

    #[test]
    fn tokens_are_long_and_different_and_only_their_shape_is_looked_up() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_dir(dir.path());
        let a = store.create(&link()).unwrap();
        let b = store.create(&link()).unwrap();
        assert!(is_token(&a.token) && a.token != b.token);
        assert_eq!(store.get(&a.token).unwrap().path, "a/b.txt");
        assert!(store.get("../etc").is_none());
        assert!(store.create(&Link { path: "../x".into(), ..link() }).is_err());
        assert!(store.create(&Link { label: "a\tb".into(), ..link() }).is_err());
    }

    #[test]
    fn downloads_are_limited_in_all_and_per_address() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_dir(dir.path());
        let made = store.create(&Link { max_downloads: 3, per_address: 2, ..link() }).unwrap();
        let (one, two): (IpAddr, IpAddr) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
        assert!(store.take_download(&made.token, one, 100).is_ok());
        assert!(store.take_download(&made.token, one, 100).is_ok());
        assert_eq!(store.take_download(&made.token, one, 100).unwrap_err(), Refused::AddressUsed);
        assert!(store.take_download(&made.token, two, 100).is_ok());
        assert_eq!(store.take_download(&made.token, two, 100).unwrap_err(), Refused::Used);
        let stats = store.stats(&made.token);
        assert_eq!((stats.downloads, stats.addresses), (3, 2));
        store.remove(&made.token).unwrap();
        assert_eq!(store.stats(&made.token), Stats::default());
    }

    #[test]
    fn links_that_ended_long_ago_are_removed_and_the_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_dir(dir.path());
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        store.create(&Link { label: "old".into(), expires: 100, ..link() }).unwrap();
        store.create(&Link { label: "recent".into(), expires: 900, ..link() }).unwrap();
        store.create(&Link { label: "forever".into(), ..link() }).unwrap();
        store.create(&Link { label: "off".into(), enabled: false, ..link() }).unwrap();
        let used = store.create(&Link { label: "used".into(), max_downloads: 1, ..link() }).unwrap();
        assert!(store.take_download(&used.token, ip, 20).is_ok());
        assert_eq!(store.remove_ended(500).unwrap(), 2);
        let left: Vec<String> = store.list().into_iter().map(|l| l.label).collect();
        assert_eq!(left.len(), 3);
        assert!(["recent", "forever", "off"].iter().all(|l| left.iter().any(|x| x == l)), "{left:?}");
        assert_eq!(store.remove_ended(500).unwrap(), 0);
    }

    #[test]
    fn a_link_ends_on_its_date_and_when_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_dir(dir.path());
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let made = store.create(&Link { expires: 500, ..link() }).unwrap();
        assert!(store.take_download(&made.token, ip, 499).is_ok());
        assert_eq!(store.take_download(&made.token, ip, 500).unwrap_err(), Refused::Ended);
        let again = store.change(&made.token, |l| l.expires = 0).unwrap();
        assert!(store.take_download(&again.token, ip, 900).is_ok());
        store.change(&made.token, |l| l.enabled = false).unwrap();
        assert_eq!(store.take_download(&made.token, ip, 900).unwrap_err(), Refused::Ended);
        store.remove_of("anna");
        assert!(store.list().is_empty());
    }
}
