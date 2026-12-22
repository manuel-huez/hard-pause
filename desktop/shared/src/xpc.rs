//! Request and reply bytes over XPC. launchd owns the endpoint names of the service, so a
//! client always reaches the service that root installed. The service checks the user and
//! the code signature of each client; XPC drops every message of a client that fails.

use std::ffi::{c_char, c_int, c_void, CString};
use std::fmt;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use block2::{Block, RcBlock};

type Object = *mut c_void;

#[repr(C)]
struct Type {
    _opaque: [u8; 0],
}

extern "C" {
    static _xpc_type_connection: Type;
    static _xpc_type_dictionary: Type;
    static _xpc_error_connection_invalid: Type;

    fn xpc_get_type(object: Object) -> *const Type;
    fn xpc_retain(object: Object) -> Object;
    fn xpc_release(object: Object);
    fn xpc_connection_create_mach_service(name: *const c_char, queue: Object, flags: u64)
        -> Object;
    fn xpc_connection_set_event_handler(connection: Object, handler: &Block<dyn Fn(Object)>);
    fn xpc_connection_set_peer_code_signing_requirement(
        connection: Object,
        requirement: *const c_char,
    ) -> c_int;
    fn xpc_connection_get_euid(connection: Object) -> u32;
    fn xpc_connection_activate(connection: Object);
    fn xpc_connection_cancel(connection: Object);
    fn xpc_connection_send_message(connection: Object, message: Object);
    fn xpc_connection_send_barrier(connection: Object, barrier: &Block<dyn Fn()>);
    fn xpc_connection_send_message_with_reply(
        connection: Object,
        message: Object,
        queue: Object,
        handler: &Block<dyn Fn(Object)>,
    );
    fn xpc_dictionary_create(keys: *const c_void, values: *const c_void, count: usize) -> Object;
    fn xpc_dictionary_create_reply(message: Object) -> Object;
    fn xpc_dictionary_set_data(
        dictionary: Object,
        key: *const c_char,
        bytes: *const c_void,
        length: usize,
    );
    fn xpc_dictionary_get_data(
        dictionary: Object,
        key: *const c_char,
        length: *mut usize,
    ) -> *const c_void;
}

const LISTENER: u64 = 1;
const PRIVILEGED: u64 = 2;
const PAYLOAD: *const c_char = c"payload".as_ptr();

#[derive(Debug)]
pub enum XpcError {
    /// The service is not running, or it refused this program.
    Unavailable(String),
    TimedOut(Duration),
}

impl fmt::Display for XpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => f.write_str(message),
            Self::TimedOut(timeout) => write!(
                f,
                "The Hard Pause service did not respond within {} seconds.",
                timeout.as_secs()
            ),
        }
    }
}

impl std::error::Error for XpcError {}

/// The payload of a message; `None` when `object` is an error or has no payload.
///
/// # Safety
/// `object` must be a live XPC object.
unsafe fn payload(object: Object) -> Option<Vec<u8>> {
    unsafe {
        if xpc_get_type(object) != &raw const _xpc_type_dictionary {
            return None;
        }
        let mut length = 0;
        let bytes = xpc_dictionary_get_data(object, PAYLOAD, &mut length);
        (!bytes.is_null()).then(|| std::slice::from_raw_parts(bytes.cast(), length).to_vec())
    }
}

/// # Safety
/// `message` must be a live XPC dictionary.
unsafe fn set_payload(message: Object, bytes: &[u8]) {
    unsafe { xpc_dictionary_set_data(message, PAYLOAD, bytes.as_ptr().cast(), bytes.len()) }
}

/// Sends one request to a service in the system domain and returns the reply bytes.
pub fn call(endpoint: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, XpcError> {
    call_with_flags(endpoint, request, timeout, PRIVILEGED)
}

fn call_with_flags(
    endpoint: &str,
    request: &[u8],
    timeout: Duration,
    flags: u64,
) -> Result<Vec<u8>, XpcError> {
    let unavailable =
        || XpcError::Unavailable("The Hard Pause service is not available.".to_owned());
    let name = CString::new(endpoint).map_err(|_| unavailable())?;
    let (sender, receiver) = mpsc::channel();
    let ignore = RcBlock::new(|_: Object| {});
    let answered = RcBlock::new(move |reply: Object| {
        // SAFETY: XPC passes a live object.
        let _ = sender.send(unsafe { payload(reply) });
    });
    // SAFETY: valid name; XPC copies both blocks. The message and our reference to the
    // connection are released once. Cancelling answers a late reply handler with an error.
    let reply = unsafe {
        let connection =
            xpc_connection_create_mach_service(name.as_ptr(), std::ptr::null_mut(), flags);
        xpc_connection_set_event_handler(connection, &ignore);
        xpc_connection_activate(connection);
        let message = xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0);
        set_payload(message, request);
        xpc_connection_send_message_with_reply(
            connection,
            message,
            std::ptr::null_mut(),
            &answered,
        );
        xpc_release(message);
        let reply = receiver.recv_timeout(timeout);
        xpc_connection_cancel(connection);
        xpc_release(connection);
        reply
    };
    match reply {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(unavailable()),
        Err(_) => Err(XpcError::TimedOut(timeout)),
    }
}

/// Who may use an endpoint.
#[derive(Clone)]
pub struct Peers {
    pub uid: u32,
    /// A code signing requirement in Apple's requirement language.
    pub requirement: String,
}

/// A reply, and an action to run after it was sent.
pub struct Response {
    pub reply: Vec<u8>,
    pub then: Option<Box<dyn Fn() + Send>>,
}

impl From<Vec<u8>> for Response {
    fn from(reply: Vec<u8>) -> Self {
        Self { reply, then: None }
    }
}

type Handler = dyn Fn(&[u8]) -> Response + Send + Sync;

/// Serves an endpoint that launchd registered for this process. Requests run on XPC's
/// threads. The endpoint stays open until the process ends.
pub fn serve(
    endpoint: &str,
    peers: Peers,
    handler: impl Fn(&[u8]) -> Response + Send + Sync + 'static,
) -> Result<(), String> {
    let name = CString::new(endpoint).map_err(|_| "the endpoint name is invalid")?;
    let requirement = CString::new(peers.requirement).map_err(|_| "the requirement is invalid")?;
    let handler: Arc<Handler> = Arc::new(handler);
    let accept = RcBlock::new(move |peer: Object| {
        // SAFETY: XPC passes a live object. Only connections are used.
        unsafe {
            if xpc_get_type(peer) != &raw const _xpc_type_connection {
                return;
            }
            let refused = xpc_connection_get_euid(peer) != peers.uid
                || xpc_connection_set_peer_code_signing_requirement(peer, requirement.as_ptr())
                    != 0;
            let handler = (!refused).then(|| handler.clone());
            serve_peer(peer, handler);
        }
    });
    // SAFETY: valid name; XPC copies the block. The listener is never released.
    unsafe {
        let listener =
            xpc_connection_create_mach_service(name.as_ptr(), std::ptr::null_mut(), LISTENER);
        xpc_connection_set_event_handler(listener, &accept);
        xpc_connection_activate(listener);
    }
    Ok(())
}

/// Answers the messages of one client. Without a handler the client is refused.
///
/// # Safety
/// `peer` must be a new connection from a listener.
unsafe fn serve_peer(peer: Object, handler: Option<Arc<Handler>>) {
    let refused = handler.is_none();
    let connection = peer as usize;
    let events = RcBlock::new(move |event: Object| {
        let peer = connection as Object;
        // SAFETY: XPC passes a live object, and `peer` is retained until its last event.
        unsafe {
            if event.cast_const().cast::<Type>() == &raw const _xpc_error_connection_invalid {
                xpc_release(peer);
                return;
            }
            let (Some(handler), Some(request)) = (&handler, payload(event)) else {
                return;
            };
            let reply = xpc_dictionary_create_reply(event);
            if reply.is_null() {
                return;
            }
            let response = handler(&request);
            set_payload(reply, &response.reply);
            xpc_connection_send_message(peer, reply);
            xpc_release(reply);
            if let Some(then) = response.then {
                xpc_connection_send_barrier(peer, &RcBlock::new(then));
            }
        }
    });
    // SAFETY: a new connection needs a handler and an activation, also to be cancelled.
    unsafe {
        xpc_retain(peer);
        xpc_connection_set_event_handler(peer, &events);
        xpc_connection_activate(peer);
        if refused {
            xpc_connection_cancel(peer);
        }
    }
}
