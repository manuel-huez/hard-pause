//! Windows hosts file text: ASCII domains and the file's own encoding.

use hard_pause_engine::{hosts, Error};

/// Windows resolvers match hosts entries in ASCII, so internationalized domains are written
/// as punycode. A domain that has no ASCII form keeps its Unicode form.
pub fn ascii_domains(domains: &[String]) -> Vec<String> {
    let mut result: Vec<String> = domains
        .iter()
        .map(|domain| {
            idna::domain_to_ascii(domain)
                .ok()
                .filter(|ascii| !ascii.is_empty())
                .unwrap_or_else(|| domain.clone())
        })
        .collect();
    result.sort();
    result.dedup();
    result
}

const UTF16LE_BOM: [u8; 2] = [0xff, 0xfe];

/// Rewrites the owned section and keeps the file's encoding: bytes as they are, or
/// UTF-16 LE when the file starts with its byte order mark.
pub fn rewrite(original: &[u8], domains: &[String]) -> Result<Option<Vec<u8>>, Error> {
    if !original.starts_with(&UTF16LE_BOM) {
        return hosts::rewrite(original, domains);
    }
    let (pairs, rest) = original.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(invalid_utf16());
    }
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let text = String::from_utf16(&units).map_err(|_| invalid_utf16())?;
    Ok(hosts::rewrite(text.as_bytes(), domains)?.map(|next| {
        String::from_utf8_lossy(&next)
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect()
    }))
}

fn invalid_utf16() -> Error {
    Error::EnforcementFailed("the hosts file is not valid UTF-16".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_internationalized_domains_as_punycode() {
        let domains = ascii_domains(&[
            "bücher.example".to_owned(),
            "example.com".to_owned(),
            "xn--bcher-kva.example".to_owned(),
        ]);
        assert_eq!(domains, ["example.com", "xn--bcher-kva.example"]);
        let next = rewrite(b"127.0.0.1\tlocalhost\r\n", &domains)
            .unwrap()
            .unwrap();
        let text = String::from_utf8(next).unwrap();
        assert!(text.contains("0.0.0.0\txn--bcher-kva.example\r\n"));
        assert!(text.starts_with("127.0.0.1\tlocalhost\r\n# BEGIN HARD PAUSE"));
    }

    #[test]
    fn keeps_utf16_files_in_utf16() {
        let original: Vec<u8> = "\u{feff}# hosts\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let next = rewrite(&original, &["example.com".to_owned()])
            .unwrap()
            .unwrap();
        assert!(next.starts_with(&UTF16LE_BOM));
        let units: Vec<u16> = next
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16(&units).unwrap();
        assert!(text.starts_with("\u{feff}# hosts\r\n# BEGIN HARD PAUSE"));
        assert!(text.contains("::\texample.com\r\n"));
        assert_eq!(rewrite(&next, &["example.com".to_owned()]).unwrap(), None);
        let removed = rewrite(&next, &[]).unwrap().unwrap();
        assert_eq!(removed, original);
        assert!(rewrite(&[0xff, 0xfe, 0x41], &[]).is_err());
    }
}
