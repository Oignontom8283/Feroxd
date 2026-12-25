# Certificates and HTTPS

The **Certificates** page holds the certificates the NAS serves HTTPS with (the interface, WebDAV and [FTP](ftp.md)) and the
certificate authorities that sign them. Everything is done by Feroxd itself, in Rust: nothing to install.

## On a home network: an authority of the NAS

A browser trusts a certificate signed by an authority it knows. The NAS makes its own authority; each computer that
must trust the NAS installs its certificate once.

1. **New certificate authority**: a name, the name computers show for it, how many years it lives (10 by default).
   Its private key never leaves the NAS.
2. **New certificate**, signed by it: the names and addresses people type to reach the NAS, one a line
   (`nas.home.lan`, `192.168.1.200`, `nas.local`, `*.home.lan`). A browser refuses a name that is not listed.
   It lives 825 days at most (what Apple accepts) and Feroxd makes it again 30 days before its end.
3. Right-click the certificate, **Use for HTTPS**, then restart Feroxd (`systemctl restart feroxd`): HTTPS is served on
   `https_bind` (`0.0.0.0:8443` by default).
4. Select the authority, **Download**: `NAME.crt`. Install it on each computer:
   - Windows: double-click it, Install Certificate, Local Machine, "Place all certificates in the following store",
     **Trusted Root Certification Authorities**. Firefox uses Windows' list once
     `security.enterprise_roots.enabled` is on (the default on Windows).
   - macOS: double-click it (Keychain Access, System), open it, Trust, "When using this certificate": Always Trust.
   - Linux (Debian, Ubuntu): copy it to `/usr/local/share/ca-certificates/` and run `update-ca-certificates`.
     Firefox and Chrome may keep their own list: import it in their settings (Certificates, Authorities).
   - Android: Settings, Security, Encryption & credentials, Install a certificate, CA certificate.
   - iOS: open it, install the profile (Settings, General, VPN & Device Management), then turn it on in Settings,
     General, About, Certificate Trust Settings.

The fingerprint shown on the page lets you check that the file installed is the one of your NAS.

## On the Internet: a certificate of your domain

A certificate made by a public authority (Let's Encrypt, your registrar...) is trusted everywhere without installing
anything.

- **Import** it: the certificate, then the ones that vouch for it (the "full chain"), and its private key, in PEM.
  Feroxd checks that the key goes with the certificate. It does not renew it: import the new one when it is renewed.
- Or point the configuration at the files another tool renews (certbot):
  `cert = "/etc/letsencrypt/live/nas.example.org/fullchain.pem"` and
  `cert_key = "/etc/letsencrypt/live/nas.example.org/privkey.pem"`, then `feroxd reload` after each renewal.

An authority of a company can be imported too: without its key it only shows the chain; with an ECDSA P-256 key made
here it signs. Only the authorities made by Feroxd sign certificates here.

## Behind a reverse proxy

A Cloudflare tunnel, nginx or Caddy in front of the NAS serves HTTPS itself and speaks plain HTTP to the NAS:

- keep `http = "serve"` (Settings: Plain HTTP once HTTPS is served);
- give its address in `trusted_proxies` (`127.0.0.1` for a tunnel on the NAS itself): the journal and the limits on
  wrong passwords then see the address of the client, from `X-Forwarded-For`, instead of the one of the proxy.

## Settings

| Setting | Meaning |
|---|---|
| `certificate` | The certificate of the page HTTPS is served with (or `cert` and `cert_key`, files made elsewhere). |
| `https_bind` | Address and port of HTTPS (`0.0.0.0:8443`). |
| `http` | What plain HTTP (`bind`) does once HTTPS is served: `serve` the interface too, `redirect` to HTTPS, or `off`. |
| `trusted_proxies` | Addresses of reverse proxies whose `X-Forwarded-For` is believed. |

Starting or stopping HTTPS takes a restart; a certificate renewed or replaced while HTTPS runs is used from the next
connection.

## Speed

The encryption is done by the processor. On one without AES instructions (the ARMv5 of old NAS), the NAS chooses
ChaCha20-Poly1305, about four times as fast there; a client that does not know it (Windows 10 in TLS 1.2) gets AES.
Measured on a QNAP TS-219P+ over WebDAV: 10.5 MB/s from the NAS, 11 MB/s to it (31 and 27 MB/s over plain HTTP).

## Commands

| Command | What it does |
|---|---|
| `feroxd cert list` | The authorities and the certificates. |
| `feroxd cert authority NAME --common-name TEXT [--years N]` | Makes an authority. |
| `feroxd cert create NAME --authority CA --for NAME... [--days N]` | Makes a certificate (`--for` repeated). |
| `feroxd cert import NAME --cert FILE [--key FILE]` | Keeps a certificate made elsewhere. |
| `feroxd cert renew NAME`, `feroxd cert remove NAME` | Renews one made here, removes one. |
| `feroxd cert use NAME` / `--none` | HTTPS with this certificate, or none (then restart). |
