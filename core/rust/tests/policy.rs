use hard_pause_core::policy;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

/// Calls a policy function with the JSON shapes of the stored rules.
fn call(op: &str, args: Value) -> Value {
    fn parse<T: DeserializeOwned>(value: &Value) -> T {
        serde_json::from_value(value.clone()).unwrap()
    }
    let text = args["value"].as_str().unwrap_or_default();
    let result = match op {
        "policy.normalize_domain" => json!({"value": policy::normalize_domain(text)}),
        "policy.parse_url_pattern" => json!({"value": policy::parse_pattern(text)}),
        "policy.exact_domain" => json!({"value": policy::exact_domain(text)}),
        "policy.network_domains" => json!({"value": policy::network_domains(text)}),
        "policy.is_literal_ip_address" => json!({"value": policy::is_literal_ip_address(text)}),
        "policy.matches_url" => json!({"value": policy::matches_url(&parse(&args))}),
        "policy.normalize_rules" => json!({"rules": policy::normalize_rules(parse(&args))}),
        "policy.add_rules" => json!({"rules": policy::add_rules(parse(&args))}),
        "policy.includes_all_rules" => json!({"value": policy::includes_all_rules(
            &parse(&args["current"]),
            &parse(&args["previous"]),
        )}),
        "policy.validate_rules" => match policy::validate_rules(&parse(&args["rules"])) {
            Ok(()) => json!({}),
            Err(code) => return json!({"ok": false, "error": {"code": code}}),
        },
        "policy.validate_draft" => {
            match policy::validate_draft(&parse(&args["draft"]), args["mutation"] == true) {
                Ok(name) => json!({"name": name}),
                Err(code) => return json!({"ok": false, "error": {"code": code}}),
            }
        }
        _ => panic!("unknown operation {op}"),
    };
    json!({"ok": true, "result": result})
}

#[test]
fn normalizes_domain_and_scoped_pattern_without_broadening_it() {
    assert_eq!(
        call(
            "policy.normalize_domain",
            json!({"value": " HTTPS://WWW.Example.COM/path "})
        )["result"]["value"],
        "www.example.com"
    );
    assert_eq!(
        call(
            "policy.normalize_domain",
            json!({"value": "https://[2001:db8::1]/path"})
        )["result"]["value"],
        "2001:db8::1"
    );
    assert_eq!(
        call(
            "policy.normalize_domain",
            json!({"value": "ex%61mple.com:65536"})
        )["result"]["value"],
        "example.com"
    );
    assert!(call(
        "policy.normalize_domain",
        json!({"value": "example.com:bogus"})
    )["result"]["value"]
        .is_null());
    assert_eq!(
        call(
            "policy.parse_url_pattern",
            json!({"value": " HTTPS://*.Example.COM:0443/r/Focus/ "})
        )["result"]["value"]["canonical"],
        "https://*.example.com:443/r/Focus"
    );
    assert_eq!(
        call("policy.network_domains", json!({"value": "*.example.com"}))["result"]["value"],
        json!(["www.example.com"])
    );
    assert_eq!(
        call(
            "policy.network_domains",
            json!({"value": "*.example.com/videos"})
        )["result"]["value"],
        json!([])
    );
}

#[test]
fn unicode_domains_use_composed_storage_and_grapheme_validation() {
    let decomposed = "e\u{301}.example";
    let devanagari = "क\u{93f}.example";
    assert_eq!(
        call("policy.normalize_domain", json!({"value": decomposed}))["result"]["value"],
        "é.example"
    );
    assert_eq!(
        call("policy.normalize_domain", json!({"value": devanagari}))["result"]["value"],
        devanagari
    );
    assert_eq!(
        call("policy.normalize_domain", json!({"value": "क्ष.example"}))["result"]["value"],
        "क्ष.example"
    );
    assert_eq!(
        call(
            "policy.parse_url_pattern",
            json!({"value": format!("{decomposed}/read")})
        )["result"]["value"]["canonical"],
        "é.example/read"
    );
    let rules = json!({
        "blocked_domains": ["é.example", devanagari],
        "blocked_adult_domains": [],
        "adult_rules_version": null
    });
    assert_eq!(
        call("policy.validate_rules", json!({"rules": rules}))["ok"],
        true
    );
}

#[test]
fn browser_match_uses_idna_path_boundaries_and_literal_globs() {
    let url = |host: &str, path: &str| {
        json!({
            "scheme": "https", "host": host, "port": null,
            "path": path, "query": null, "fragment": null
        })
    };
    assert_eq!(
        call(
            "policy.matches_url",
            json!({
                "pattern": "bücher.example/read", "url": url("xn--bcher-kva.example", "/read/chapter")
            })
        )["result"]["value"],
        true
    );
    assert_eq!(
        call(
            "policy.matches_url",
            json!({
                "pattern": "reddit.com/r/focus", "url": url("reddit.com", "/r/%66ocus/comments")
            })
        )["result"]["value"],
        true
    );
    assert_eq!(
        call(
            "policy.matches_url",
            json!({
                "pattern": "reddit.com/r/focus", "url": url("reddit.com", "/r/focused")
            })
        )["result"]["value"],
        false
    );
    assert_eq!(
        call(
            "policy.matches_url",
            json!({
                "pattern": "example.com/v1.0+copy(1)/*",
                "url": url("example.com", "/v1.0+copy(1)/file")
            })
        )["result"]["value"],
        true
    );
}

#[test]
fn normalized_rules_keep_native_json_field_and_legacy_defaults() {
    let rules = json!({
        "blocked_domains": ["Example.COM", "example.com"],
        "blocked_adult_domains": [],
        "adult_rules_version": null,
        "blocked_url_patterns": ["*.Example.COM", "*.example.com"]
    });
    let result = call("policy.normalize_rules", rules);
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["result"]["rules"]["blocked_domains"],
        json!(["example.com", "www.example.com"])
    );
    assert_eq!(
        result["result"]["rules"]["blockedURLPatterns"],
        json!(["*.example.com"])
    );
    assert!(result["result"]["rules"]
        .get("blocked_url_patterns")
        .is_none());
}

#[test]
fn active_rule_update_cannot_add_allowed_domain() {
    let previous = json!({
        "blocked_domains": ["example.com"],
        "blocked_adult_domains": [],
        "adult_rules_version": null
    });
    let mut current = previous.clone();
    current["allowed_domains"] = json!(["example.com"]);
    assert_eq!(
        call(
            "policy.includes_all_rules",
            json!({
                "current": current, "previous": previous
            })
        )["result"]["value"],
        false
    );
}

#[test]
fn draft_validation_checks_delays_and_trims_name() {
    let rules = json!({
        "blocked_domains": ["example.com"],
        "blocked_adult_domains": [],
        "adult_rules_version": null
    });
    let args = |delay: &str| {
        json!({
            "draft": {
                "name": " Study ", "rules": rules, "protection_mode": "softLock",
                "break_delay": delay, "full_unlock_delay": "60", "break_duration": "60",
                "elapsed_duration": null
            },
            "mutation": true
        })
    };
    assert_eq!(
        call("policy.validate_draft", args("NaN"))["error"]["code"],
        "invalid_break_delay"
    );
    assert_eq!(
        call("policy.validate_draft", args("60"))["result"]["name"],
        "Study"
    );
}
