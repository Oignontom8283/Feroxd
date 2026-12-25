//! The little of DNS that multicast DNS needs (RFC 1035, RFC 6762): reading the questions of a query, writing a
//! response with A, PTR, TXT and SRV records. Names are written without compression (the messages stay small);
//! compressed names of the queries are read, with a limit on the jumps so that a crafted packet cannot loop.

use std::net::Ipv4Addr;

pub const A: u16 = 1;
pub const PTR: u16 = 12;
pub const TXT: u16 = 16;
pub const SRV: u16 = 33;
pub const ANY: u16 = 255;
const IN: u16 = 1;
/// In a question: the answer may come by unicast. In a record: the cache-flush bit (the record is unique).
const TOP_BIT: u16 = 0x8000;

/// A question of a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub name: String,
    pub qtype: u16,
    /// The asker would take a unicast answer (the QU bit).
    pub unicast: bool,
}

/// A query (or a response, which the responder ignores).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: u16,
    pub response: bool,
    pub questions: Vec<Question>,
}

/// What a record holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Data {
    A(Ipv4Addr),
    Ptr(String),
    Txt(Vec<String>),
    Srv { port: u16, target: String },
}

/// A record of the responder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub data: Data,
    pub ttl: u32,
    /// Only this machine answers for it (A, SRV, TXT): sent with the cache-flush bit.
    pub unique: bool,
}

impl Record {
    #[must_use]
    pub fn rtype(&self) -> u16 {
        match self.data {
            Data::A(_) => A,
            Data::Ptr(_) => PTR,
            Data::Txt(_) => TXT,
            Data::Srv { .. } => SRV,
        }
    }

    /// Does it answer a question of this name and type?
    #[must_use]
    pub fn answers(&self, name: &str, qtype: u16) -> bool {
        (qtype == ANY || qtype == self.rtype()) && self.name.eq_ignore_ascii_case(name)
    }
}

fn u16_at(buf: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*buf.get(at)?, *buf.get(at + 1)?]))
}

/// Reads a name at `at`; gives it and where what follows it begins.
fn read_name(buf: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut after = None;
    let mut jumps = 0;
    loop {
        let len = *buf.get(at)? as usize;
        if len & 0xC0 == 0xC0 {
            let to = (u16_at(buf, at)? & 0x3FFF) as usize;
            after.get_or_insert(at + 2);
            jumps += 1;
            if jumps > 32 {
                return None;
            }
            at = to;
            continue;
        }
        if len & 0xC0 != 0 {
            return None;
        }
        if len == 0 {
            return Some((name, after.unwrap_or(at + 1)));
        }
        let label = buf.get(at + 1..at + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(label));
        if name.len() > 255 {
            return None;
        }
        at += 1 + len;
    }
}

/// Reads the header and the questions of a message.
#[must_use]
pub fn parse(buf: &[u8]) -> Option<Message> {
    let id = u16_at(buf, 0)?;
    let flags = u16_at(buf, 2)?;
    let count = u16_at(buf, 4)?;
    let mut at = 12;
    let mut questions = Vec::new();
    for _ in 0..count.min(64) {
        let (name, next) = read_name(buf, at)?;
        let qtype = u16_at(buf, next)?;
        let class = u16_at(buf, next + 2)?;
        at = next + 4;
        if class & !TOP_BIT == IN || class & !TOP_BIT == 255 {
            questions.push(Question {
                name,
                qtype,
                unicast: class & TOP_BIT != 0,
            });
        }
    }
    Some(Message {
        id,
        response: flags & 0x8000 != 0,
        questions,
    })
}

/// The records of a response (answers, authority and additional together). What cannot be read ends the list; the
/// kinds that are not used here are left out.
#[must_use]
pub fn records(buf: &[u8]) -> Vec<Record> {
    let mut out = Vec::new();
    let _ = read_records(buf, &mut out);
    out
}

fn read_records(buf: &[u8], out: &mut Vec<Record>) -> Option<()> {
    let count = |at| u16_at(buf, at).map(usize::from);
    let mut at = 12;
    for _ in 0..count(4)?.min(64) {
        at = read_name(buf, at)?.1 + 4;
    }
    for _ in 0..(count(6)? + count(8)? + count(10)?).min(256) {
        let (name, next) = read_name(buf, at)?;
        let (rtype, class) = (u16_at(buf, next)?, u16_at(buf, next + 2)?);
        let ttl = u32::from_be_bytes(buf.get(next + 4..next + 8)?.try_into().ok()?);
        let start = next + 10;
        let end = start + usize::from(u16_at(buf, next + 8)?);
        let raw = buf.get(start..end)?;
        at = end;
        let data = match rtype {
            A => <[u8; 4]>::try_from(raw).ok().map(|ip| Data::A(ip.into())),
            PTR => read_name(buf, start).map(|(to, _)| Data::Ptr(to)),
            SRV => u16_at(buf, start + 4).and_then(|port| {
                read_name(buf, start + 6).map(|(target, _)| Data::Srv { port, target })
            }),
            TXT => {
                let (mut items, mut rest) = (Vec::new(), raw);
                while let Some((len, tail)) = rest.split_first() {
                    let len = usize::from(*len).min(tail.len());
                    items.push(String::from_utf8_lossy(&tail[..len]).into_owned());
                    rest = &tail[len..];
                }
                Some(Data::Txt(items))
            }
            _ => None,
        };
        if let Some(data) = data {
            out.push(Record {
                name,
                data,
                ttl,
                unique: class & TOP_BIT != 0,
            });
        }
    }
    Some(())
}

/// A query for the records of `qtype` of each name. `recurse`: asked of an ordinary DNS server, not of the network.
#[must_use]
pub fn query(id: u16, names: &[String], qtype: u16, recurse: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(if recurse { 0x0100u16 } else { 0 }).to_be_bytes());
    out.extend_from_slice(&(names.len().min(64) as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    for name in names.iter().take(64) {
        write_name(&mut out, name);
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&IN.to_be_bytes());
    }
    out
}

fn write_name(out: &mut Vec<u8>, name: &str) {
    for label in name.split('.').filter(|l| !l.is_empty()) {
        let bytes = &label.as_bytes()[..label.len().min(63)];
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
    out.push(0);
}

fn write_record(out: &mut Vec<u8>, r: &Record, legacy: bool) {
    write_name(out, &r.name);
    out.extend_from_slice(&r.rtype().to_be_bytes());
    // a legacy resolver (not on port 5353) does not know the cache-flush bit
    let class = if r.unique && !legacy {
        IN | TOP_BIT
    } else {
        IN
    };
    out.extend_from_slice(&class.to_be_bytes());
    let ttl = if legacy { r.ttl.min(10) } else { r.ttl };
    out.extend_from_slice(&ttl.to_be_bytes());
    let mut data = Vec::new();
    match &r.data {
        Data::A(ip) => data.extend_from_slice(&ip.octets()),
        Data::Ptr(to) => write_name(&mut data, to),
        Data::Txt(items) => {
            if items.is_empty() {
                data.push(0);
            }
            for item in items {
                let bytes = &item.as_bytes()[..item.len().min(255)];
                data.push(bytes.len() as u8);
                data.extend_from_slice(bytes);
            }
        }
        Data::Srv { port, target } => {
            data.extend_from_slice(&[0, 0, 0, 0]);
            data.extend_from_slice(&port.to_be_bytes());
            write_name(&mut data, target);
        }
    }
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(&data);
}

/// A response. `legacy`: the answer to a resolver that is not on port 5353 (its id and its questions are sent back,
/// the records last ten seconds at most).
#[must_use]
pub fn response(
    id: u16,
    questions: &[Question],
    answers: &[Record],
    additional: &[Record],
    legacy: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(&(if legacy { id } else { 0 }).to_be_bytes());
    // a response, with authority
    out.extend_from_slice(&0x8400u16.to_be_bytes());
    let asked: &[Question] = if legacy { questions } else { &[] };
    for n in [asked.len(), answers.len(), 0, additional.len()] {
        out.extend_from_slice(&(n.min(u16::MAX as usize) as u16).to_be_bytes());
    }
    for q in asked {
        write_name(&mut out, &q.name);
        out.extend_from_slice(&q.qtype.to_be_bytes());
        out.extend_from_slice(&IN.to_be_bytes());
    }
    for r in answers {
        write_record(&mut out, r, legacy);
    }
    for r in additional {
        write_record(&mut out, r, legacy);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn query(name: &str, qtype: u16, qu: bool) -> Vec<u8> {
        let mut out = vec![0x12, 0x34, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        write_name(&mut out, name);
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&(if qu { 0x8001u16 } else { 1 }).to_be_bytes());
        out
    }

    #[test]
    fn the_records_of_a_response_are_read_back() {
        let list = vec![
            Record { name: "nas.local".into(), data: Data::A(Ipv4Addr::new(192, 168, 1, 2)), ttl: 120, unique: true },
            Record { name: "_smb._tcp.local".into(), data: Data::Ptr("nas._smb._tcp.local".into()), ttl: 120, unique: false },
            Record { name: "nas._smb._tcp.local".into(), data: Data::Txt(vec!["model=X".into()]), ttl: 120, unique: true },
            Record { name: "nas._smb._tcp.local".into(), data: Data::Srv { port: 445, target: "nas.local".into() }, ttl: 120, unique: true },
        ];
        let bytes = response(0, &[], &list, &[], false);
        assert_eq!(records(&bytes), list);
        // cut anywhere, it is never more than the records that are whole
        for n in 0..bytes.len() {
            assert!(records(&bytes[..n]).len() < list.len());
        }
        let asked = parse(&super::query(7, &["_http._tcp.local".into()], PTR, false)).unwrap();
        assert_eq!((asked.id, asked.questions.len()), (7, 1));
    }

    #[test]
    fn a_question_is_read_with_its_unicast_bit() {
        let m = parse(&query("_smb._tcp.local", PTR, true)).unwrap();
        assert_eq!(m.id, 0x1234);
        assert!(!m.response);
        assert_eq!(
            m.questions,
            vec![Question {
                name: "_smb._tcp.local".into(),
                qtype: PTR,
                unicast: true
            }]
        );
    }

    #[test]
    fn compressed_names_are_followed_and_loops_are_refused() {
        // two questions, the second one points into the first ("local")
        let mut buf = vec![0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        write_name(&mut buf, "nas.local");
        buf.extend_from_slice(&[0, 1, 0, 1]);
        buf.extend_from_slice(&[4, b'b', b'o', b'x', b'y', 0xC0, 16, 0, 1, 0, 1]);
        let m = parse(&buf).unwrap();
        assert_eq!(m.questions[1].name, "boxy.local");
        // a pointer to itself
        let mut bad = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xC0, 12, 0, 1, 0, 1];
        assert!(parse(&bad).is_none());
        bad.truncate(13);
        assert!(parse(&bad).is_none());
    }

    #[test]
    fn a_response_carries_the_records_and_the_cache_flush_bit() {
        let a = Record {
            name: "nas.local".into(),
            data: Data::A(Ipv4Addr::new(192, 168, 1, 200)),
            ttl: 120,
            unique: true,
        };
        let out = response(7, &[], std::slice::from_ref(&a), &[], false);
        assert_eq!(&out[..12], &[0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        let tail = &out[12 + 11..];
        assert_eq!(&tail[..4], &[0, 1, 0x80, 1]);
        assert_eq!(&tail[tail.len() - 4..], &[192, 168, 1, 200]);
        // legacy: the id and the question come back, no cache-flush bit, ten seconds
        let q = Question {
            name: "nas.local".into(),
            qtype: A,
            unicast: false,
        };
        let out = response(7, &[q], &[a], &[], true);
        assert_eq!(&out[..6], &[0, 7, 0x84, 0, 0, 1]);
        let m = parse(&out).unwrap();
        assert!(m.response);
        let rec = &out[12 + 15..];
        assert_eq!(&rec[11..19], &[0, 1, 0, 1, 0, 0, 0, 10]);
    }
}
