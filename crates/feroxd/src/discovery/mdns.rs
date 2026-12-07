//! The multicast DNS responder (RFC 6762) with the service discovery of RFC 6763: `NAME.local` gives the addresses of
//! the machine, and the services of the shares are listed (`_smb._tcp`, `_sftp-ssh._tcp`, `_webdav(s)._tcp`).
//!
//! What it does: it answers the questions it holds records for (by multicast, by unicast when the asker wants it, the
//! old way to a resolver that is not on port 5353), announces its records when they appear or change (twice, a
//! second apart) and says goodbye (a time to live of zero) to those that go away, and to all of them when it stops.
//! Only packets from the networks of the machine are answered.
//!
//! What it does not do (yet): probing for a name another machine already uses, the suppression of answers the asker
//! already knows, IPv6.

use super::dns::{self, Data, Question, Record};
use super::{Advert, Iface};
use crate::api::Shared;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::watch;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const PORT: u16 = 5353;
/// How long the records of the machine itself (addresses, ports) are kept by the others.
const HOST_TTL: u32 = 120;
/// And the others.
const OTHER_TTL: u32 = 4500;
const SERVICES: &str = "_services._dns-sd._udp.local";

/// The records of what the machine announces.
#[must_use]
pub fn records(advert: &Advert) -> Vec<Record> {
    let host = format!("{}.local", advert.host);
    let mut out = Vec::new();
    for iface in &advert.ifaces {
        out.push(Record {
            name: host.clone(),
            data: Data::A(iface.addr),
            ttl: HOST_TTL,
            unique: true,
        });
        let [a, b, c, d] = iface.addr.octets();
        out.push(Record {
            name: format!("{d}.{c}.{b}.{a}.in-addr.arpa"),
            data: Data::Ptr(host.clone()),
            ttl: HOST_TTL,
            unique: true,
        });
    }
    for offer in &advert.offers {
        let kind = format!("{}.local", offer.kind);
        let instance = format!("{}.{kind}", advert.host);
        let listed = Record {
            name: SERVICES.to_owned(),
            data: Data::Ptr(kind.clone()),
            ttl: OTHER_TTL,
            unique: false,
        };
        if !out.contains(&listed) {
            out.push(listed);
        }
        out.push(Record {
            name: kind,
            data: Data::Ptr(instance.clone()),
            ttl: OTHER_TTL,
            unique: false,
        });
        out.push(Record {
            name: instance.clone(),
            data: Data::Srv {
                port: offer.port,
                target: host.clone(),
            },
            ttl: HOST_TTL,
            unique: true,
        });
        out.push(Record {
            name: instance,
            data: Data::Txt(offer.txt.clone()),
            ttl: OTHER_TTL,
            unique: true,
        });
    }
    out
}

/// The answers to questions, and the records that go with them (RFC 6763, 12): an instance comes with its SRV and
/// TXT, a SRV with the addresses of its machine.
#[must_use]
pub fn answer(records: &[Record], questions: &[Question]) -> (Vec<Record>, Vec<Record>) {
    let mut answers: Vec<Record> = Vec::new();
    for q in questions {
        for r in records.iter().filter(|r| r.answers(&q.name, q.qtype)) {
            if !answers.contains(r) {
                answers.push(r.clone());
            }
        }
    }
    let mut extra: Vec<Record> = Vec::new();
    let add = |name: &str, types: &[u16], extra: &mut Vec<Record>| {
        for r in records
            .iter()
            .filter(|r| types.contains(&r.rtype()) && r.name.eq_ignore_ascii_case(name))
        {
            if !answers.contains(r) && !extra.contains(r) {
                extra.push(r.clone());
            }
        }
    };
    for r in &answers {
        match &r.data {
            Data::Ptr(to) if !r.name.ends_with(".arpa") => {
                add(to, &[dns::SRV, dns::TXT], &mut extra)
            }
            _ => {}
        }
    }
    let targets: Vec<String> = answers
        .iter()
        .chain(extra.iter())
        .filter_map(|r| match &r.data {
            Data::Srv { target, .. } => Some(target.clone()),
            _ => None,
        })
        .collect();
    for t in targets {
        add(&t, &[dns::A], &mut extra);
    }
    (answers, extra)
}

struct Live {
    socket: UdpSocket,
    ifaces: Vec<Iface>,
    records: Vec<Record>,
}

impl Live {
    async fn multicast(&self, records: &[Record]) {
        if records.is_empty() {
            return;
        }
        let bytes = dns::response(0, &[], records, &[], false);
        for iface in &self.ifaces {
            super::send_multicast(&self.socket, *iface, GROUP, PORT, &bytes).await;
        }
    }

    async fn goodbye(&self, records: &[Record]) {
        let gone: Vec<Record> = records
            .iter()
            .cloned()
            .map(|mut r| {
                r.ttl = 0;
                r
            })
            .collect();
        self.multicast(&gone).await;
    }

    /// Answers one packet.
    async fn handle(&self, packet: &[u8], from: SocketAddr) {
        let SocketAddr::V4(from) = from else {
            return;
        };
        if !self.ifaces.iter().any(|i| i.holds(*from.ip())) {
            return;
        }
        let Some(message) = dns::parse(packet) else {
            return;
        };
        if message.response || message.questions.is_empty() {
            return;
        }
        let (answers, extra) = answer(&self.records, &message.questions);
        if answers.is_empty() {
            return;
        }
        let legacy = from.port() != PORT;
        if legacy || message.questions.iter().all(|q| q.unicast) {
            let bytes = dns::response(message.id, &message.questions, &answers, &extra, legacy);
            let _ = self.socket.send_to(&bytes, from).await;
        } else {
            let bytes = dns::response(0, &[], &answers, &extra, false);
            for iface in self.ifaces.iter().filter(|i| i.holds(*from.ip())) {
                super::send_multicast(&self.socket, *iface, GROUP, PORT, &bytes).await;
            }
        }
    }
}

/// Runs the responder: `advert` says what to announce (None: nothing, the socket is closed).
pub async fn run(state: Shared, mut advert: watch::Receiver<Option<Advert>>) {
    let mut live: Option<Live> = None;
    let mut failed = false;
    let shutdown = crate::serve::shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        let wanted = advert.borrow_and_update().clone();
        match wanted {
            None => {
                if let Some(l) = live.take() {
                    l.goodbye(&l.records).await;
                    state.journal.info("discovery", "multicast DNS stopped");
                }
            }
            Some(a) => {
                if live.as_ref().is_some_and(|l| l.ifaces != a.ifaces) {
                    if let Some(l) = live.take() {
                        l.goodbye(&l.records).await;
                    }
                }
                if live.is_none() {
                    match super::multicast_socket(GROUP, PORT, &a.ifaces) {
                        Ok(socket) => {
                            failed = false;
                            state.journal.info(
                                "discovery",
                                &format!("multicast DNS: this machine answers as {}.local", a.host),
                            );
                            live = Some(Live {
                                socket,
                                ifaces: a.ifaces.clone(),
                                records: Vec::new(),
                            });
                        }
                        Err(e) => {
                            if !failed {
                                state
                                    .journal
                                    .warn("discovery", &format!("multicast DNS cannot start: {e}"));
                            }
                            failed = true;
                        }
                    }
                }
                if let Some(l) = live.as_mut() {
                    let now = records(&a);
                    if now != l.records {
                        let gone: Vec<Record> = l
                            .records
                            .iter()
                            .filter(|r| !now.contains(r))
                            .cloned()
                            .collect();
                        l.goodbye(&gone).await;
                        l.records = now;
                        l.multicast(&l.records).await;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        l.multicast(&l.records).await;
                    }
                }
            }
        }
        loop {
            // the futures of a select borrow `live`: what to do is decided once they are dropped
            let event = tokio::select! {
                changed = advert.changed() => Event::Changed(changed.is_ok()),
                packet = receive(live.as_ref()) => Event::Packet(packet),
                () = &mut shutdown => Event::Stop,
            };
            match event {
                Event::Changed(true) => break,
                Event::Changed(false) | Event::Stop => {
                    if let Some(l) = live.take() {
                        l.goodbye(&l.records).await;
                    }
                    return;
                }
                Event::Packet(Some((packet, from))) => {
                    if let Some(l) = &live {
                        l.handle(&packet, from).await;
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

/// The next packet (never, without a socket).
async fn receive(live: Option<&Live>) -> Option<(Vec<u8>, SocketAddr)> {
    let Some(l) = live else {
        return std::future::pending().await;
    };
    let mut buf = vec![0u8; 9000];
    let (n, from) = l.socket.recv_from(&mut buf).await.ok()?;
    buf.truncate(n);
    Some((buf, from))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::discovery::Offer;

    fn advert() -> Advert {
        Advert {
            host: "nas".into(),
            ifaces: vec![Iface {
                addr: Ipv4Addr::new(192, 168, 1, 200),
                prefix: 24,
            }],
            offers: vec![Offer {
                kind: "_smb._tcp",
                port: 445,
                txt: vec![],
            }],
            workgroup: "WORKGROUP".into(),
        }
    }

    fn q(name: &str, qtype: u16) -> Question {
        Question {
            name: name.into(),
            qtype,
            unicast: false,
        }
    }

    #[test]
    fn the_address_of_the_machine_is_given_for_its_name() {
        let recs = records(&advert());
        let (a, extra) = answer(&recs, &[q("NAS.local", dns::A)]);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].data, Data::A(Ipv4Addr::new(192, 168, 1, 200)));
        assert!(extra.is_empty());
        let (a, _) = answer(&recs, &[q("200.1.168.192.in-addr.arpa", dns::PTR)]);
        assert_eq!(a[0].data, Data::Ptr("nas.local".into()));
        assert!(answer(&recs, &[q("other.local", dns::A)]).0.is_empty());
    }

    #[test]
    fn browsing_a_service_gives_the_instance_with_its_port_and_address() {
        let recs = records(&advert());
        let (a, extra) = answer(&recs, &[q("_smb._tcp.local", dns::PTR)]);
        assert_eq!(
            a,
            vec![Record {
                name: "_smb._tcp.local".into(),
                data: Data::Ptr("nas._smb._tcp.local".into()),
                ttl: OTHER_TTL,
                unique: false
            }]
        );
        let kinds: Vec<u16> = extra.iter().map(Record::rtype).collect();
        assert_eq!(kinds, vec![dns::SRV, dns::TXT, dns::A]);
        let (a, _) = answer(&recs, &[q(SERVICES, dns::PTR)]);
        assert_eq!(a[0].data, Data::Ptr("_smb._tcp.local".into()));
    }
}
