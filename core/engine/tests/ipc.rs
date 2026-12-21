mod support;

use std::cell::RefCell;
use std::rc::Rc;

use hard_pause_engine::ipc::{
    self, BlockRequest, BrowserProcessRequest, BrowserProtectionRequest, CreateRequest,
    ProtectedRequest, Reply, Request, RevisionRequest, MAXIMUM_PAYLOAD_BYTES,
};
use hard_pause_engine::{
    AddressRules, CompositeEnforcer, EffectiveRestrictions, Enforcer, Error, HostsRules, Id,
    ProtectionIssue,
};
use serde_json::{json, Value};
use support::draft;

#[test]
fn requests_round_trip_through_the_envelope() {
    let id = Id::new_random();
    for request in [
        Request::Protected(ProtectedRequest::List),
        Request::Protected(ProtectedRequest::Create(CreateRequest { draft: draft() })),
        Request::Protected(ProtectedRequest::Activate(RevisionRequest {
            id,
            expected_revision: 2,
        })),
        Request::Protected(ProtectedRequest::RequestEnd(BlockRequest { id })),
        Request::BrowserProtection(BrowserProtectionRequest::Status),
        Request::CloseUnreadableBrowser(BrowserProcessRequest {
            pid: 4242,
            created: 134_000_000_000_000_000,
            image_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_owned(),
        }),
    ] {
        let encoded = request.encode().unwrap();
        assert_eq!(Request::decode(&encoded).unwrap(), request);
    }
    let value: Value = serde_json::from_slice(
        &Request::Protected(ProtectedRequest::Delete(RevisionRequest {
            id,
            expected_revision: 3,
        }))
        .encode()
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        value,
        json!({"op": "delete", "request": {"id": id.to_string(), "expectedRevision": 3}})
    );
    let list = Request::decode(br#"{"op":"list"}"#).unwrap();
    assert_eq!(list, Request::Protected(ProtectedRequest::List));
    let lowercase = Request::decode(
        format!(
            r#"{{"op":"cancelBreak","request":{{"id":"{}"}}}}"#,
            id.0.hyphenated()
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(
        lowercase,
        Request::Protected(ProtectedRequest::CancelBreak(BlockRequest { id }))
    );
}

#[test]
fn close_unreadable_browser_uses_the_agent_identity_shape() {
    let decoded = Request::decode(
        br#"{"op":"closeUnreadableBrowser","request":{"pid":7,"created":134000000000000001,"imagePath":"C:\\b\\msedge.exe"}}"#,
    )
    .unwrap();
    assert_eq!(
        decoded,
        Request::CloseUnreadableBrowser(BrowserProcessRequest {
            pid: 7,
            created: 134_000_000_000_000_001,
            image_path: r"C:\b\msedge.exe".to_owned(),
        })
    );
    let missing =
        Request::decode(br#"{"op":"closeUnreadableBrowser","request":{"pid":7}}"#).unwrap_err();
    assert_eq!(missing.code(), "service_error");
    let negative = Request::decode(
        br#"{"op":"closeUnreadableBrowser","request":{"pid":-1,"created":1,"imagePath":"x"}}"#,
    )
    .unwrap_err();
    assert_eq!(negative.code(), "service_error");
}

#[test]
fn decode_failures_map_to_mac_codes() {
    let code = |bytes: &[u8]| Request::decode(bytes).unwrap_err().code();
    assert_eq!(code(br#"{"op":"explode"}"#), "invalid_request");
    assert_eq!(
        code(br#"{"op":"browserProtectionExplode"}"#),
        "invalid_request"
    );
    assert_eq!(code(b"{not json"), "service_error");
    assert_eq!(code(br#"{"op":"create","request":{}}"#), "service_error");
    let missing_mode = json!({"op": "create", "request": {"draft": {
        "name": "x", "rules": {"blockedDomains": ["a.example"], "blockedAdultDomains": [], "blockedURLPatterns": []},
        "breakDelay": 60, "fullUnlockDelay": 60, "breakDuration": 60}}});
    assert_eq!(
        code(&serde_json::to_vec(&missing_mode).unwrap()),
        "service_error"
    );
    assert_eq!(
        code(&vec![b' '; MAXIMUM_PAYLOAD_BYTES + 1]),
        "request_too_large"
    );
}

#[test]
fn failure_replies_truncate_messages_to_512_bytes() {
    let reply = Reply::failure(&Error::Invalid("é".repeat(400)));
    let error = reply.error.clone().unwrap();
    assert_eq!(error.code, "invalid_state");
    assert_eq!(error.message.len(), 512);
    let value: Value = serde_json::from_slice(&reply.encode_for_wire()).unwrap();
    assert!(value.get("snapshot").is_none());
    assert_eq!(Error::RevisionConflict.code(), "revision_conflict");
    assert_eq!(Error::PendingRequestExists.code(), "request_pending");
    assert_eq!(Error::UnreadableState("x".into()).code(), "service_error");
}

#[test]
fn oversized_reply_becomes_response_too_large() {
    let mut snapshot = hard_pause_engine::State::default()
        .snapshot(None, hard_pause_engine::ProtectionStatus::unavailable());
    snapshot.effective_restrictions.blocked_domains = vec!["a".repeat(1024); 1100];
    let value: Value = serde_json::from_slice(&Reply::success(snapshot).encode_for_wire()).unwrap();
    assert_eq!(value["error"]["code"], json!("response_too_large"));
}

#[test]
fn frames_carry_a_little_endian_length() {
    let framed = ipc::frame(b"{}").unwrap();
    assert_eq!(framed, [2, 0, 0, 0, b'{', b'}']);
    assert_eq!(ipc::frame_length([2, 0, 0, 0]).unwrap(), 2);
    assert_eq!(
        ipc::frame_length(((MAXIMUM_PAYLOAD_BYTES + 1) as u32).to_le_bytes()),
        Err(Error::RequestTooLarge)
    );
}

#[derive(Clone, Default)]
struct Recorder(Rc<RefCell<Vec<String>>>);

impl HostsRules for Recorder {
    fn apply(&mut self, domains: &[String]) -> Result<(), Error> {
        self.0
            .borrow_mut()
            .push(format!("hosts:{}", domains.join(",")));
        Ok(())
    }
}

impl AddressRules for Recorder {
    fn apply(
        &mut self,
        addresses: &[String],
        block_ids: &[Id],
    ) -> Result<Vec<ProtectionIssue>, Error> {
        self.0
            .borrow_mut()
            .push(format!("ips:{}:{}", addresses.join(","), block_ids.len()));
        Ok(if addresses.is_empty() {
            Vec::new()
        } else {
            vec![ProtectionIssue::new(
                "ip_filter_unavailable",
                "No filter.",
                block_ids.to_vec(),
            )]
        })
    }
}

#[test]
fn composite_enforcer_splits_domains_from_literal_addresses() {
    let log = Recorder::default();
    let mut enforcer = CompositeEnforcer {
        hosts: log.clone(),
        addresses: log.clone(),
    };
    let restrictions = EffectiveRestrictions {
        blocked_domains: vec![
            "203.0.113.8".into(),
            "2001:db8::1".into(),
            "a.example".into(),
        ],
        contributing_block_ids: vec![Id::new_random()],
        blocked_url_patterns: Vec::new(),
    };
    let issues = enforcer.apply(&restrictions).unwrap();
    assert_eq!(issues[0].code, "ip_filter_unavailable");
    enforcer.repair_hosts(&restrictions).unwrap();
    assert_eq!(
        *log.0.borrow(),
        [
            "hosts:a.example",
            "ips:203.0.113.8,2001:db8::1:1",
            "hosts:a.example"
        ]
    );
    log.0.borrow_mut().clear();
    enforcer.remove_owned_rules().unwrap();
    assert_eq!(*log.0.borrow(), ["hosts:", "ips::0"]);
}
