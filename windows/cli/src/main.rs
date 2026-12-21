//! `hard-pause.exe`: the Hard Pause command-line client. Same commands, output and exit
//! codes as the Mac CLI, without the Mac-only update, standby and migration commands.

use std::io::{Read, Write};
use std::process::ExitCode;

use hard_pause_engine::ipc::{
    self, BlockRequest, BrowserProtectionRequest, CreateRequest, ProtectedRequest, Reply, Request,
    RevisionRequest, UpdateRequest, MAXIMUM_PAYLOAD_BYTES,
};
use hard_pause_engine::{Id, Phase, Snapshot};
use hard_pause_windows::{guidance, release};
use serde_json::Value;

const EX_USAGE: u8 = 64;
const EX_UNAVAILABLE: u8 = 69;
const EX_UNINSTALL_BLOCKED: u8 = 3;

/// Where `browserProtectionStatus` replies report the browser protection phase.
const BROWSER_PROTECTION_PHASE: &str = "/browserProtection/phase";
const BROWSER_PROTECTION_NAME: &str = "Browser protection";

#[derive(Debug, PartialEq)]
enum CliError {
    Usage,
    Failed(String),
    UninstallBlocked(Vec<String>),
}

impl CliError {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

const INVALID_REPLY: &str = "The Hard Pause service returned an invalid response.";

fn usage() -> &'static str {
    "Usage:
  hard-pause --version
  hard-pause list
  hard-pause create <request.json|->
  hard-pause update <request.json|->
  hard-pause delete <block-id> <expected-revision>
  hard-pause activate <block-id> <expected-revision>
  hard-pause break <block-id>
  hard-pause end <block-id>
  hard-pause can-uninstall
  hard-pause agent-guidance

Create and update files use the ProtectedCreateRequest and ProtectedUpdateRequest JSON shapes.
agent-guidance prints the installed guidance for AI agents."
}

#[derive(Debug, PartialEq)]
enum Command {
    Version,
    Help,
    AgentGuidance,
    CanUninstall,
    Service(Box<Request>),
}

/// Sends one request to the main pipe and returns the reply bytes.
trait Service {
    fn call(&self, request: &Request) -> Result<Vec<u8>, CliError>;
}

fn parse(arguments: &[String]) -> Result<Command, CliError> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let protected = |request| Ok(Command::Service(Box::new(Request::Protected(request))));
    match arguments.as_slice() {
        ["--version"] => Ok(Command::Version),
        ["help" | "--help" | "-h", ..] => Ok(Command::Help),
        ["agent-guidance"] => Ok(Command::AgentGuidance),
        ["can-uninstall"] => Ok(Command::CanUninstall),
        ["list"] => protected(ProtectedRequest::List),
        ["create", path] => protected(ProtectedRequest::Create(read_request::<CreateRequest>(
            path,
        )?)),
        ["update", path] => protected(ProtectedRequest::Update(read_request::<UpdateRequest>(
            path,
        )?)),
        [command @ ("delete" | "activate"), id, revision] => {
            let request = RevisionRequest {
                id: identifier(id)?,
                expected_revision: expected_revision(revision)?,
            };
            protected(if *command == "delete" {
                ProtectedRequest::Delete(request)
            } else {
                ProtectedRequest::Activate(request)
            })
        }
        [command @ ("break" | "end"), id] => {
            let request = BlockRequest {
                id: identifier(id)?,
            };
            protected(if *command == "break" {
                ProtectedRequest::RequestBreak(request)
            } else {
                ProtectedRequest::RequestEnd(request)
            })
        }
        _ => Err(CliError::Usage),
    }
}

fn identifier(value: &str) -> Result<Id, CliError> {
    value
        .parse()
        .map_err(|_| CliError::failed("The block ID is invalid."))
}

fn expected_revision(value: &str) -> Result<i64, CliError> {
    match value.parse::<i64>() {
        Ok(revision) if revision >= 1 => Ok(revision),
        _ => Err(CliError::failed("The expected revision is invalid.")),
    }
}

fn read_request<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, CliError> {
    let limit = MAXIMUM_PAYLOAD_BYTES as u64;
    let mut data = Vec::new();
    if path == "-" {
        std::io::stdin()
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|error| CliError::failed(error.to_string()))?;
        if data.len() as u64 > limit {
            return Err(CliError::failed("The request input is too large."));
        }
    } else {
        let file =
            std::fs::File::open(path).map_err(|error| CliError::failed(error.to_string()))?;
        let size = file
            .metadata()
            .map_err(|error| CliError::failed(error.to_string()))?
            .len();
        if size > limit {
            return Err(CliError::failed("The request file is too large."));
        }
        file.take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|error| CliError::failed(error.to_string()))?;
        if data.len() as u64 > limit {
            return Err(CliError::failed("The request file is too large."));
        }
    }
    ipc::decode(&data).map_err(|error| CliError::failed(error.to_string()))
}

fn snapshot_from(reply: &[u8]) -> Result<Snapshot, CliError> {
    let reply: Reply = ipc::decode(reply).map_err(|_| CliError::failed(INVALID_REPLY))?;
    match (reply.snapshot, reply.error) {
        (_, Some(error)) => Err(CliError::Failed(error.message)),
        (Some(snapshot), None) => Ok(snapshot),
        (None, None) => Err(CliError::failed(INVALID_REPLY)),
    }
}

/// Pretty JSON with sorted keys and a trailing newline.
fn pretty(snapshot: &Snapshot) -> Result<String, CliError> {
    let value = serde_json::to_value(snapshot).map_err(|_| CliError::failed(INVALID_REPLY))?;
    let text = serde_json::to_string_pretty(&value).map_err(|_| CliError::failed(INVALID_REPLY))?;
    Ok(format!("{text}\n"))
}

/// Fails with the names of blocks that are not inactive, then with browser protection.
fn check_uninstall(service: &dyn Service) -> Result<(), CliError> {
    let snapshot = snapshot_from(&service.call(&Request::Protected(ProtectedRequest::List))?)?;
    let active: Vec<String> = snapshot
        .blocks
        .iter()
        .filter(|block| !matches!(block.phase, Phase::Inactive {}))
        .map(|block| block.draft.name.clone())
        .collect();
    if !active.is_empty() {
        return Err(CliError::UninstallBlocked(active));
    }
    let reply = service.call(&Request::BrowserProtection(
        BrowserProtectionRequest::Status,
    ))?;
    let reply: Value = ipc::decode(&reply).map_err(|_| CliError::failed(INVALID_REPLY))?;
    if let Some(error) = reply.get("error") {
        let message = error.get("message").and_then(Value::as_str);
        return Err(CliError::failed(message.unwrap_or(INVALID_REPLY)));
    }
    match reply
        .pointer(BROWSER_PROTECTION_PHASE)
        .and_then(Value::as_str)
    {
        Some("inactive") => Ok(()),
        Some(_) => Err(CliError::UninstallBlocked(vec![
            BROWSER_PROTECTION_NAME.to_owned()
        ])),
        None => Err(CliError::failed(INVALID_REPLY)),
    }
}

/// Runs a command. Returns stdout text; stderr guidance is written directly.
fn run(arguments: &[String], service: &dyn Service) -> Result<String, CliError> {
    match parse(arguments)? {
        Command::Version => Ok(format!("{}\n", release::description())),
        Command::Help => Ok(format!("{}\n", usage())),
        Command::AgentGuidance => Ok(guidance::installed_for_output()),
        Command::CanUninstall => {
            let _ = std::io::stderr().write_all(guidance::installed_for_output().as_bytes());
            check_uninstall(service)?;
            Ok("Hard Pause protection is inactive. The service can be removed.\n".to_owned())
        }
        Command::Service(request) => pretty(&snapshot_from(&service.call(&request)?)?),
    }
}

struct PipeService;

impl Service for PipeService {
    #[cfg(windows)]
    fn call(&self, request: &Request) -> Result<Vec<u8>, CliError> {
        use hard_pause_windows::names::{CALL_TIMEOUT, PIPE_NAME};
        let payload = request
            .encode()
            .map_err(|error| CliError::failed(error.to_string()))?;
        hard_pause_windows::pipe::call(PIPE_NAME, &payload, CALL_TIMEOUT)
            .map_err(|error| CliError::failed(error.to_string()))
    }

    #[cfg(not(windows))]
    fn call(&self, _request: &Request) -> Result<Vec<u8>, CliError> {
        Err(CliError::failed(
            "The Hard Pause service runs only on Windows.",
        ))
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments, &PipeService) {
        Ok(output) => {
            let mut stdout = std::io::stdout().lock();
            if stdout
                .write_all(output.as_bytes())
                .and_then(|()| stdout.flush())
                .is_err()
            {
                return ExitCode::from(EX_UNAVAILABLE);
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            let (message, code) = match error {
                CliError::Usage => (usage().to_owned(), EX_USAGE),
                CliError::Failed(message) => (message, EX_UNAVAILABLE),
                CliError::UninstallBlocked(names) => (
                    format!("Protection is still active for: {}.", names.join(", ")),
                    EX_UNINSTALL_BLOCKED,
                ),
            };
            let _ = writeln!(std::io::stderr(), "{message}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use serde_json::json;

    struct FakeService {
        replies: RefCell<Vec<Value>>,
        requests: RefCell<Vec<Request>>,
    }

    impl FakeService {
        fn new(replies: Vec<Value>) -> Self {
            Self {
                replies: RefCell::new(replies),
                requests: RefCell::new(Vec::new()),
            }
        }
    }

    impl Service for FakeService {
        fn call(&self, request: &Request) -> Result<Vec<u8>, CliError> {
            self.requests.borrow_mut().push(request.clone());
            Ok(serde_json::to_vec(&self.replies.borrow_mut().remove(0)).unwrap())
        }
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn snapshot(blocks: Value) -> Value {
        json!({"snapshot": {
            "blocks": blocks,
            "effectiveRestrictions": {"blockedDomains": [], "contributingBlockIDs": [], "blockedURLPatterns": []},
            "protection": {"serviceVersion": "18", "isEnforcing": true, "issues": []}
        }})
    }

    fn block(name: &str, phase: Value) -> Value {
        json!({
            "id": "6F9619FF-8B86-D011-B42D-00C04FC964FF",
            "revision": 1,
            "phase": phase,
            "draft": {
                "name": name,
                "rules": {"blockedDomains": ["example.com"], "blockedAdultDomains": [], "blockedURLPatterns": []},
                "breakDelay": 60.0, "fullUnlockDelay": 60.0, "breakDuration": 60.0,
                "protectionMode": "softLock"
            }
        })
    }

    #[test]
    fn parses_commands_and_rejects_bad_arguments() {
        let id = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        assert_eq!(parse(&args(&["--version"])), Ok(Command::Version));
        assert_eq!(parse(&args(&["--version", "x"])), Err(CliError::Usage));
        assert_eq!(parse(&args(&["-h"])), Ok(Command::Help));
        assert_eq!(parse(&args(&[])), Err(CliError::Usage));
        assert_eq!(parse(&args(&["list", "x"])), Err(CliError::Usage));
        assert_eq!(parse(&args(&["agent-guidance", "x"])), Err(CliError::Usage));
        assert!(matches!(
            parse(&args(&["activate", id, "2"])),
            Ok(Command::Service(request))
                if matches!(*request, Request::Protected(ProtectedRequest::Activate(_)))
        ));
        assert_eq!(
            parse(&args(&["delete", "nope", "1"])),
            Err(CliError::failed("The block ID is invalid."))
        );
        assert_eq!(
            parse(&args(&["delete", id, "0"])),
            Err(CliError::failed("The expected revision is invalid."))
        );
        assert!(matches!(
            parse(&args(&["end", id])),
            Ok(Command::Service(request))
                if matches!(*request, Request::Protected(ProtectedRequest::RequestEnd(_)))
        ));
        assert_eq!(
            parse(&args(&["begin-live-update", id, "x"])),
            Err(CliError::Usage)
        );
    }

    #[test]
    fn prints_sorted_pretty_snapshots_and_service_errors() {
        let service = FakeService::new(vec![snapshot(json!([]))]);
        let output = run(&args(&["list"]), &service).unwrap();
        assert!(output.ends_with("}\n"));
        let keys: Vec<&str> = output
            .lines()
            .filter(|line| line.starts_with("  \""))
            .map(|line| line.trim().split('"').nth(1).unwrap())
            .collect();
        assert_eq!(keys, ["blocks", "effectiveRestrictions", "protection"]);
        let failing = FakeService::new(vec![
            json!({"error": {"code": "block_not_found", "message": "The block no longer exists."}}),
        ]);
        assert_eq!(
            run(
                &args(&["end", "6F9619FF-8B86-D011-B42D-00C04FC964FF"]),
                &failing
            ),
            Err(CliError::failed("The block no longer exists."))
        );
        let empty = FakeService::new(vec![json!({})]);
        assert_eq!(
            run(&args(&["list"]), &empty),
            Err(CliError::failed(INVALID_REPLY))
        );
    }

    #[test]
    fn uninstall_is_blocked_by_active_blocks_and_browser_protection() {
        let active = FakeService::new(vec![snapshot(json!([
            block("Work", json!({"active": {}})),
            block("Old", json!({"inactive": {}})),
        ]))]);
        assert_eq!(
            check_uninstall(&active),
            Err(CliError::UninstallBlocked(vec!["Work".to_owned()]))
        );

        let browser = FakeService::new(vec![
            snapshot(json!([block("Old", json!({"inactive": {}}))])),
            json!({"browserProtection": {"phase": "waitingForFullUnlock"}}),
        ]);
        assert_eq!(
            check_uninstall(&browser),
            Err(CliError::UninstallBlocked(vec![
                "Browser protection".to_owned()
            ]))
        );

        let unreadable = FakeService::new(vec![
            snapshot(json!([])),
            json!({"error": {"code": "service_error", "message": "Browser protection cannot be read."}}),
        ]);
        assert_eq!(
            check_uninstall(&unreadable),
            Err(CliError::failed("Browser protection cannot be read."))
        );

        let inactive = FakeService::new(vec![
            snapshot(json!([])),
            json!({"browserProtection": {"phase": "inactive"}}),
        ]);
        assert_eq!(check_uninstall(&inactive), Ok(()));

        let unknown = FakeService::new(vec![snapshot(json!([])), json!({})]);
        assert_eq!(
            check_uninstall(&unknown),
            Err(CliError::failed(INVALID_REPLY))
        );
    }
}
