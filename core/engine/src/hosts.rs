//! The owned section of the hosts file. Pure text transform; the service reads and writes the file.

use std::collections::BTreeSet;

use hard_pause_core::policy::{is_literal_ip_address, normalize_domain};

use crate::Error;

pub const BEGIN_MARKER: &str =
    "# BEGIN HARD PAUSE — exact domains managed by org.hardpause.service";
pub const END_MARKER: &str = "# END HARD PAUSE";
pub const DISABLED_PREFIX: &str = "# HARD PAUSE DISABLED: ";
pub const MAXIMUM_HOSTS_BYTES: usize = 4 * 1024 * 1024;

const SINK_ADDRESSES: [&str; 2] = ["0.0.0.0", "::"];

/// Sorts and dedupes `domains`. Fails if one is not canonical or is a literal IP address.
pub fn validated_domains(domains: &[String]) -> Result<Vec<String>, Error> {
    let domains: BTreeSet<&String> = domains.iter().collect();
    if domains.iter().any(|domain| {
        normalize_domain(domain).as_deref() != Some(domain.as_str())
            || is_literal_ip_address(domain)
    }) {
        return Err(Error::EnforcementFailed(
            "the hosts rules contain an invalid domain".to_owned(),
        ));
    }
    Ok(domains.into_iter().cloned().collect())
}

/// Returns the new hosts file contents, or `None` when nothing changes.
/// A missing file is passed as empty input.
pub fn rewrite(original: &[u8], domains: &[String]) -> Result<Option<Vec<u8>>, Error> {
    if original.len() > MAXIMUM_HOSTS_BYTES {
        return Err(Error::EnforcementFailed(
            "the hosts file is too large".to_owned(),
        ));
    }
    let next = replace_owned_section(original, &validated_domains(domains)?);
    if next.len() > MAXIMUM_HOSTS_BYTES {
        return Err(Error::EnforcementFailed(
            "the managed hosts file is too large".to_owned(),
        ));
    }
    Ok((next != original).then_some(next))
}

/// Rebuilds the owned section from `domains` (sorted, validated). Unmanaged lines keep
/// every byte, except that a line that sends a selected domain to another address is
/// commented out until that domain is free again. A broken section is rebuilt, so an
/// edited or partly deleted section cannot turn rules off. Each domain gets a
/// `0.0.0.0` and a `::` line. CRLF files stay CRLF.
pub fn replace_owned_section(original: &[u8], domains: &[String]) -> Vec<u8> {
    let selected: BTreeSet<&str> = domains.iter().map(String::as_str).collect();
    let mut result = unmanaged_lines(original, &selected);
    if domains.is_empty() {
        return result;
    }

    let newline: &[u8] = if original.windows(2).any(|pair| pair == b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    if result.last().is_some_and(|byte| *byte != b'\n') {
        result.extend_from_slice(newline);
    }
    let mut push_line = |parts: &[&[u8]]| {
        for part in parts {
            result.extend_from_slice(part);
        }
        result.extend_from_slice(newline);
    };
    push_line(&[BEGIN_MARKER.as_bytes()]);
    for domain in domains {
        push_line(&[b"0.0.0.0\t", domain.as_bytes()]);
        push_line(&[b"::\t", domain.as_bytes()]);
    }
    push_line(&[END_MARKER.as_bytes()]);
    result
}

/// `original` without the owned section, with the lines that conflict with `selected`
/// commented out and the others restored.
fn unmanaged_lines(original: &[u8], selected: &BTreeSet<&str>) -> Vec<u8> {
    let lines = lines(original);
    let starts: Vec<usize> = positions(&lines, BEGIN_MARKER);
    let ends: Vec<usize> = positions(&lines, END_MARKER);
    let owned =
        (starts.len() == 1 && ends.len() == 1 && starts[0] < ends[0]).then(|| starts[0]..=ends[0]);
    // In a broken section, entries after a stray begin marker (until an end marker) are ours too.
    let mut after_begin = false;
    let stray: Vec<bool> = lines
        .iter()
        .map(|line| {
            if line.contents == BEGIN_MARKER.as_bytes() {
                after_begin = true;
            } else if line.contents == END_MARKER.as_bytes() {
                after_begin = false;
                return false;
            }
            after_begin
        })
        .collect();

    let mut result = Vec::with_capacity(original.len());
    for (index, line) in lines.iter().enumerate() {
        match &owned {
            Some(range) if range.contains(&index) => continue,
            None if is_owned_line(line.contents, selected)
                || (stray[index] && is_sink_line(line.contents)) =>
            {
                continue
            }
            _ => {}
        }
        if let Some(restored) = line.full.strip_prefix(DISABLED_PREFIX.as_bytes()) {
            if has_conflict(restored, selected) {
                result.extend_from_slice(line.full);
            } else {
                result.extend_from_slice(restored);
            }
        } else if has_conflict(line.contents, selected) {
            result.extend_from_slice(DISABLED_PREFIX.as_bytes());
            result.extend_from_slice(line.full);
        } else {
            result.extend_from_slice(line.full);
        }
    }
    result
}

struct Line<'a> {
    /// Without the line feed and a trailing carriage return.
    contents: &'a [u8],
    /// With the original line ending.
    full: &'a [u8],
}

fn lines(text: &[u8]) -> Vec<Line<'_>> {
    text.split_inclusive(|byte| *byte == b'\n')
        .map(|full| {
            let contents = full.strip_suffix(b"\n").unwrap_or(full);
            let contents = contents.strip_suffix(b"\r").unwrap_or(contents);
            Line { contents, full }
        })
        .collect()
}

fn positions(lines: &[Line<'_>], marker: &str) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contents == marker.as_bytes())
        .map(|(index, _)| index)
        .collect()
}

/// Lines from a broken owned section: its markers and the entries the new section adds again.
fn is_owned_line(line: &[u8], selected: &BTreeSet<&str>) -> bool {
    if line == BEGIN_MARKER.as_bytes() || line == END_MARKER.as_bytes() {
        return true;
    }
    sink_domain(line).is_some_and(|domain| selected.contains(domain))
}

/// An entry in the exact format the owned section writes.
fn is_sink_line(line: &[u8]) -> bool {
    sink_domain(line).is_some()
}

fn sink_domain(line: &[u8]) -> Option<&str> {
    let fields: Vec<&[u8]> = line.split(|byte| *byte == b'\t').collect();
    if fields.len() != 2
        || !SINK_ADDRESSES
            .iter()
            .any(|address| fields[0] == address.as_bytes())
    {
        return None;
    }
    std::str::from_utf8(fields[1]).ok()
}

/// True if a line maps a selected domain to an address other than a sink address.
fn has_conflict(text: &[u8], selected: &BTreeSet<&str>) -> bool {
    if selected.is_empty() {
        return false;
    }
    lines(text).iter().any(|line| {
        let code = line
            .contents
            .split(|byte| *byte == b'#')
            .next()
            .unwrap_or(&[]);
        let code = String::from_utf8_lossy(code);
        let mut fields = code.split([' ', '\t']).filter(|field| !field.is_empty());
        let Some(address) = fields.next() else {
            return false;
        };
        if SINK_ADDRESSES.contains(&address.to_lowercase().as_str()) {
            return false;
        }
        fields.any(|alias| {
            let host = alias.to_lowercase();
            selected.contains(host.trim_end_matches('.'))
        })
    })
}
