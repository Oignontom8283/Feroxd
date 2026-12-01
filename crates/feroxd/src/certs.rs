//! The certificates of the NAS: the certificate authorities it makes (whose certificate is installed on the computers
//! that must trust it), the certificates it serves HTTPS with (made by one of its authorities, or imported: the one of
//! a domain on the Internet, of a company), and their renewal.
//!
//! Each one is a folder of `certs/` beside the configuration file: `cert.pem` (the certificate, then the ones that
//! vouch for it), `key.pem` (its private key, readable by root only), and for what Feroxd made, `feroxd.toml` (which
//! authority made it and for how long: what renewing needs). Everything is done in Rust: keys are ECDSA P-256
//! (understood by every current system); imported keys may also be RSA or Ed25519.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The longest life of a certificate made here: what Apple accepts even from an authority installed by hand.
pub const MAX_DAYS: u32 = 825;
/// A certificate made here is made again this many days before it ends.
pub const RENEW_DAYS: i64 = 30;

/// What Feroxd keeps of what it made, beside the certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Made {
    /// The authority that signed it (none: an authority itself).
    pub authority: Option<String>,
    /// How long each new one lives, in days.
    pub days: u32,
}

/// A certificate as the interface shows it.
#[derive(Debug, Clone, Serialize)]
pub struct Info {
    pub name: String,
    /// An authority (it signs other certificates) or a certificate a service shows.
    pub authority: bool,
    /// Who it is about (its common name).
    pub subject: String,
    /// Who signed it (its common name).
    pub issuer: String,
    /// The names and addresses it is valid for.
    pub names: Vec<String>,
    /// Valid from, until (seconds since 1970).
    pub not_before: i64,
    pub not_after: i64,
    /// SHA-256 of the certificate, as the systems show it.
    pub fingerprint: String,
    /// Made here (and renewed here), with that authority.
    pub made: Option<Made>,
    /// Its private key is here (an imported authority may come without it: it then signs nothing).
    pub has_key: bool,
}

/// The folder of the certificates beside a configuration file.
#[must_use]
pub fn dir_beside(config: &Path) -> PathBuf {
    config.with_file_name("certs")
}

/// Checks the name of a certificate (a folder name).
///
/// # Errors
/// What is wrong with it.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !name.starts_with('.');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?}: a name of 1 to 64 letters, digits, '-', '_' or '.' (not first)"
        ))
    }
}

// ----------------------------------------------------------------------------------------------- the keys

/// An ECDSA P-256 key, made here or read from `key.pem`.
pub struct Key {
    sk: p256::ecdsa::SigningKey,
    public: Vec<u8>,
}

impl Key {
    /// A new key.
    ///
    /// # Errors
    /// If the system gives no random numbers.
    pub fn generate() -> Result<Self, String> {
        loop {
            let mut b = [0u8; 32];
            getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
            if let Ok(sk) = p256::ecdsa::SigningKey::from_slice(&b) {
                return Ok(Self::of(sk));
            }
        }
    }

    fn of(sk: p256::ecdsa::SigningKey) -> Self {
        let public = sk.verifying_key().to_sec1_point(false).as_bytes().to_vec();
        Self { sk, public }
    }

    /// Reads a P-256 key in PKCS#8 PEM.
    ///
    /// # Errors
    /// Another kind of key, or a damaged one.
    pub fn from_pem(pem: &str) -> Result<Self, String> {
        use p256::pkcs8::DecodePrivateKey;
        p256::ecdsa::SigningKey::from_pkcs8_pem(pem)
            .map(Self::of)
            .map_err(|_| "only an ECDSA P-256 key can sign certificates here".to_owned())
    }

    /// The key in PKCS#8 PEM.
    ///
    /// # Errors
    /// Never in practice.
    pub fn to_pem(&self) -> Result<String, String> {
        use p256::pkcs8::EncodePrivateKey;
        self.sk
            .to_pkcs8_pem(p256::pkcs8::LineEnding::LF)
            .map(|z| z.to_string())
            .map_err(|e| e.to_string())
    }
}

impl rcgen::PublicKeyData for Key {
    fn der_bytes(&self) -> &[u8] {
        &self.public
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}

impl rcgen::SigningKey for Key {
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        use p256::ecdsa::signature::Signer;
        let sig: p256::ecdsa::Signature = self.sk.sign(msg);
        Ok(sig.to_der().as_bytes().to_vec())
    }
}

fn serial() -> Result<rcgen::SerialNumber, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    // positive, as the standard asks
    b[0] &= 0x7f;
    Ok(rcgen::SerialNumber::from(b.to_vec()))
}

fn validity(params: &mut rcgen::CertificateParams, now: i64, days: u32) -> Result<(), String> {
    let at = |s: i64| time::OffsetDateTime::from_unix_timestamp(s).map_err(|e| e.to_string());
    // a little before now: a computer whose clock is a bit late still accepts it
    params.not_before = at(now - 3600)?;
    params.not_after = at(now + i64::from(days) * 86_400)?;
    Ok(())
}

// --------------------------------------------------------------------------------------------- the store

/// The certificates of a folder.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Where the certificate and the key of `name` are.
    #[must_use]
    pub fn paths(&self, name: &str) -> (PathBuf, PathBuf) {
        let d = self.dir.join(name);
        (d.join("cert.pem"), d.join("key.pem"))
    }

    fn made_of(&self, name: &str) -> Option<Made> {
        std::fs::read_to_string(self.dir.join(name).join("feroxd.toml"))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
    }

    /// Every certificate, authorities first, then by name.
    #[must_use]
    pub fn list(&self) -> Vec<Info> {
        let mut out: Vec<Info> = std::fs::read_dir(&self.dir)
            .map(|d| {
                d.flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        check_name(&name).ok()?;
                        self.info(&name).ok()
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| {
            b.authority
                .cmp(&a.authority)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// One certificate.
    ///
    /// # Errors
    /// If it is not there or cannot be read.
    pub fn info(&self, name: &str) -> Result<Info, String> {
        check_name(name)?;
        let (cert, key) = self.paths(name);
        let pem = std::fs::read_to_string(&cert).map_err(|e| format!("{}: {e}", cert.display()))?;
        let mut info = read_cert(&pem)?;
        info.name = name.to_owned();
        info.made = self.made_of(name);
        info.has_key = key.exists();
        Ok(info)
    }

    fn write(
        &self,
        name: &str,
        cert: &str,
        key: Option<&str>,
        made: Option<&Made>,
    ) -> Result<(), String> {
        let d = self.dir.join(name);
        std::fs::create_dir_all(&d).map_err(|e| format!("cannot make {}: {e}", d.display()))?;
        let _ = rustix::fs::chmod(&self.dir, rustix::fs::Mode::from_raw_mode(0o755));
        let _ = rustix::fs::chmod(&d, rustix::fs::Mode::from_raw_mode(0o755));
        let (c, k) = self.paths(name);
        if let Some(key) = key {
            crate::fsutil::write_atomic(&k, key, 0o600)
                .map_err(|e| format!("cannot write {}: {e}", k.display()))?;
        }
        crate::fsutil::write_atomic(&c, cert, 0o644)
            .map_err(|e| format!("cannot write {}: {e}", c.display()))?;
        let m = d.join("feroxd.toml");
        match made {
            Some(made) => {
                let text = format!(
                    "# Made by Feroxd, which renews it {RENEW_DAYS} days before it ends.\n{}",
                    toml_text(made)
                );
                crate::fsutil::write_atomic(&m, &text, 0o644)
                    .map_err(|e| format!("cannot write {}: {e}", m.display()))
            }
            None => {
                let _ = std::fs::remove_file(m);
                Ok(())
            }
        }
    }

    fn require_free(&self, name: &str) -> Result<(), String> {
        check_name(name)?;
        if self.dir.join(name).exists() {
            return Err(format!("a certificate named {name:?} is already there"));
        }
        Ok(())
    }

    /// Makes a certificate authority: its key stays on the NAS; its certificate is what computers install.
    ///
    /// # Errors
    /// A name taken or not acceptable, or the files cannot be written.
    pub fn create_authority(
        &self,
        name: &str,
        common_name: &str,
        years: u32,
        now: i64,
    ) -> Result<Info, String> {
        self.require_free(name)?;
        if !(1..=30).contains(&years) {
            return Err("an authority lives 1 to 30 years".to_owned());
        }
        let key = Key::generate()?;
        let params = authority_params(common_name, years, now)?;
        let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
        self.write(
            name,
            &cert.pem(),
            Some(&key.to_pem()?),
            Some(&Made {
                authority: None,
                days: years * 365,
            }),
        )?;
        self.info(name)
    }

    /// Makes a certificate for these names (DNS names, IP addresses, `*.domain`), signed by one of the authorities.
    ///
    /// # Errors
    /// No names, too long a life, an authority that is not there or cannot sign, or the files cannot be written.
    pub fn create_certificate(
        &self,
        name: &str,
        authority: &str,
        names: &[String],
        days: u32,
        now: i64,
    ) -> Result<Info, String> {
        self.require_free(name)?;
        self.issue(name, authority, names, days, now)?;
        self.info(name)
    }

    fn issue(
        &self,
        name: &str,
        authority: &str,
        names: &[String],
        days: u32,
        now: i64,
    ) -> Result<(), String> {
        if names.is_empty() {
            return Err("give at least one name or address the certificate is for".to_owned());
        }
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(format!("a certificate lives 1 to {MAX_DAYS} days"));
        }
        let ca = self.info(authority)?;
        if !ca.authority {
            return Err(format!("{authority} is not a certificate authority"));
        }
        // only an authority made here signs: its name is known exactly as it was written in its certificate
        let made_here = ca.made.as_ref().is_some_and(|m| m.authority.is_none());
        if !made_here {
            return Err(format!(
                "{authority} was not made here: it does not sign certificates on this NAS"
            ));
        }
        let (ca_cert, ca_key) = self.paths(authority);
        let ca_key = Key::from_pem(
            &std::fs::read_to_string(&ca_key)
                .map_err(|_| format!("{authority} has no private key here: it cannot sign"))?,
        )?;
        let ca_pem = std::fs::read_to_string(&ca_cert).map_err(|e| e.to_string())?;
        let issuer = rcgen::Issuer::new(authority_params(&ca.subject, 1, now)?, &ca_key);
        let mut params =
            rcgen::CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
        params.subject_alt_names = names
            .iter()
            .map(|n| subject_name(n))
            .collect::<Result<_, _>>()?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, names[0].clone());
        params.serial_number = Some(serial()?);
        params.use_authority_key_identifier_extension = true;
        params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        validity(&mut params, now, days)?;
        let key = Key::generate()?;
        let cert = params.signed_by(&key, &issuer).map_err(|e| e.to_string())?;
        // the certificate, then the one of its authority: clients that only know the authority get the chain
        let chain = format!("{}{}", cert.pem(), ca_pem.trim_start());
        self.write(
            name,
            &chain,
            Some(&key.to_pem()?),
            Some(&Made {
                authority: Some(authority.to_owned()),
                days,
            }),
        )
    }

    /// Keeps a certificate made elsewhere: its PEM (with the ones that vouch for it after it), and its private key
    /// (PEM, PKCS#8 or the older forms), which an authority may come without.
    ///
    /// # Errors
    /// A name taken, a certificate that cannot be read, a key that does not go with it, or files not written.
    pub fn import(
        &self,
        name: &str,
        cert_pem: &str,
        key_pem: Option<&str>,
    ) -> Result<Info, String> {
        self.require_free(name)?;
        let info = read_cert(cert_pem)?;
        match key_pem {
            Some(k) => {
                crate::tls::certified_key(cert_pem, k)?;
            }
            None if !info.authority => {
                return Err("a certificate a service shows needs its private key".to_owned());
            }
            None => {}
        }
        self.write(name, cert_pem.trim_start(), key_pem, None)?;
        self.info(name)
    }

    /// Makes again a certificate made here (same names, same authority, a new key and a new life).
    ///
    /// # Errors
    /// If it was not made here, or its authority cannot sign.
    pub fn renew(&self, name: &str, now: i64) -> Result<Info, String> {
        let info = self.info(name)?;
        let made = info.made.clone().ok_or_else(|| {
            format!("{name} was not made here: renew it where it was made, then import it again")
        })?;
        match &made.authority {
            Some(authority) => self.issue(name, authority, &info.names, made.days, now)?,
            None => {
                // an authority keeps its key: the computers that installed it keep trusting what it signed
                let (_, key) = self.paths(name);
                let key = Key::from_pem(&std::fs::read_to_string(key).map_err(|e| e.to_string())?)?;
                let params = authority_params(&info.subject, made.days.div_ceil(365).max(1), now)?;
                let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
                self.write(name, &cert.pem(), None, Some(&made))?;
            }
        }
        self.info(name)
    }

    /// Removes a certificate and its key.
    ///
    /// # Errors
    /// If it is not there, or an authority still signs a certificate here.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        let info = self.info(name)?;
        if info.authority {
            let users: Vec<String> = self
                .list()
                .into_iter()
                .filter(|c| c.made.as_ref().and_then(|m| m.authority.as_deref()) == Some(name))
                .map(|c| c.name)
                .collect();
            if !users.is_empty() {
                return Err(format!(
                    "{name} signs {}: remove them first",
                    users.join(", ")
                ));
            }
        }
        std::fs::remove_dir_all(self.dir.join(name)).map_err(|e| e.to_string())
    }

    /// The certificates made here that end within [`RENEW_DAYS`] days.
    #[must_use]
    pub fn due(&self, now: i64) -> Vec<String> {
        self.list()
            .into_iter()
            .filter(|c| c.made.is_some() && c.not_after - now < RENEW_DAYS * 86_400)
            .map(|c| c.name)
            .collect()
    }
}

fn authority_params(
    common_name: &str,
    years: u32,
    now: i64,
) -> Result<rcgen::CertificateParams, String> {
    let mut params =
        rcgen::CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, common_name.to_owned());
    params
        .distinguished_name
        .push(rcgen::DnType::OrganizationName, "Feroxd".to_owned());
    params.serial_number = Some(serial()?);
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
        rcgen::KeyUsagePurpose::DigitalSignature,
    ];
    validity(&mut params, now, years * 365)?;
    Ok(params)
}

fn subject_name(n: &str) -> Result<rcgen::SanType, String> {
    let n = n.trim();
    if let Ok(ip) = n.parse::<std::net::IpAddr>() {
        return Ok(rcgen::SanType::IpAddress(ip));
    }
    let label = |l: &str| {
        !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let rest = n.strip_prefix("*.").unwrap_or(n);
    if n.len() > 253 || !rest.split('.').all(label) {
        return Err(format!(
            "{n:?} is not a name or an address a certificate can be for"
        ));
    }
    rcgen::string::Ia5String::try_from(n.to_ascii_lowercase())
        .map(rcgen::SanType::DnsName)
        .map_err(|e| e.to_string())
}

fn toml_text(made: &Made) -> String {
    let mut s = String::new();
    if let Some(a) = &made.authority {
        s.push_str(&format!("authority = {a:?}\n"));
    }
    s.push_str(&format!("days = {}\n", made.days));
    s
}

/// What a certificate (the first of a PEM text) says.
///
/// # Errors
/// If it is not a certificate.
pub fn read_cert(pem: &str) -> Result<Info, String> {
    use sha2::Digest;
    use x509_parser::prelude::*;
    let (_, pem) = parse_x509_pem(pem.as_bytes())
        .map_err(|_| "this is not a certificate in PEM".to_owned())?;
    let cert = pem
        .parse_x509()
        .map_err(|e| format!("the certificate cannot be read: {e}"))?;
    let cn = |n: &X509Name| {
        n.iter_common_name()
            .next()
            .and_then(|c| c.as_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let mut names = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for g in &san.value.general_names {
            match g {
                GeneralName::DNSName(d) => names.push((*d).to_owned()),
                GeneralName::IPAddress(b) => match b.len() {
                    4 => names.push(std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string()),
                    16 => {
                        let mut a = [0u8; 16];
                        a.copy_from_slice(b);
                        names.push(std::net::Ipv6Addr::from(a).to_string());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    let digest = sha2::Sha256::digest(&pem.contents);
    Ok(Info {
        name: String::new(),
        authority: cert.is_ca(),
        subject: cn(cert.subject()),
        issuer: cn(cert.issuer()),
        names,
        not_before: cert.validity().not_before.timestamp(),
        not_after: cert.validity().not_after.timestamp(),
        fingerprint: digest
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":"),
        made: None,
        has_key: false,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_000_000;

    #[test]
    fn an_authority_signs_a_certificate_that_rustls_serves_and_trusts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("certs"));
        let ca = store
            .create_authority("maison", "Autorité de la maison", 10, NOW)
            .unwrap();
        assert!(ca.authority && ca.has_key);
        assert_eq!(ca.subject, "Autorité de la maison");
        let names = vec![
            "nas.maison.lan".to_owned(),
            "192.168.1.200".to_owned(),
            "*.maison.lan".to_owned(),
        ];
        let c = store
            .create_certificate("nas", "maison", &names, 825, NOW)
            .unwrap();
        assert!(!c.authority);
        assert_eq!(c.names, names);
        assert_eq!(c.issuer, "Autorité de la maison");
        assert_eq!(c.not_after - NOW, 825 * 86_400);
        assert_eq!(
            c.made.as_ref().unwrap().authority.as_deref(),
            Some("maison")
        );
        // the key is root's only
        use std::os::unix::fs::PermissionsExt;
        let (cert, key) = store.paths("nas");
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // served by rustls, and trusted by a client that knows only the authority
        let ck = crate::tls::certified_key(
            &std::fs::read_to_string(&cert).unwrap(),
            &std::fs::read_to_string(&key).unwrap(),
        )
        .unwrap();
        assert_eq!(ck.cert.len(), 2, "the chain goes with it");
        crate::tls::tests::handshake(
            &ck,
            &std::fs::read_to_string(store.paths("maison").0).unwrap(),
            "nas.maison.lan",
        );
        assert!(
            store
                .create_certificate("nas", "maison", &names, 30, NOW)
                .is_err(),
            "name taken"
        );
        assert!(
            store
                .create_certificate("x", "maison", &names, 900, NOW)
                .is_err(),
            "too long a life"
        );
        assert!(
            store
                .create_certificate("y", "nas", &names, 30, NOW)
                .is_err(),
            "not an authority"
        );
        assert!(
            store
                .create_certificate("z", "maison", &["bad name!".to_owned()], 30, NOW)
                .is_err()
        );
        assert!(
            store.remove("maison").unwrap_err().contains("nas"),
            "it still signs nas"
        );
    }

    #[test]
    fn what_is_made_here_is_renewed_and_an_import_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("certs"));
        store.create_authority("ca", "CA", 1, NOW).unwrap();
        store
            .create_certificate("web", "ca", &["nas.local".to_owned()], 40, NOW)
            .unwrap();
        assert!(store.due(NOW).is_empty());
        let later = NOW + 20 * 86_400;
        assert_eq!(store.due(later), vec!["web".to_owned()]);
        let before = store.info("web").unwrap().fingerprint;
        let renewed = store.renew("web", later).unwrap();
        assert_ne!(renewed.fingerprint, before);
        assert_eq!(renewed.not_after, later + 40 * 86_400);
        assert!(store.due(later).is_empty());
        // an import: the certificate and its key must go together
        let (c, k) = store.paths("web");
        let cert = std::fs::read_to_string(c).unwrap();
        let key = std::fs::read_to_string(k).unwrap();
        let other_key = Key::generate().unwrap().to_pem().unwrap();
        assert!(store.import("bad", &cert, Some(&other_key)).is_err());
        assert!(
            store.import("nokey", &cert, None).is_err(),
            "a server certificate needs its key"
        );
        let imported = store.import("copy", &cert, Some(&key)).unwrap();
        assert!(imported.made.is_none() && imported.has_key);
        assert!(store.renew("copy", later).is_err(), "not made here");
        let ca_pem = std::fs::read_to_string(store.paths("ca").0).unwrap();
        assert!(
            store.import("theirs", &ca_pem, None).unwrap().authority,
            "an authority without its key"
        );
        assert!(
            check_name("../x").is_err()
                && check_name(".h").is_err()
                && check_name("nas-1.lan").is_ok()
        );
        store.remove("copy").unwrap();
        assert!(store.info("copy").is_err());
    }
}
