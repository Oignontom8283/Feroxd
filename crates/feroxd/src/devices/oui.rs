//! Who made a network card, from the first three bytes of its hardware address. The table (`oui.bin`) holds the makers
//! met on home and office networks; `tools/oui/update.py` makes it from the public registry of the IEEE and says how
//! it is laid out.

static TABLE: &[u8] = include_bytes!("oui.bin");

/// The maker of the card with this address. Nothing when it is not in the table, or when the address was made up by the
/// device (phones do that to not be followed from one network to another).
#[must_use]
pub fn vendor(mac: [u8; 6]) -> Option<&'static str> {
    // 52:54:00 (virtual machines) is in the table although it carries the "made up" bit
    if is_private(mac) && mac[..3] != [0x52, 0x54, 0x00] {
        return None;
    }
    let wanted = u32::from_be_bytes([0, mac[0], mac[1], mac[2]]);
    let (count, mut rest) = TABLE.split_first()?;
    let names = rest;
    for _ in 0..*count {
        rest = rest.get(1 + usize::from(*rest.first()?)..)?;
    }
    let mut bytes = rest.iter();
    let mut prefix = 0_u32;
    loop {
        let (mut gap, mut shift) = (0_u32, 0);
        loop {
            let b = *bytes.next()?;
            gap |= u32::from(b & 0x7F) << shift;
            shift += 7;
            if b & 0x80 == 0 || shift > 21 {
                break;
            }
        }
        prefix += gap;
        let maker = *bytes.next()?;
        if prefix == wanted {
            return name(names, maker);
        }
        if prefix > wanted {
            return None;
        }
    }
}

fn name(mut names: &'static [u8], index: u8) -> Option<&'static str> {
    for _ in 0..index {
        names = names.get(1 + usize::from(*names.first()?)..)?;
    }
    std::str::from_utf8(names.get(1..1 + usize::from(*names.first()?))?).ok()
}

/// Was this address made up by the device, rather than given by its maker?
#[must_use]
pub fn is_private(mac: [u8; 6]) -> bool {
    mac[0] & 0x02 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_makers_are_found() {
        assert_eq!(vendor([0xB8, 0x27, 0xEB, 1, 2, 3]), Some("Raspberry Pi"));
        assert_eq!(vendor([0x00, 0x08, 0x9B, 1, 2, 3]), Some("QNAP"));
        assert_eq!(vendor([0x00, 0x11, 0x32, 1, 2, 3]), Some("Synology"));
        assert_eq!(vendor([0x52, 0x54, 0x00, 1, 2, 3]), Some("QEMU/KVM"));
        assert_eq!(vendor([0, 0, 1, 1, 2, 3]), Some("Xerox"));
        assert_eq!(vendor([0xFC, 0xFF, 0xFF, 1, 2, 3]), None);
        assert_eq!(vendor([0xDA, 1, 2, 3, 4, 5]), None, "a made up address");
    }

    #[test]
    fn the_table_stays_small() {
        assert!(TABLE.len() < 60 * 1024, "{}", TABLE.len());
    }
}
