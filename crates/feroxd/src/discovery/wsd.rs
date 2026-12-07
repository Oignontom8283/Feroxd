//! WS-Discovery, the way Windows finds the computers of its network since SMB 1 and NetBIOS are gone: the machine
//! says Hello when it arrives (and Bye when it leaves) on the multicast group 239.255.255.250, port 3702, answers the
//! Probe and Resolve of the computers that look, and gives its description (its name and its workgroup) to the HTTP
//! request that follows, on port 5357. Windows Explorer then shows it in "Network", and opening it lists the shares
//! of Samba.
//!
//! The messages are those of `wsdd` (SOAP over UDP, the Devices Profile, the "pub:Computer" of Windows). They are
//! small and fixed: they are written as text, and the few values read from the requests (the action, the identifier of
//! the message, the address asked for) are found by their tag. IPv4 only.

use super::{Advert, Iface};
use crate::api::Shared;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub const PORT: u16 = 3702;
/// The port of the description.
pub const HTTP_PORT: u16 = 5357;
const MULTICAST_TO: &str = "urn:schemas-xmlsoap-org:ws:2005:04:discovery";
const ANONYMOUS: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous";
const DISCOVERY: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";
const GET: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer/Get";
const GET_RESPONSE: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer/GetResponse";
const TYPES: &str = "wsdp:Device pub:Computer";
/// The largest request read.
const MAX_REQUEST: usize = 32 * 1024;

/// What the messages are made of.
pub struct Identity {
    /// The UUID of this machine.
    pub uuid: String,
    host: RwLock<String>,
    workgroup: RwLock<String>,
    /// The sequence of the messages of this run (SOAP over UDP).
    instance: u64,
    sequence: String,
    number: AtomicU32,
}

impl Identity {
    #[must_use]
    pub fn new(uuid: String) -> Self {
        let instance = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_secs());
        Self {
            uuid,
            host: RwLock::new(String::new()),
            workgroup: RwLock::new(String::new()),
            instance,
            sequence: super::random_uuid(),
            number: AtomicU32::new(1),
        }
    }

    fn set(&self, advert: &Advert) {
        if let Ok(mut h) = self.host.write() {
            *h = advert.host.to_uppercase();
        }
        if let Ok(mut w) = self.workgroup.write() {
            *w = advert.workgroup.to_uppercase();
        }
    }

    fn host(&self) -> String {
        self.host.read().map(|h| h.clone()).unwrap_or_default()
    }

    fn endpoint(&self) -> String {
        format!(
            "<wsa:EndpointReference><wsa:Address>urn:uuid:{}</wsa:Address></wsa:EndpointReference>",
            self.uuid
        )
    }

    fn xaddrs(&self, iface: Iface) -> String {
        format!("http://{}:{HTTP_PORT}/{}", iface.addr, self.uuid)
    }

    /// A whole message. `sequenced`: a message of the discovery, which carries the sequence of this run.
    fn envelope(
        &self,
        to: &str,
        action: &str,
        relates: Option<&str>,
        sequenced: bool,
        body: &str,
    ) -> String {
        let relates = relates
            .map(|r| format!("<wsa:RelatesTo>{}</wsa:RelatesTo>", escape(r)))
            .unwrap_or_default();
        let sequence = if sequenced {
            format!(
                "<wsd:AppSequence InstanceId=\"{}\" SequenceId=\"urn:uuid:{}\" MessageNumber=\"{}\"/>",
                self.instance,
                self.sequence,
                self.number.fetch_add(1, Ordering::Relaxed)
            )
        } else {
            String::new()
        };
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
xmlns:wsd=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:wsx=\"http://schemas.xmlsoap.org/ws/2004/09/mex\" \
xmlns:wsdp=\"http://schemas.xmlsoap.org/ws/2006/02/devprof\" \
xmlns:pnpx=\"http://schemas.microsoft.com/windows/pnpx/2005/10\" \
xmlns:pub=\"http://schemas.microsoft.com/windows/pub/2005/07\">\
<soap:Header><wsa:To>{to}</wsa:To><wsa:Action>{action}</wsa:Action>\
<wsa:MessageID>urn:uuid:{}</wsa:MessageID>{relates}{sequence}</soap:Header>\
<soap:Body>{body}</soap:Body></soap:Envelope>",
            super::random_uuid()
        )
    }

    #[must_use]
    pub fn hello(&self, iface: Iface) -> String {
        let body = format!(
            "<wsd:Hello>{}<wsd:Types>{TYPES}</wsd:Types><wsd:XAddrs>{}</wsd:XAddrs>\
<wsd:MetadataVersion>1</wsd:MetadataVersion></wsd:Hello>",
            self.endpoint(),
            self.xaddrs(iface)
        );
        self.envelope(
            MULTICAST_TO,
            &format!("{DISCOVERY}/Hello"),
            None,
            true,
            &body,
        )
    }

    #[must_use]
    pub fn bye(&self) -> String {
        let body = format!("<wsd:Bye>{}</wsd:Bye>", self.endpoint());
        self.envelope(MULTICAST_TO, &format!("{DISCOVERY}/Bye"), None, true, &body)
    }

    /// The answer to a message received on the network of `iface`, if it asks for this machine.
    #[must_use]
    pub fn reply(&self, request: &str, iface: Iface) -> Option<String> {
        let action = tag(request, "Action")?;
        let id = tag(request, "MessageID")?;
        if action == format!("{DISCOVERY}/Probe") {
            let types = tag(request, "Types").unwrap_or("");
            let wanted = types.split_whitespace().all(|t| {
                let local = t.rsplit(':').next().unwrap_or(t);
                local == "Device" || local == "Computer"
            });
            if !wanted {
                return None;
            }
            let body = format!(
                "<wsd:ProbeMatches><wsd:ProbeMatch>{}<wsd:Types>{TYPES}</wsd:Types>\
<wsd:MetadataVersion>1</wsd:MetadataVersion></wsd:ProbeMatch></wsd:ProbeMatches>",
                self.endpoint()
            );
            return Some(self.envelope(
                ANONYMOUS,
                &format!("{DISCOVERY}/ProbeMatches"),
                Some(id),
                true,
                &body,
            ));
        }
        if action == format!("{DISCOVERY}/Resolve") {
            if tag(request, "Address")? != format!("urn:uuid:{}", self.uuid) {
                return None;
            }
            let body = format!(
                "<wsd:ResolveMatches><wsd:ResolveMatch>{}<wsd:Types>{TYPES}</wsd:Types>\
<wsd:XAddrs>{}</wsd:XAddrs><wsd:MetadataVersion>1</wsd:MetadataVersion></wsd:ResolveMatch></wsd:ResolveMatches>",
                self.endpoint(),
                self.xaddrs(iface)
            );
            return Some(self.envelope(
                ANONYMOUS,
                &format!("{DISCOVERY}/ResolveMatches"),
                Some(id),
                true,
                &body,
            ));
        }
        None
    }

    /// The description of the machine, for the HTTP request `Get`.
    #[must_use]
    pub fn metadata(&self, request: &str) -> Option<String> {
        if tag(request, "Action")? != GET {
            return None;
        }
        let id = tag(request, "MessageID")?;
        let host = escape(&self.host());
        let workgroup = escape(&self.workgroup.read().map(|w| w.clone()).unwrap_or_default());
        let uuid = &self.uuid;
        let devprof = "http://schemas.xmlsoap.org/ws/2006/02/devprof";
        let body = format!(
            "<wsx:Metadata>\
<wsx:MetadataSection Dialect=\"{devprof}/ThisDevice\"><wsdp:ThisDevice>\
<wsdp:FriendlyName>WSD Device {host}</wsdp:FriendlyName><wsdp:FirmwareVersion>1.0</wsdp:FirmwareVersion>\
<wsdp:SerialNumber>1</wsdp:SerialNumber></wsdp:ThisDevice></wsx:MetadataSection>\
<wsx:MetadataSection Dialect=\"{devprof}/ThisModel\"><wsdp:ThisModel><wsdp:Manufacturer>Feroxd</wsdp:Manufacturer>\
<wsdp:ModelName>Feroxd</wsdp:ModelName><pnpx:DeviceCategory>Computers</pnpx:DeviceCategory></wsdp:ThisModel>\
</wsx:MetadataSection>\
<wsx:MetadataSection Dialect=\"{devprof}/Relationship\"><wsdp:Relationship Type=\"{devprof}/host\"><wsdp:Host>\
{}<wsdp:Types>pub:Computer</wsdp:Types><wsdp:ServiceId>urn:uuid:{uuid}</wsdp:ServiceId>\
<pub:Computer>{host}/Workgroup:{workgroup}</pub:Computer></wsdp:Host></wsdp:Relationship></wsx:MetadataSection>\
</wsx:Metadata>",
            self.endpoint()
        );
        Some(self.envelope(ANONYMOUS, GET_RESPONSE, Some(id), false, &body))
    }
}

/// The text of the first element of this local name (whatever its prefix), trimmed.
fn tag<'a>(xml: &'a str, local: &str) -> Option<&'a str> {
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let end = after.find('>')?;
        let head = &after[..end];
        rest = &after[end + 1..];
        if head.starts_with(['/', '?', '!']) {
            continue;
        }
        let name = head
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if name.rsplit(':').next() != Some(local) {
            continue;
        }
        if head.ends_with('/') {
            return Some("");
        }
        let close = rest.find("</")?;
        return Some(rest[..close].trim());
    }
    None
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

struct Live {
    socket: UdpSocket,
    ifaces: Vec<Iface>,
    host: String,
    /// Stops the HTTP server.
    stop_http: Option<tokio::sync::oneshot::Sender<()>>,
    /// The identifiers of the messages already answered (a request is sent several times).
    seen: VecDeque<String>,
}

impl Live {
    async fn multicast(&self, message: impl Fn(Iface) -> String) {
        // SOAP over UDP: a multicast message is sent four times
        for round in 0..4 {
            for iface in &self.ifaces {
                super::send_multicast(
                    &self.socket,
                    *iface,
                    GROUP,
                    PORT,
                    message(*iface).as_bytes(),
                )
                .await;
            }
            if round < 3 {
                tokio::time::sleep(Duration::from_millis(100 + 50 * round)).await;
            }
        }
    }

    async fn stop(mut self, identity: &Identity) {
        let bye = identity.bye();
        self.multicast(|_| bye.clone()).await;
        if let Some(stop) = self.stop_http.take() {
            let _ = stop.send(());
        }
    }

    async fn handle(&mut self, identity: &Identity, packet: &[u8], from: SocketAddr) {
        let SocketAddr::V4(from) = from else {
            return;
        };
        let Some(iface) = self.ifaces.iter().copied().find(|i| i.holds(*from.ip())) else {
            return;
        };
        if packet.len() > MAX_REQUEST {
            return;
        }
        let request = String::from_utf8_lossy(packet);
        let Some(id) = tag(&request, "MessageID") else {
            return;
        };
        if self.seen.iter().any(|s| s == id) {
            return;
        }
        if self.seen.len() >= 64 {
            self.seen.pop_front();
        }
        self.seen.push_back(id.to_owned());
        if let Some(reply) = identity.reply(&request, iface) {
            // a unicast message is sent twice
            for round in 0..2 {
                let _ = self.socket.send_to(reply.as_bytes(), from).await;
                if round == 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }
}

/// The HTTP server of the description, until `stop`.
async fn serve_http(
    identity: Arc<Identity>,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> std::io::Result<()> {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, HTTP_PORT)).await?;
    let path = format!("/{}", identity.uuid);
    let app = axum::Router::new()
        .route(
            &path,
            axum::routing::post(move |body: String| async move {
                match identity.metadata(&body) {
                    Some(answer) => {
                        ([(header::CONTENT_TYPE, "application/soap+xml")], answer).into_response()
                    }
                    None => StatusCode::BAD_REQUEST.into_response(),
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST));
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = stop.await;
        })
        .await
}

/// Runs WS-Discovery: `advert` says what to announce (None: nothing, the sockets are closed).
pub async fn run(state: Shared, mut advert: watch::Receiver<Option<Advert>>, uuid: String) {
    let identity = Arc::new(Identity::new(uuid));
    let mut live: Option<Live> = None;
    let mut failed = false;
    let shutdown = crate::serve::shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        let wanted = advert.borrow_and_update().clone();
        match wanted {
            None => {
                if let Some(l) = live.take() {
                    l.stop(&identity).await;
                    state.journal.info("discovery", "WS-Discovery stopped");
                }
            }
            Some(a) => {
                identity.set(&a);
                if live
                    .as_ref()
                    .is_some_and(|l| l.ifaces != a.ifaces || l.host != a.host)
                {
                    if let Some(l) = live.take() {
                        l.stop(&identity).await;
                    }
                }
                if live.is_none() {
                    match super::multicast_socket(GROUP, PORT, &a.ifaces) {
                        Ok(socket) => {
                            failed = false;
                            let (stop_http, stopped) = tokio::sync::oneshot::channel();
                            let (journal_state, served) = (state.clone(), identity.clone());
                            tokio::spawn(async move {
                                if let Err(e) = serve_http(served, stopped).await {
                                    journal_state.journal.warn(
                                        "discovery",
                                        &format!("WS-Discovery: port {HTTP_PORT}: {e}"),
                                    );
                                }
                            });
                            let l = Live {
                                socket,
                                ifaces: a.ifaces.clone(),
                                host: a.host.clone(),
                                stop_http: Some(stop_http),
                                seen: VecDeque::new(),
                            };
                            l.multicast(|iface| identity.hello(iface)).await;
                            state.journal.info(
                                "discovery",
                                &format!(
                                    "WS-Discovery: this machine is in the Windows network as {}",
                                    a.host
                                ),
                            );
                            live = Some(l);
                        }
                        Err(e) => {
                            if !failed {
                                state
                                    .journal
                                    .warn("discovery", &format!("WS-Discovery cannot start: {e}"));
                            }
                            failed = true;
                        }
                    }
                }
            }
        }
        loop {
            let event = tokio::select! {
                changed = advert.changed() => Event::Changed(changed.is_ok()),
                packet = receive(live.as_ref()) => Event::Packet(packet),
                () = &mut shutdown => Event::Stop,
            };
            match event {
                Event::Changed(true) => break,
                Event::Changed(false) | Event::Stop => {
                    if let Some(l) = live.take() {
                        l.stop(&identity).await;
                    }
                    return;
                }
                Event::Packet(Some((packet, from))) => {
                    if let Some(l) = live.as_mut() {
                        l.handle(&identity, &packet, from).await;
                    }
                }
                Event::Packet(None) => {}
            }
        }
    }
}

enum Event {
    Changed(bool),
    Packet(Option<(Vec<u8>, SocketAddr)>),
    Stop,
}

async fn receive(live: Option<&Live>) -> Option<(Vec<u8>, SocketAddr)> {
    let Some(l) = live else {
        return std::future::pending().await;
    };
    let mut buf = vec![0u8; MAX_REQUEST + 1];
    let (n, from) = l.socket.recv_from(&mut buf).await.ok()?;
    buf.truncate(n);
    Some((buf, from))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        let i = Identity::new("11111111-2222-5333-8444-555555555555".into());
        i.set(&Advert {
            host: "nas".into(),
            ifaces: vec![],
            offers: vec![],
            workgroup: "Maison".into(),
        });
        i
    }

    const IFACE: Iface = Iface {
        addr: Ipv4Addr::new(192, 168, 1, 200),
        prefix: 24,
    };

    fn request(action: &str, body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"x\" xmlns:a=\"y\" xmlns:d=\"z\"><s:Header>\
<a:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</a:To><a:Action>{action}</a:Action>\
<a:MessageID>urn:uuid:abc</a:MessageID></s:Header><s:Body>{body}</s:Body></s:Envelope>"
        )
    }

    #[test]
    fn tags_are_found_whatever_their_prefix() {
        let r = request(
            "A",
            "<d:Probe><d:Types>d:Device</d:Types><d:Scopes/></d:Probe>",
        );
        assert_eq!(tag(&r, "Action"), Some("A"));
        assert_eq!(tag(&r, "Types"), Some("d:Device"));
        assert_eq!(tag(&r, "Scopes"), Some(""));
        assert_eq!(tag(&r, "Missing"), None);
    }

    #[test]
    fn a_probe_for_devices_is_answered_and_others_are_not() {
        let i = identity();
        let probe = |types: &str| {
            request(
                &format!("{DISCOVERY}/Probe"),
                &format!("<d:Probe><d:Types>{types}</d:Types></d:Probe>"),
            )
        };
        let answer = i.reply(&probe("wsdp:Device"), IFACE).unwrap();
        assert!(answer.contains("ProbeMatches</wsa:Action>"), "{answer}");
        assert!(answer.contains("<wsa:RelatesTo>urn:uuid:abc</wsa:RelatesTo>"));
        assert!(answer.contains("urn:uuid:11111111-2222-5333-8444-555555555555"));
        assert!(i.reply(&probe(""), IFACE).is_some());
        assert!(i.reply(&probe("wprt:PrintDeviceType"), IFACE).is_none());
    }

    #[test]
    fn a_resolve_of_this_machine_gives_the_address_of_its_description() {
        let i = identity();
        let resolve = |uuid: &str| {
            request(
                &format!("{DISCOVERY}/Resolve"),
                &format!(
                    "<d:Resolve><a:EndpointReference><a:Address>urn:uuid:{uuid}</a:Address></a:EndpointReference></d:Resolve>"
                ),
            )
        };
        let answer = i
            .reply(&resolve("11111111-2222-5333-8444-555555555555"), IFACE)
            .unwrap();
        assert!(answer.contains("<wsd:XAddrs>http://192.168.1.200:5357/11111111-2222-5333-8444-555555555555</wsd:XAddrs>"));
        assert!(i.reply(&resolve("other"), IFACE).is_none());
    }

    #[test]
    fn the_description_names_the_computer_and_its_workgroup() {
        let i = identity();
        let m = i.metadata(&request(GET, "")).unwrap();
        assert!(
            m.contains("<pub:Computer>NAS/Workgroup:MAISON</pub:Computer>"),
            "{m}"
        );
        assert!(m.contains("GetResponse</wsa:Action>"));
        assert!(!m.contains("AppSequence"));
        assert!(i.metadata(&request("other", "")).is_none());
        assert!(i.hello(IFACE).contains("AppSequence"));
    }
}
