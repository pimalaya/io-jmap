//! # Allocation tests
//!
//! Counts what decoding a method response allocates.
//!
//! Alone in its test binary, the counting allocator being global. The
//! count is kept per thread, so the harness threads do not disturb it.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fmt::Write,
    pin::pin,
};

use io_free::{
    buffer::ReadBufferNone,
    io::Io,
    pump::{Pump, PumpState},
};
use io_http::{
    coroutine::{Http, HttpOutput, HttpYield},
    rfc9110::{response::HttpResponse, status::HttpStatusCode},
};
use io_jmap::{
    rfc8620::session::JmapSession,
    rfc8621::email::get::{JmapEmailGetOptions, jmap_email_get},
};
use secrecy::SecretString;

const EMAILS: usize = 1000;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: every call is handed to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        // SAFETY: the caller upholds the contract of `realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// The body of one `Email/get` response of [`EMAILS`] emails, each with an
/// id and 20 properties the library does not model.
fn body() -> Vec<u8> {
    let mut list = String::new();

    for email in 0..EMAILS {
        let sep = if email == 0 { "" } else { "," };
        write!(list, r#"{sep}{{"id":"e{email}""#).unwrap();

        for property in 0..20 {
            write!(list, r#","x{property}":"some value {property}""#).unwrap();
        }

        list.push('}');
    }

    let body = format!(
        r#"{{"methodResponses":[["Email/get",{{"accountId":"a1","state":"s1","list":[{list}],"notFound":[]}},"c0"]],"sessionState":"s1"}}"#
    );

    body.into_bytes()
}

#[test]
fn unmodelled_properties_cost_no_allocation() {
    let session: JmapSession = serde_json::from_str(
        r#"{
            "username": "",
            "accounts": {},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"},
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": ""
        }"#,
    )
    .unwrap();
    let auth = SecretString::from("Bearer t");
    let opts = JmapEmailGetOptions::default();
    let get = pin!(jmap_email_get(
        Io::<Http>::new(),
        &session,
        &auth,
        Vec::new(),
        opts
    ));
    let mut pump = Pump::<Http, _, _>::new(get, ReadBufferNone::default());

    let PumpState::Yielded {
        request: HttpYield::Send(_),
        answer,
    } = pump.resume()
    else {
        panic!("expected the Email/get request");
    };

    let response = HttpResponse {
        status: HttpStatusCode(200),
        version: "HTTP/1.1".into(),
        headers: Vec::new(),
        body: body(),
    };

    let before = ALLOCATIONS.get();
    answer.reply(HttpOutput::Send(Ok(response)));
    let state = pump.resume();
    let allocations = ALLOCATIONS.get() - before;

    let PumpState::Complete(Ok(out)) = state else {
        panic!("the response did not decode");
    };
    assert_eq!(out.emails.len(), EMAILS);

    assert!(
        allocations < 2 * EMAILS,
        "{allocations} allocations for {EMAILS} emails: one string per email id, plus the buffers, where a JSON tree costs more than 40 per email"
    );
}
