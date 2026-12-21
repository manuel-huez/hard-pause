use hard_pause_engine::hosts::{
    replace_owned_section, rewrite, BEGIN_MARKER, DISABLED_PREFIX, END_MARKER,
};
use hard_pause_engine::Error;

fn domains(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn apply(text: &str, values: &[&str]) -> String {
    match rewrite(text.as_bytes(), &domains(values)).unwrap() {
        Some(next) => String::from_utf8(next).unwrap(),
        None => text.to_owned(),
    }
}

#[test]
fn apply_and_cleanup_keep_every_unmanaged_byte_and_crlf() {
    let original = "127.0.0.1 localhost\r\n# local note\r\n\r\n\r\n";
    let enforced = apply(original, &["b.example", "a.example", "a.example"]);

    assert!(enforced.starts_with(original));
    assert!(enforced.ends_with(&format!(
        "{BEGIN_MARKER}\r\n0.0.0.0\ta.example\r\n::\ta.example\r\n0.0.0.0\tb.example\r\n::\tb.example\r\n{END_MARKER}\r\n"
    )));
    assert_eq!(apply(&enforced, &[]), original);
    assert_eq!(
        rewrite(enforced.as_bytes(), &domains(&["a.example", "b.example"])).unwrap(),
        None
    );
}

#[test]
fn missing_file_and_missing_final_newline_get_a_section() {
    assert_eq!(
        apply("", &["a.example"]),
        format!("{BEGIN_MARKER}\n0.0.0.0\ta.example\n::\ta.example\n{END_MARKER}\n")
    );
    assert!(apply("127.0.0.1 localhost", &["a.example"])
        .starts_with(&format!("127.0.0.1 localhost\n{BEGIN_MARKER}\n")));
}

#[test]
fn conflicting_entry_is_disabled_while_blocked_and_restored_after() {
    let original = "127.0.0.1 localhost\n203.0.113.8 unrelated.example Selected.Example. # keep\n";
    let enforced = apply(original, &["selected.example"]);
    assert!(enforced.starts_with(&format!(
        "127.0.0.1 localhost\n{DISABLED_PREFIX}203.0.113.8 unrelated.example Selected.Example. # keep\n{BEGIN_MARKER}\n0.0.0.0\tselected.example\n"
    )));
    assert_eq!(apply(&enforced, &[]), original);
    // Another domain set still conflicts, so the line stays disabled.
    assert!(apply(&enforced, &["unrelated.example"]).contains(DISABLED_PREFIX));
}

#[test]
fn commented_alias_does_not_conflict_and_sink_entries_are_kept() {
    let original =
        "0.0.0.0 selected.example # real.example\n203.0.113.8 other.example # selected.example\n";
    assert!(apply(original, &["selected.example"]).starts_with(original));
}

#[test]
fn edited_or_broken_section_is_rebuilt() {
    let enforced = apply("127.0.0.1 localhost\n", &["selected.example"]);
    for edit in [
        "127.0.0.1 localhost\n".to_owned(),
        enforced.replace("0.0.0.0\tselected.example\n", ""),
        enforced.replace(&format!("{END_MARKER}\n"), ""),
        enforced.replace(&format!("{BEGIN_MARKER}\n"), ""),
        format!("{enforced}{BEGIN_MARKER}\n"),
    ] {
        assert_eq!(apply(&edit, &["selected.example"]), enforced, "{edit:?}");
    }
}

#[test]
fn broken_section_entries_are_removed_when_no_longer_selected() {
    let enforced = apply("127.0.0.1 localhost\n", &["old.example"]);
    let broken = enforced.replace(&format!("{END_MARKER}\n"), "");
    assert_eq!(apply(&broken, &[]), "127.0.0.1 localhost\n");
    assert_eq!(
        apply(&broken, &["new.example"]),
        apply("127.0.0.1 localhost\n", &["new.example"])
    );
}

#[test]
fn invalid_bytes_outside_the_section_are_kept() {
    let original = b"# caf\xe9 note\n127.0.0.1 localhost\n".to_vec();
    let enforced = replace_owned_section(&original, &domains(&["a.example"]));
    assert!(enforced.starts_with(&original));
    assert_eq!(replace_owned_section(&enforced, &[]), original);
}

#[test]
fn literal_and_non_canonical_domains_are_rejected() {
    for value in ["203.0.113.8", "::1", "Example.com", "*.example.com"] {
        assert!(matches!(
            rewrite(b"", &domains(&[value])),
            Err(Error::EnforcementFailed(_))
        ));
    }
}
