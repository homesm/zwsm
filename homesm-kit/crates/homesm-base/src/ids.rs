//! Ids made by the core: a prefix and random lower-case letters and digits.

const ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// `len` random characters from a 32-letter alphabet (5 bits each).
pub fn random(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    if getrandom::fill(&mut bytes).is_err() {
        // The OS's random source is never expected to fail; fall back to the
        // clock so that ids stay unique in practice.
        let mut x = crate::time::now_ms() as u64 ^ 0x9e37_79b9_7f4a_7c15;
        for b in bytes.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
    }
    bytes
        .iter()
        .map(|b| ALPHABET[(*b & 31) as usize] as char)
        .collect()
}

/// Fills `buf` with random bytes from the operating system.
pub fn fill(buf: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buf).map_err(|e| e.to_string())
}

/// A new id with a prefix: `new("d_")` gives `d_k3m9q2rt`.
pub fn new(prefix: &str) -> String {
    format!("{prefix}{}", random(10))
}

/// Random bytes as a URL-safe secret of `len` characters.
pub fn secret(len: usize) -> String {
    const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = vec![0u8; len];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| URL[(*b & 63) as usize] as char).collect()
}

/// An id from a name: lower case letters, digits and underscores, starting
/// with a letter, at most `max` characters. "Living room 2" gives
/// `living_room_2`.
pub fn slug(name: &str, max: usize) -> String {
    let mut out = String::new();
    let mut last_us = true;
    for ch in name.chars().flat_map(fold) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
        if out.len() >= max {
            break;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if !out.starts_with(|c: char| c.is_ascii_lowercase()) {
        out.insert(0, 'x');
    }
    out.truncate(max);
    out
}

/// Common letters with marks, to their plain letter (č → c).
fn fold(c: char) -> impl Iterator<Item = char> {
    let s: &str = match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ą' | 'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => "a",
        'č' | 'ć' | 'ç' | 'Č' | 'Ć' | 'Ç' => "c",
        'ď' | 'đ' | 'Ď' | 'Đ' => "d",
        'é' | 'è' | 'ê' | 'ë' | 'ě' | 'ę' | 'É' | 'È' | 'Ê' | 'Ë' | 'Ě' => "e",
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => "i",
        'ł' | 'Ł' | 'ľ' | 'Ľ' => "l",
        'ń' | 'ň' | 'ñ' | 'Ń' | 'Ň' | 'Ñ' => "n",
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' | 'Ø' => "o",
        'ř' | 'Ř' => "r",
        'š' | 'ś' | 'Š' | 'Ś' => "s",
        'ß' => "ss",
        'ť' | 'Ť' => "t",
        'ú' | 'ù' | 'û' | 'ü' | 'ů' | 'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ů' => "u",
        'ý' | 'ÿ' | 'Ý' => "y",
        'ž' | 'ź' | 'ż' | 'Ž' | 'Ź' | 'Ż' => "z",
        _ => "",
    };
    let one = if s.is_empty() { Some(c) } else { None };
    s.chars().chain(one)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_their_prefix_and_alphabet() {
        let id = new("d_");
        assert!(id.starts_with("d_") && id.len() == 12);
        assert!(id[2..].bytes().all(|b| ALPHABET.contains(&b)));
        assert_ne!(new("d_"), new("d_"));
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Living room 2", 40), "living_room_2");
        assert_eq!(slug("Kuhinja – Žarnica", 40), "kuhinja_zarnica");
        assert_eq!(slug("2nd floor", 40), "x2nd_floor");
        assert_eq!(slug("!!!", 40), "x");
    }
}
