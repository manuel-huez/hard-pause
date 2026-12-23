//! Pure helpers for values read from a browser's address bar or document.

/// Words that mark a browser's address field in its accessible name or id.
const ADDRESS_WORDS: &[&str] = &[
    "address",
    "location",
    "urlbar",
    "url bar",
    "enter url",
    "search or enter",
    "search or type",
    "smart search",
];

/// Returns an `http` or `https` URL for a document or address-bar value.
///
/// Chromium hides the scheme in its address bar, so a value that starts with a host gets
/// `https://`. Other schemes, search text and empty values return `None`.
#[cfg(any(windows, test))]
pub(crate) fn normalize(value: &str) -> Option<String> {
    let text = value.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = text.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let web = scheme == "http" || scheme == "https";
        return (web && !rest.is_empty()).then(|| format!("{scheme}://{rest}"));
    }
    let authority = &text[..text.find(['/', '?', '#']).unwrap_or(text.len())];
    looks_like_host(authority).then(|| format!("https://{text}"))
}

#[cfg(any(windows, test))]
fn looks_like_host(authority: &str) -> bool {
    if authority.starts_with('[') {
        return authority.contains(']');
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return false,
        None => authority,
    };
    let valid = host
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '.' || !c.is_ascii());
    valid
        && !host.starts_with('.')
        && (host.contains('.') || host.eq_ignore_ascii_case("localhost"))
}

/// True when `url` is the local pause page, with or without its scheme.
pub(crate) fn is_pause_page(url: &str, page: &str) -> bool {
    fn core(url: &str) -> &str {
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        &rest[..rest.find(['?', '#']).unwrap_or(rest.len())]
    }
    core(url).eq_ignore_ascii_case(core(page))
}

/// True for the address field of a browser window, from its UI Automation properties.
pub(crate) fn is_address_field(name: &str, automation_id: &str, class_name: &str) -> bool {
    if automation_id == "urlbar-input" || class_name == "OmniboxViewViews" {
        return true;
    }
    [name, automation_id].iter().any(|text| {
        let text = text.to_lowercase();
        ADDRESS_WORDS.iter().any(|word| text.contains(word))
    })
}

/// Joins names as "A", "A and B" or "A, B, and C".
pub(crate) fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_address_values() {
        let cases = [
            ("https://example.com/a", Some("https://example.com/a")),
            ("HTTP://example.com", Some("http://example.com")),
            ("example.com", Some("https://example.com")),
            (
                " example.com/path?q=1 ",
                Some("https://example.com/path?q=1"),
            ),
            (
                "sub.example.co.uk:8443/x",
                Some("https://sub.example.co.uk:8443/x"),
            ),
            ("localhost:3000", Some("https://localhost:3000")),
            ("[::1]:8080/", Some("https://[::1]:8080/")),
            ("bücher.de", Some("https://bücher.de")),
            ("chrome://settings", None),
            ("edge://newtab", None),
            ("file:///C:/x.html", None),
            ("about:blank", None),
            ("mailto:a@example.com", None),
            ("search words", None),
            ("hello", None),
            ("", None),
            ("https://", None),
            (".com", None),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn recognizes_the_pause_page() {
        let page = "http://127.0.0.1:5000/BlockedPage/index.html";
        assert!(is_pause_page(page, page));
        assert!(is_pause_page("127.0.0.1:5000/BlockedPage/index.html", page));
        assert!(is_pause_page(
            "https://127.0.0.1:5000/BlockedPage/index.html#x",
            page
        ));
        assert!(!is_pause_page(
            "http://127.0.0.1:5001/BlockedPage/index.html",
            page
        ));
        assert!(!is_pause_page(
            "http://example.com/BlockedPage/index.html",
            page
        ));
    }

    #[test]
    fn finds_address_fields() {
        assert!(is_address_field(
            "Address and search bar",
            "",
            "OmniboxViewViews"
        ));
        assert!(is_address_field(
            "Search with Google or enter address",
            "urlbar-input",
            ""
        ));
        assert!(is_address_field("Address field", "", ""));
        assert!(is_address_field("", "addressEditBox", ""));
        assert!(!is_address_field("Find in page", "", "Textfield"));
        assert!(!is_address_field("Bookmarks", "", ""));
    }

    #[test]
    fn joins_names() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(join_names(&names(&["Edge"])), "Edge");
        assert_eq!(join_names(&names(&["Edge", "Firefox"])), "Edge and Firefox");
        assert_eq!(
            join_names(&names(&["Brave", "Edge", "Firefox"])),
            "Brave, Edge, and Firefox"
        );
    }
}
