//! C interface for the Mac service. All messages are JSON, like `hp_core_call`.

use std::panic::{catch_unwind, AssertUnwindSafe};

use hard_pause_core::HpCoreBuffer;
use hard_pause_engine::{AppleDate, ClockReading, State};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::node::{Node, NodeConfig};
use crate::time::Roughtime;
use hard_pause_engine::sync::SyncRequest;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartInput {
    name: String,
    platform: String,
    #[serde(default)]
    saved: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExchangeInput {
    state: State,
    wall_time: AppleDate,
    continuous_time: f64,
    #[serde(default)]
    boot_identifier: Option<String>,
}

/// # Safety
/// `input` must point to `length` readable bytes.
unsafe fn read<'a, T: Deserialize<'a>>(input: *const u8, length: usize) -> Option<T> {
    if input.is_null() {
        return None;
    }
    serde_json::from_slice(unsafe { std::slice::from_raw_parts(input, length) }).ok()
}

/// # Safety
/// `out` must be writable.
unsafe fn write(out: *mut HpCoreBuffer, value: &impl Serialize) -> i32 {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return -2;
    };
    let bytes = Box::leak(bytes.into_boxed_slice());
    unsafe {
        *out = HpCoreBuffer {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
        }
    };
    0
}

/// Starts the node. Returns NULL when the input is invalid.
///
/// # Safety
/// `input` must point to `length` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hp_sync_start(input: *const u8, length: usize) -> *mut Node {
    let node = catch_unwind(AssertUnwindSafe(|| {
        let input: StartInput = unsafe { read(input, length) }?;
        let config = NodeConfig {
            name: input.name,
            platform: input.platform,
            saved: input.saved.map(String::into_bytes),
            discovery: true,
            log: Box::new(|message| eprintln!("Hard Pause sync: {message}")),
        };
        Node::start(config, Roughtime).ok()
    }));
    node.ok()
        .flatten()
        .map_or(std::ptr::null_mut(), |node| Box::into_raw(Box::new(node)))
}

/// Request `{"state","wallTime","continuousTime","bootIdentifier"}`. Response
/// `{"state"?,"save"?}`. Returns 0, -1 for invalid input or -2 for an internal failure.
///
/// # Safety
/// `node` must come from `hp_sync_start`, `input` must point to `length` readable bytes and
/// `out` must be writable. Release `*out` with `hp_core_free`.
#[no_mangle]
pub unsafe extern "C" fn hp_sync_exchange(
    node: *const Node,
    input: *const u8,
    length: usize,
    out: *mut HpCoreBuffer,
) -> i32 {
    let (Some(node), false) = (unsafe { node.as_ref() }, out.is_null()) else {
        return -1;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let Some(input) = (unsafe { read::<ExchangeInput>(input, length) }) else {
            return -1;
        };
        let reading = ClockReading {
            wall_time: input.wall_time,
            continuous_time: input.continuous_time,
            boot_identifier: input.boot_identifier,
        };
        let result = node.exchange(&input.state, &reading, false);
        let mut reply = json!({});
        if let Some(state) = result.state {
            reply["state"] = json!(state);
        }
        if let Some(save) = result.save {
            reply["save"] = Value::String(String::from_utf8_lossy(&save).into_owned());
        }
        unsafe { write(out, &reply) }
    }))
    .unwrap_or(-2)
}

/// The last `save` is on disk.
///
/// # Safety
/// `node` must come from `hp_sync_start`.
#[no_mangle]
pub unsafe extern "C" fn hp_sync_saved(node: *const Node) {
    if let Some(node) = unsafe { node.as_ref() } {
        let _ = catch_unwind(AssertUnwindSafe(|| node.saved()));
    }
}

/// Request: one `SyncRequest`. Response `{"sync":{...}}` or `{"error":{"code","message"}}`.
///
/// # Safety
/// As for `hp_sync_exchange`.
#[no_mangle]
pub unsafe extern "C" fn hp_sync_handle(
    node: *const Node,
    input: *const u8,
    length: usize,
    out: *mut HpCoreBuffer,
) -> i32 {
    let (Some(node), false) = (unsafe { node.as_ref() }, out.is_null()) else {
        return -1;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let Some(request) = (unsafe { read::<SyncRequest>(input, length) }) else {
            return -1;
        };
        unsafe { write(out, &node.reply(&request)) }
    }))
    .unwrap_or(-2)
}
