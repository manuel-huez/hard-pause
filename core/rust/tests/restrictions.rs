use hard_pause_core::policy::Rules;
use hard_pause_core::restrictions::{
    compose, union, Activation, Block, Request, RestrictionSet, UnionRequest,
};

fn rules(domain: &str) -> Rules {
    Rules {
        allowed_domains: vec![],
        blocked_domains: vec![domain.into()],
        blocked_adult_domains: vec!["adult.example".into()],
        adult_rules_version: None,
        blocked_url_patterns: vec!["*.example.com".into()],
        blocks_adult_websites: false,
    }
}

fn blocks() -> Vec<Block> {
    vec![
        Block {
            id: "A".into(),
            activation: Some(Activation {
                accumulated_elapsed: 10.0,
                break_ends_at_elapsed: None,
                rules: rules("one.example"),
            }),
        },
        Block {
            id: "B".into(),
            activation: Some(Activation {
                accumulated_elapsed: 10.0,
                break_ends_at_elapsed: Some(60.0),
                rules: rules("two.example"),
            }),
        },
        Block {
            id: "C".into(),
            activation: None,
        },
    ]
}

#[test]
fn normal_projection_excludes_breaks_and_conservative_projection_keeps_them() {
    let normal = compose(Request {
        blocks: blocks(),
        including_breaks: false,
    });
    assert_eq!(normal.contributing_block_ids, ["A"]);
    assert_eq!(normal.blocked_domains, ["adult.example", "one.example"]);

    let conservative = compose(Request {
        blocks: blocks(),
        including_breaks: true,
    });
    assert_eq!(conservative.contributing_block_ids, ["A", "B"]);
    assert_eq!(
        conservative.blocked_domains,
        ["adult.example", "one.example", "two.example"]
    );
    assert_eq!(conservative.blocked_url_patterns, ["*.example.com"]);
}

#[test]
fn staging_union_retains_both_rule_sets() {
    let current = RestrictionSet {
        blocked_domains: vec!["old.example".into()],
        contributing_ids: vec!["A".into()],
        blocked_url_patterns: vec!["old.example/path".into()],
    };
    let candidate = RestrictionSet {
        blocked_domains: vec!["new.example".into()],
        contributing_ids: vec!["B".into()],
        blocked_url_patterns: vec!["new.example/path".into()],
    };
    let staged = union(UnionRequest { current, candidate });
    assert_eq!(staged.blocked_domains, ["new.example", "old.example"]);
    assert_eq!(
        staged.blocked_url_patterns,
        ["new.example/path", "old.example/path"]
    );
    assert_eq!(staged.contributing_block_ids, ["A", "B"]);
}

#[test]
fn allowed_domain_applies_only_to_its_own_block() {
    let mut first = rules("shared.example");
    first.allowed_domains = vec!["shared.example".into()];
    let block = |id: &str, rules: Rules| Block {
        id: id.into(),
        activation: Some(Activation {
            accumulated_elapsed: 10.0,
            break_ends_at_elapsed: None,
            rules,
        }),
    };
    let first_only = compose(Request {
        blocks: vec![block("A", first.clone())],
        including_breaks: false,
    });
    assert!(!first_only
        .blocked_domains
        .contains(&"shared.example".into()));

    let both = compose(Request {
        blocks: vec![block("A", first), block("B", rules("shared.example"))],
        including_breaks: false,
    });
    assert!(both.blocked_domains.contains(&"shared.example".into()));
}
