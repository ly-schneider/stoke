//! IMAP's modified UTF-7 for mailbox names (RFC 3501 section 5.1.3).

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

fn sextet(b: u8) -> Option<u32> {
    ALPHABET.iter().position(|&a| a == b).map(|p| p as u32)
}

/// Decodes a mailbox name for display. Malformed sequences are kept as they are.
pub fn decode(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = String::with_capacity(name.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let next = name[i..].find('&').map_or(bytes.len(), |p| i + p);
            out.push_str(&name[i..next]);
            i = next;
            continue;
        }
        let Some(end) = name[i + 1..].find('-').map(|p| i + 1 + p) else {
            out.push_str(&name[i..]);
            break;
        };
        let chunk = &bytes[i + 1..end];
        if chunk.is_empty() {
            out.push('&');
        } else {
            match decode_chunk(chunk) {
                Some(s) => out.push_str(&s),
                None => out.push_str(&name[i..=end]),
            }
        }
        i = end + 1;
    }
    out
}

fn decode_chunk(chunk: &[u8]) -> Option<String> {
    let mut bits: u32 = 0;
    let mut nbits = 0;
    let mut units = Vec::with_capacity(chunk.len() * 6 / 16);
    let mut pending: u32 = 0;
    let mut have_byte = false;
    for &b in chunk {
        bits = (bits << 6) | sextet(b)?;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            let byte = (bits >> nbits) & 0xff;
            if have_byte {
                units.push(((pending << 8) | byte) as u16);
                have_byte = false;
            } else {
                pending = byte;
                have_byte = true;
            }
        }
    }
    if have_byte {
        return None;
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_common_names() {
        assert_eq!(decode("INBOX"), "INBOX");
        assert_eq!(decode("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode("Gel&APY-schte Elemente"), "Gelöschte Elemente");
        assert_eq!(decode("INBOX.Envoy&AOk-s"), "INBOX.Envoyés");
        assert_eq!(decode("Tom &- Jerry"), "Tom & Jerry");
        assert_eq!(decode("&ZeVnLIqe-"), "日本語");
    }

    #[test]
    fn keeps_malformed_input() {
        assert_eq!(decode("A&B"), "A&B");
        assert_eq!(decode("A&!!-B"), "A&!!-B");
    }
}
