//! The only unsafe module in core-ffi. Callers must pass valid readable input
//! slices, and may release only strings returned by this ABI with bxg_free_string.

#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use serde_json::Value;

#[cfg(test)]
use crate::host::{BxgHostCallbacks, HOST_CALLBACKS_ABI_VERSION};
#[cfg(test)]
use crate::invoke_create_with_host;
use crate::{
    input_limit, invoke_call, invoke_close, invoke_create_with_config, invoke_panic_response,
    invoke_response, operation_input_limit,
};

unsafe fn read_input(
    pointer: *const u8,
    length: usize,
    label: &str,
    max_bytes: usize,
) -> Result<String, String> {
    if length > max_bytes {
        return Err(format!("{label} exceeds the {max_bytes}-byte limit."));
    }
    if length == 0 {
        return Ok(String::new());
    }
    if pointer.is_null() {
        return Err(format!("{label} pointer is null for a non-empty input."));
    }
    let bytes = unsafe { slice::from_raw_parts(pointer, length) };
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{label} is not valid UTF-8."))?;
    Ok(text.to_owned())
}

fn into_c_string(text: String) -> *mut c_char {
    match CString::new(text) {
        Ok(value) => value.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn guarded<F>(operation: F) -> *mut c_char
where
    F: FnOnce() -> Result<Value, crate::ApiError>,
{
    match catch_unwind(AssertUnwindSafe(|| {
        into_c_string(invoke_response(operation()))
    })) {
        Ok(response) => response,
        Err(_) => into_c_string(invoke_panic_response()),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn bxg_abi_version() -> u32 {
    crate::abi_version()
}

/// # Safety
/// Each non-empty pointer must refer to a readable UTF-8 byte slice of the
/// given length for the duration of this call. Empty inputs may use null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bxg_client_create_json(
    device_json: *const u8,
    device_json_len: usize,
    profile_json: *const u8,
    profile_json_len: usize,
    config_json: *const u8,
    config_json_len: usize,
) -> *mut c_char {
    guarded(|| {
        let device =
            unsafe { read_input(device_json, device_json_len, "deviceJSON", input_limit()) }
                .map_err(|message| crate::ApiError::new("invalid_argument", &message))?;
        let profile =
            unsafe { read_input(profile_json, profile_json_len, "profileJSON", input_limit()) }
                .map_err(|message| crate::ApiError::new("invalid_argument", &message))?;
        let config =
            unsafe { read_input(config_json, config_json_len, "configJSON", input_limit()) }
                .map_err(|message| crate::ApiError::new("invalid_argument", &message))?;
        invoke_create_with_config(&device, &profile, &config)
    })
}

/// # Safety
/// Device/profile inputs follow the same contract as `bxg_client_create_json`.
/// `callbacks` must point to an initialized, correctly aligned `BxgHostCallbacks`
/// value readable for this call. Its opaque context must remain alive and thread-safe
/// until the client's close callback returns.
#[cfg(test)]
fn close_unaccepted_host_context(callbacks: &BxgHostCallbacks) {
    if callbacks.abi_version == HOST_CALLBACKS_ABI_VERSION
        && callbacks.struct_size >= std::mem::size_of::<BxgHostCallbacks>()
        && callbacks.exchange.is_some()
    {
        if let Some(close) = callbacks.close {
            unsafe { close(callbacks.context) };
        }
    }
}

/// Creates a client with platform-owned HTTP, signing, and registration callbacks.
///
/// # Safety
/// `callbacks` must point to a readable ABI prefix containing `abi_version` and
/// `struct_size`; when the declared size covers this ABI, the full initialized
/// callback table must be readable. Each non-null input pointer must be readable
/// for its corresponding length.
/// If the callback table has the supported ABI version/size and required `exchange`
/// function, its context ownership transfers to Core for this create
/// attempt. Core invokes `close` exactly once on rejected input or after client
/// shutdown. A structurally invalid callback table remains caller-owned.
#[cfg(test)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bxg_client_create_json_with_host(
    device_json: *const u8,
    device_json_len: usize,
    profile_json: *const u8,
    profile_json_len: usize,
    callbacks: *const BxgHostCallbacks,
) -> *mut c_char {
    guarded(|| {
        if callbacks.is_null() {
            return Err(crate::ApiError::new(
                "invalid_argument",
                "Host callbacks pointer must not be null.",
            ));
        }
        if (callbacks as usize) % std::mem::align_of::<BxgHostCallbacks>() != 0 {
            return Err(crate::ApiError::new(
                "invalid_argument",
                "Host callbacks pointer is not correctly aligned.",
            ));
        }
        // SAFETY: the ABI contract guarantees that the two-field prefix is readable.
        // addr_of! forms raw field pointers without creating a reference to the full table.
        let abi_version = unsafe { std::ptr::read(std::ptr::addr_of!((*callbacks).abi_version)) };
        // SAFETY: struct_size belongs to the same readable ABI prefix.
        let struct_size = unsafe { std::ptr::read(std::ptr::addr_of!((*callbacks).struct_size)) };
        if abi_version != HOST_CALLBACKS_ABI_VERSION
            || struct_size < std::mem::size_of::<BxgHostCallbacks>()
        {
            return Err(crate::ApiError::new(
                "invalid_argument",
                "Host callback ABI version or structure size is unsupported.",
            ));
        }
        // SAFETY: validated struct_size covers the full current table and alignment
        // was checked above before performing this whole-structure read.
        let callbacks = unsafe { std::ptr::read(callbacks) };
        let device = match unsafe {
            read_input(device_json, device_json_len, "deviceJSON", input_limit())
        } {
            Ok(value) => value,
            Err(message) => {
                close_unaccepted_host_context(&callbacks);
                return Err(crate::ApiError::new("invalid_argument", &message));
            }
        };
        let profile = match unsafe {
            read_input(profile_json, profile_json_len, "profileJSON", input_limit())
        } {
            Ok(value) => value,
            Err(message) => {
                close_unaccepted_host_context(&callbacks);
                return Err(crate::ApiError::new("invalid_argument", &message));
            }
        };
        invoke_create_with_host(&device, &profile, callbacks)
    })
}

/// # Safety
/// Operation and arguments must be readable UTF-8 byte slices for the supplied
/// lengths. Empty inputs may use null. The client handle must be the integer
/// returned in a successful create response.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bxg_client_call_json(
    handle: u64,
    operation: *const u8,
    operation_len: usize,
    arguments_json: *const u8,
    arguments_json_len: usize,
) -> *mut c_char {
    guarded(|| {
        let operation = unsafe { read_input(operation, operation_len, "operation", input_limit()) }
            .map_err(|message| crate::ApiError::new("invalid_argument", &message))?;
        let arguments = unsafe {
            read_input(
                arguments_json,
                arguments_json_len,
                "argumentsJSON",
                operation_input_limit(),
            )
        }
        .map_err(|message| crate::ApiError::new("invalid_argument", &message))?;
        invoke_call(handle, &operation, &arguments)
    })
}

/// # Safety
/// The handle must be a value previously returned by a successful create call.
/// A successful or timed-out close consumes the handle and it must not be reused.
#[unsafe(no_mangle)]
pub extern "C" fn bxg_client_close(handle: u64, grace_ms: u32) -> *mut c_char {
    guarded(|| invoke_close(handle, grace_ms))
}

/// # Safety
/// The pointer must be null or a string previously returned by this library's
/// create/call/close functions, and it may be released only once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bxg_free_string(value: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !value.is_null() {
            unsafe {
                drop(CString::from_raw(value));
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::{
        bxg_client_call_json, bxg_client_close, bxg_client_create_json,
        bxg_client_create_json_with_host, bxg_free_string, guarded,
    };
    use serde_json::Value;
    use std::ffi::CStr;
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use crate::{TestDispatchHook, invoke_create, lock_unpoison, lookup_client};

    #[repr(C)]
    struct TruncatedCallbacksHeader {
        abi_version: u32,
        struct_size: usize,
    }

    #[test]
    fn truncated_host_callback_table_is_rejected_before_full_table_read()
    -> Result<(), Box<dyn std::error::Error>> {
        let callbacks = TruncatedCallbacksHeader {
            abi_version: crate::HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<TruncatedCallbacksHeader>(),
        };
        let response = unsafe {
            bxg_client_create_json_with_host(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                (&callbacks as *const TruncatedCallbacksHeader).cast(),
            )
        };
        let envelope = raw_ffi_envelope(response).map_err(std::io::Error::other)?;
        assert_eq!(envelope["ok"].as_bool(), Some(false));
        assert_eq!(envelope["error"]["code"].as_str(), Some("invalid_argument"));
        Ok(())
    }

    #[test]
    fn invalid_utf8_with_optional_sign_still_releases_host_context_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering};

        unsafe extern "C" fn dummy_exchange(
            _context: *mut c_void,
            _input: *const u8,
            _input_len: usize,
            _output: *mut u8,
            _output_capacity: usize,
            _output_len: *mut usize,
        ) -> i32 {
            1
        }

        unsafe extern "C" fn count_close(context: *mut c_void) {
            if !context.is_null() {
                let count = unsafe { &*(context as *const AtomicUsize) };
                count.fetch_add(1, Ordering::SeqCst);
            }
        }

        let close_count = AtomicUsize::new(0);
        let callbacks = crate::host::BxgHostCallbacks {
            abi_version: crate::HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<crate::host::BxgHostCallbacks>(),
            context: (&close_count as *const AtomicUsize).cast_mut().cast(),
            exchange: Some(dummy_exchange),
            sign: None,
            registration_encode: None,
            cancel_all: None,
            close: Some(count_close),
        };
        let invalid_utf8 = [0xff_u8];
        let response = unsafe {
            bxg_client_create_json_with_host(
                invalid_utf8.as_ptr(),
                invalid_utf8.len(),
                std::ptr::null(),
                0,
                &callbacks,
            )
        };
        let envelope = raw_ffi_envelope(response).map_err(std::io::Error::other)?;
        assert_eq!(envelope["ok"].as_bool(), Some(false));
        assert_eq!(envelope["error"]["code"].as_str(), Some("invalid_argument"));
        assert_eq!(close_count.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn c_abi_create_call_close_and_allocator_contract() -> Result<(), Box<dyn std::error::Error>> {
        let device = br#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = unsafe {
            bxg_client_create_json(
                device.as_ptr(),
                device.len(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            )
        };
        assert!(!created.is_null());
        let created_text = unsafe { CStr::from_ptr(created) }.to_str()?;
        let created_json: Value = serde_json::from_str(created_text)?;
        assert_eq!(created_json["ok"].as_bool(), Some(true));
        let handle = created_json["result"]["handle"]
            .as_u64()
            .ok_or("created handle is missing")?;
        unsafe { bxg_free_string(created) };

        let operation = b"ProfileJSON";
        let arguments = b"{}";
        let profile_response = unsafe {
            bxg_client_call_json(
                handle,
                operation.as_ptr(),
                operation.len(),
                arguments.as_ptr(),
                arguments.len(),
            )
        };
        assert!(!profile_response.is_null());
        let profile_text = unsafe { CStr::from_ptr(profile_response) }.to_str()?;
        let profile_envelope: Value = serde_json::from_str(profile_text)?;
        assert_eq!(profile_envelope["ok"].as_bool(), Some(true));
        let profile_json = profile_envelope["result"]
            .as_str()
            .ok_or("profile result is not a string")?;
        let profile: Value = serde_json::from_str(profile_json)?;
        assert_eq!(profile["schema_version"].as_u64(), Some(1));
        unsafe { bxg_free_string(profile_response) };

        let closed = bxg_client_close(handle, 100);
        assert!(!closed.is_null());
        let closed_text = unsafe { CStr::from_ptr(closed) }.to_str()?;
        let closed_json: Value = serde_json::from_str(closed_text)?;
        assert_eq!(closed_json["ok"].as_bool(), Some(true));
        unsafe { bxg_free_string(closed) };
        Ok(())
    }

    #[test]
    fn c_abi_accepts_documented_full_size_service_payloads()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = br#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = raw_ffi_envelope(unsafe {
            bxg_client_create_json(
                device.as_ptr(),
                device.len(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            )
        })
        .map_err(std::io::Error::other)?;
        assert_eq!(created["ok"].as_bool(), Some(true));
        let handle = created["result"]["handle"]
            .as_u64()
            .ok_or("missing client handle")?;

        let seen_ids = (0..5_000)
            .map(|index| format!("persisted-seen-feed-item-id-{index:010}"))
            .collect::<Vec<_>>();
        let items = (0..20)
            .map(|index| serde_json::json!({
                "id": format!("feed-item-{index}"),
                "title": format!("episode title {}", "T".repeat(2_500)),
                "cover": format!("https://image.example.test/{index}.jpg?metadata={}", "C".repeat(2_500))
            }))
            .collect::<Vec<_>>();
        let feed_args = serde_json::json!({
            "items": items,
            "seen_ids": seen_ids,
            "limit": 20,
            "max_seen_ids": 5_000
        })
        .to_string();
        assert!(feed_args.len() > 64 * 1024 && feed_args.len() < 2 * 1024 * 1024);
        let feed_operation = b"FilterForYouFeed";
        let feed_result = raw_ffi_envelope(unsafe {
            bxg_client_call_json(
                handle,
                feed_operation.as_ptr(),
                feed_operation.len(),
                feed_args.as_bytes().as_ptr(),
                feed_args.len(),
            )
        })
        .map_err(std::io::Error::other)?;
        assert_eq!(feed_result["ok"].as_bool(), Some(true), "{feed_result}");
        assert_eq!(
            feed_result["result"]["items"].as_array().map(Vec::len),
            Some(20)
        );

        let make_entries = |device_id: &str, prefix: &str| {
            (0..1_000)
                .map(|index| {
                    serde_json::json!({
                        "id": format!("{prefix}-{index:04}"),
                        "series_id": "series-1",
                        "episode_id": "episode-1",
                        "text": format!("subtitle message {prefix} {index} {}", "D".repeat(64)),
                        "offset_ms": index * 1_000,
                        "created_at_ms": 0,
                        "likes": 0,
                        "device_id": device_id
                    })
                })
                .collect::<Vec<_>>()
        };
        let danmaku_args = serde_json::json!({
            "series_id": "series-1",
            "episode_id": "episode-1",
            "local": make_entries("phone", "local"),
            "remote": make_entries("tablet", "remote"),
            "now_ms": 1_000_000,
            "max_items": 2_000
        })
        .to_string();
        assert!(danmaku_args.len() > 64 * 1024 && danmaku_args.len() < 2 * 1024 * 1024);
        let danmaku_operation = b"MergeDanmakuPool";
        let danmaku_result = raw_ffi_envelope(unsafe {
            bxg_client_call_json(
                handle,
                danmaku_operation.as_ptr(),
                danmaku_operation.len(),
                danmaku_args.as_bytes().as_ptr(),
                danmaku_args.len(),
            )
        })
        .map_err(std::io::Error::other)?;
        assert_eq!(
            danmaku_result["ok"].as_bool(),
            Some(true),
            "{danmaku_result}"
        );
        assert_eq!(
            danmaku_result["result"]["items"].as_array().map(Vec::len),
            Some(2_000)
        );

        let prewarm_args = br#"{"enabled":true,"wifi_only":true,"on_wifi":true,"metered":false,"app_foreground":true,"max_total_bytes":16777216,"candidates":[{"episode_id":"episode-2","url_1080p":"https://cdn.example.test/e2.mp4","estimated_bytes":1048576,"cached":false}]}"#;
        let prewarm_operation = b"Plan1080pPrewarm";
        let prewarm_result = raw_ffi_envelope(unsafe {
            bxg_client_call_json(
                handle,
                prewarm_operation.as_ptr(),
                prewarm_operation.len(),
                prewarm_args.as_ptr(),
                prewarm_args.len(),
            )
        })
        .map_err(std::io::Error::other)?;
        assert_eq!(
            prewarm_result["ok"].as_bool(),
            Some(true),
            "{prewarm_result}"
        );

        let closed =
            raw_ffi_envelope(bxg_client_close(handle, 100)).map_err(std::io::Error::other)?;
        assert_eq!(closed["ok"].as_bool(), Some(true));
        Ok(())
    }

    fn raw_ffi_envelope(pointer: *mut std::os::raw::c_char) -> Result<Value, String> {
        if pointer.is_null() {
            return Err("C ABI returned a null response pointer".to_owned());
        }
        let text_result = unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .map(str::to_owned);
        // Always release the ABI-owned allocation, including when UTF-8 decoding fails.
        unsafe { bxg_free_string(pointer) };
        let text = text_result.map_err(|error| error.to_string())?;
        serde_json::from_str(&text).map_err(|error| error.to_string())
    }

    fn raw_ffi_call(handle: u64, operation: &'static str) -> Result<Value, String> {
        let arguments = b"{}";
        let pointer = unsafe {
            bxg_client_call_json(
                handle,
                operation.as_ptr(),
                operation.len(),
                arguments.as_ptr(),
                arguments.len(),
            )
        };
        raw_ffi_envelope(pointer)
    }

    fn raw_ffi_close(handle: u64) -> Result<Value, String> {
        raw_ffi_envelope(bxg_client_close(handle, 5_000))
    }

    fn assert_c_abi_close_drains_admitted_call(
        operation: &'static str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let created = invoke_create(
            r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#,
            "",
        )?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        let client = lookup_client(handle)?;
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let hook_entered = Arc::clone(&entered);
        let hook_release = Arc::clone(&release);
        let hook: TestDispatchHook = Arc::new(move |current| {
            if current == operation {
                hook_entered.wait();
                hook_release.wait();
            }
        });
        *lock_unpoison(&client.test_dispatch_hook) = Some(hook);

        let operation_thread = thread::spawn(move || raw_ffi_call(handle, operation));
        entered.wait();

        let (closing_tx, closing_rx) = mpsc::channel();
        let close_thread = thread::spawn(move || {
            let _ = closing_tx.send(());
            raw_ffi_close(handle)
        });
        let close_started = closing_rx.recv_timeout(Duration::from_secs(2)).is_ok();

        let deadline = Instant::now() + Duration::from_secs(2);
        while !client.call_gate.is_closing() && Instant::now() < deadline {
            thread::yield_now();
        }
        let admission_stopped = client.call_gate.is_closing();
        let close_returned_while_call_blocked = close_thread.is_finished();

        // Release the admitted call before asserting, so a failed expectation cannot
        // strand either test thread behind the synchronization barriers.
        release.wait();
        let operation_envelope = operation_thread
            .join()
            .map_err(|_| "C-ABI operation thread panicked")?
            .map_err(std::io::Error::other)?;
        let close_envelope = close_thread
            .join()
            .map_err(|_| "C-ABI close thread panicked")?
            .map_err(std::io::Error::other)?;

        assert!(
            close_started,
            "Close thread did not start within the bounded wait"
        );
        assert!(admission_stopped, "Close did not stop call admission");
        assert!(
            !close_returned_while_call_blocked,
            "Close returned while a pre-admitted C-ABI call was still blocked"
        );
        assert_eq!(operation_envelope["ok"].as_bool(), Some(true));
        assert_eq!(close_envelope["ok"].as_bool(), Some(true));
        assert!(
            lock_unpoison(&client.profile).is_none(),
            "profile state remained after C-ABI Close returned"
        );
        Ok(())
    }

    #[test]
    fn c_abi_close_drains_profile_json_before_releasing_profile_state()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_c_abi_close_drains_admitted_call("ProfileJSON")
    }

    #[test]
    fn c_abi_close_drains_profile_lifecycle_mutation() -> Result<(), Box<dyn std::error::Error>> {
        assert_c_abi_close_drains_admitted_call("ResetProfile")
    }

    #[test]
    fn guarded_abi_panic_returns_owned_error_envelope() -> Result<(), Box<dyn std::error::Error>> {
        let response = guarded(|| -> Result<Value, crate::ApiError> {
            std::panic::resume_unwind(Box::new("synthetic M7 panic-boundary regression"));
        });
        assert!(!response.is_null());
        let text = unsafe { CStr::from_ptr(response) }.to_str()?.to_owned();
        unsafe { bxg_free_string(response) };
        let envelope: Value = serde_json::from_str(&text)?;
        assert_eq!(envelope["ok"].as_bool(), Some(false));
        assert_eq!(envelope["error"]["code"].as_str(), Some("panic"));
        Ok(())
    }

    #[test]
    fn c_abi_contains_invalid_utf8_instead_of_unwinding() -> Result<(), Box<dyn std::error::Error>>
    {
        let invalid = [0xff_u8];
        let response = unsafe {
            bxg_client_create_json(
                invalid.as_ptr(),
                invalid.len(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            )
        };
        assert!(!response.is_null());
        let text = unsafe { CStr::from_ptr(response) }.to_str()?;
        let envelope: Value = serde_json::from_str(text)?;
        assert_eq!(envelope["ok"].as_bool(), Some(false));
        assert_eq!(envelope["error"]["code"].as_str(), Some("invalid_argument"));
        unsafe { bxg_free_string(response) };
        Ok(())
    }
}

#[cfg(test)]
mod catalog_device_recovery_integration_tests {
    use std::ffi::c_void;
    use std::slice;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    use serde_json::{Value, json};

    use crate::host::{BxgHostCallbacks, HOST_CALLBACKS_ABI_VERSION};
    use crate::{invoke_call, invoke_close, invoke_create_with_host};

    const DEVICE_JSON: &str = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
    const SEARCH_ARGS: &str = r#"{"query":"synthetic","cursor":"","pageSize":20}"#;
    const SEARCH_RESPONSE: &[u8] =
        include_bytes!("../../../fixtures/m3/catalog_search_response.json");

    #[derive(Default)]
    struct Counters {
        registrations: AtomicUsize,
        activations: AtomicUsize,
        catalog_requests: AtomicUsize,
    }

    struct HostContext {
        counters: Arc<Counters>,
        reject_first_catalog_requests: usize,
        rejection_barrier: Option<Arc<Barrier>>,
    }

    struct HostClient {
        handle: u64,
        context: *mut HostContext,
        counters: Arc<Counters>,
    }

    impl Drop for HostClient {
        fn drop(&mut self) {
            let _ = invoke_close(self.handle, 5_000);
            // SAFETY: invoke_close waits for CoreRuntime and CallbackHost Close
            // notifications, so the opaque context is no longer referenced.
            unsafe { drop(Box::from_raw(self.context)) };
        }
    }

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut output = String::with_capacity(input.len().saturating_add(2) / 3 * 4);
        for chunk in input.chunks(3) {
            let a = usize::from(chunk[0]);
            let b = chunk.get(1).copied().map(usize::from).unwrap_or_default();
            let c = chunk.get(2).copied().map(usize::from).unwrap_or_default();
            output.push(char::from(TABLE[a >> 2]));
            output.push(char::from(TABLE[((a & 0x03) << 4) | (b >> 4)]));
            output.push(if chunk.len() > 1 {
                char::from(TABLE[((b & 0x0f) << 2) | (c >> 6)])
            } else {
                '='
            });
            output.push(if chunk.len() > 2 {
                char::from(TABLE[c & 0x3f])
            } else {
                '='
            });
        }
        output
    }

    fn callback_json(input: *const u8, input_len: usize) -> Option<Value> {
        if input.is_null() || input_len == 0 {
            return None;
        }
        // SAFETY: CallbackHost passes a readable byte slice for input_len bytes.
        let bytes = unsafe { slice::from_raw_parts(input, input_len) };
        serde_json::from_slice(bytes).ok()
    }

    fn write_callback_json(
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
        value: &Value,
    ) -> i32 {
        if output.is_null() || output_len.is_null() {
            return 1;
        }
        let Ok(bytes) = serde_json::to_vec(value) else {
            return 1;
        };
        if bytes.len() > output_capacity {
            return 4;
        }
        // SAFETY: CallbackHost supplied output_capacity writable bytes and a valid
        // output_len pointer for the duration of this callback.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            output_len.write(bytes.len());
        }
        0
    }

    unsafe extern "C" fn exchange(
        context: *mut c_void,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if context.is_null() {
            return 1;
        }
        // SAFETY: The test keeps HostContext alive until invoke_close completes.
        let state = unsafe { &*context.cast::<HostContext>() };
        let Some(request) = callback_json(input, input_len) else {
            return 1;
        };
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            return 1;
        };

        let (status, body) = if url.contains("/service/2/device_register/") {
            let registration = state.counters.registrations.fetch_add(1, Ordering::SeqCst);
            let device_id = format!("710000000000{:04}", registration + 1);
            let install_id = format!("720000000000{:04}", registration + 1);
            (
                200,
                json!({
                    "device_id_str": device_id,
                    "install_id_str": install_id,
                    "klink_egdi": format!("synthetic-egdi-{registration}")
                })
                .to_string()
                .into_bytes(),
            )
        } else if url.contains("/service/2/app_alert_check/") {
            state.counters.activations.fetch_add(1, Ordering::SeqCst);
            (200, Vec::new())
        } else if url.contains("/reading/bookapi/search/tab/v") {
            let attempt = state
                .counters
                .catalog_requests
                .fetch_add(1, Ordering::SeqCst);
            if attempt < state.reject_first_catalog_requests {
                if let Some(barrier) = &state.rejection_barrier {
                    barrier.wait();
                }
                (
                    200,
                    br#"{"code":0,"BaseResp":{"StatusCode":263175}}"#.to_vec(),
                )
            } else {
                (200, SEARCH_RESPONSE.to_vec())
            }
        } else {
            (404, Vec::new())
        };

        write_callback_json(
            output,
            output_capacity,
            output_len,
            &json!({
                "status": status,
                "final_url": url,
                "headers": [],
                "body_base64": encode_base64(&body)
            }),
        )
    }

    unsafe extern "C" fn sign(
        context: *mut c_void,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if context.is_null() {
            return 1;
        }
        let Some(request) = callback_json(input, input_len) else {
            return 1;
        };
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            return 1;
        };
        write_callback_json(
            output,
            output_capacity,
            output_len,
            &json!({
                "url": url,
                "headers": []
            }),
        )
    }

    unsafe extern "C" fn registration_encode(
        context: *mut c_void,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if context.is_null() {
            return 1;
        }
        let Some(request) = callback_json(input, input_len) else {
            return 1;
        };
        let response = if request.get("operation").and_then(Value::as_str) == Some("x_ss_stub") {
            json!({"x_ss_stub": "0123456789ABCDEF0123456789ABCDEF"})
        } else {
            json!({"body_base64": encode_base64(b"synthetic-registration-envelope")})
        };
        write_callback_json(output, output_capacity, output_len, &response)
    }

    fn create_client(
        reject_first_catalog_requests: usize,
        rejection_barrier: Option<Arc<Barrier>>,
    ) -> Result<HostClient, Box<dyn std::error::Error>> {
        let counters = Arc::new(Counters::default());
        let context = Box::into_raw(Box::new(HostContext {
            counters: Arc::clone(&counters),
            reject_first_catalog_requests,
            rejection_barrier,
        }));
        let callbacks = BxgHostCallbacks {
            abi_version: HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<BxgHostCallbacks>(),
            context: context.cast(),
            exchange: Some(exchange),
            sign: Some(sign),
            registration_encode: Some(registration_encode),
            cancel_all: None,
            close: None,
        };
        let created = match invoke_create_with_host(DEVICE_JSON, "", callbacks) {
            Ok(value) => value,
            Err(error) => {
                // SAFETY: Client construction failed, so CallbackHost did not retain context.
                unsafe { drop(Box::from_raw(context)) };
                return Err(Box::new(error));
            }
        };
        let Some(handle) = created.get("handle").and_then(Value::as_u64) else {
            // SAFETY: A malformed create response means no usable client handle was returned.
            let _ = created;
            unsafe { drop(Box::from_raw(context)) };
            return Err("host-enabled client creation did not return a handle".into());
        };
        Ok(HostClient {
            handle,
            context,
            counters,
        })
    }

    #[test]
    fn ordinary_catalog_request_recovers_and_rebuilds_after_one_device_rejection()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = create_client(1, None)?;
        let _result = invoke_call(client.handle, "SearchCatalog", SEARCH_ARGS)?;
        assert_eq!(client.counters.registrations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.activations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.catalog_requests.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn ordinary_catalog_recovery_stops_after_the_single_retry_is_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let client = create_client(2, None)?;
        let result = invoke_call(client.handle, "SearchCatalog", SEARCH_ARGS);
        let error = match result {
            Ok(_) => {
                return Err("catalog request unexpectedly succeeded after two rejections".into());
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "device_registration");
        assert_eq!(client.counters.registrations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.activations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.catalog_requests.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn concurrent_catalog_device_rejections_share_one_identity_rotation()
    -> Result<(), Box<dyn std::error::Error>> {
        let barrier = Arc::new(Barrier::new(2));
        let client = create_client(2, Some(barrier))?;
        let handle_a = client.handle;
        let first = std::thread::spawn(move || invoke_call(handle_a, "SearchCatalog", SEARCH_ARGS));
        let handle_b = client.handle;
        let second =
            std::thread::spawn(move || invoke_call(handle_b, "SearchCatalog", SEARCH_ARGS));

        let first_result = first
            .join()
            .map_err(|_| std::io::Error::other("first catalog thread panicked"))?;
        let second_result = second
            .join()
            .map_err(|_| std::io::Error::other("second catalog thread panicked"))?;
        assert!(first_result.is_ok());
        assert!(second_result.is_ok());
        assert_eq!(client.counters.registrations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.activations.load(Ordering::SeqCst), 2);
        assert_eq!(client.counters.catalog_requests.load(Ordering::SeqCst), 4);
        Ok(())
    }
}

#[cfg(test)]
mod multi_stream_media_proxy_tests {
    use std::ffi::c_void;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::slice;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{Value, json};

    use crate::host::{BxgHostCallbacks, HOST_CALLBACKS_ABI_VERSION};
    use crate::{invoke_call, invoke_close, invoke_create_with_host};

    const DEVICE_JSON: &str = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
    const URL_A: &str = "https://media.example.invalid/stream-a.bin";
    const URL_B: &str = "https://media.example.invalid/stream-b.bin";

    struct ProxyHostContext {
        payload_a: Vec<u8>,
        payload_b: Vec<u8>,
        head_calls: AtomicUsize,
        get_calls_a: AtomicUsize,
        get_calls_b: AtomicUsize,
    }

    struct ProxyTestClient {
        handle: u64,
        context: *mut ProxyHostContext,
    }

    impl Drop for ProxyTestClient {
        fn drop(&mut self) {
            let _ = invoke_close(self.handle, 5_000);
            // SAFETY: invoke_close drains media-proxy and host callbacks before returning.
            unsafe { drop(Box::from_raw(self.context)) };
        }
    }

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut output = String::with_capacity(input.len().saturating_add(2) / 3 * 4);
        for chunk in input.chunks(3) {
            let a = usize::from(chunk[0]);
            let b = chunk.get(1).copied().map(usize::from).unwrap_or_default();
            let c = chunk.get(2).copied().map(usize::from).unwrap_or_default();
            output.push(char::from(TABLE[a >> 2]));
            output.push(char::from(TABLE[((a & 0x03) << 4) | (b >> 4)]));
            output.push(if chunk.len() > 1 {
                char::from(TABLE[((b & 0x0f) << 2) | (c >> 6)])
            } else {
                '='
            });
            output.push(if chunk.len() > 2 {
                char::from(TABLE[c & 0x3f])
            } else {
                '='
            });
        }
        output
    }

    unsafe extern "C" fn media_exchange(
        context: *mut c_void,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if context.is_null() || input.is_null() || output.is_null() || output_len.is_null() {
            return 1;
        }
        // SAFETY: context is owned by ProxyTestClient until after invoke_close returns.
        let state = unsafe { &*context.cast::<ProxyHostContext>() };
        // SAFETY: the host callback contract supplies a readable input buffer.
        let bytes = unsafe { slice::from_raw_parts(input, input_len) };
        let Ok(request) = serde_json::from_slice::<Value>(bytes) else {
            return 1;
        };
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let url = request.get("url").and_then(Value::as_str).unwrap_or("");
        let payload = if url == URL_A {
            if method == "HEAD" {
                state.head_calls.fetch_add(1, Ordering::SeqCst);
            } else {
                state.get_calls_a.fetch_add(1, Ordering::SeqCst);
            }
            &state.payload_a
        } else if url == URL_B {
            if method == "HEAD" {
                state.head_calls.fetch_add(1, Ordering::SeqCst);
            } else {
                state.get_calls_b.fetch_add(1, Ordering::SeqCst);
            }
            &state.payload_b
        } else {
            return 6;
        };

        let range_header = request
            .get("headers")
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter().find_map(|pair| {
                    let arr = pair.as_array()?;
                    let key = arr.first()?.as_str()?;
                    let value = arr.get(1)?.as_str()?;
                    key.eq_ignore_ascii_case("range").then_some(value)
                })
            });
        let total = payload.len();
        let (status, headers, body_slice) = if method == "HEAD" {
            (
                200,
                vec![
                    ("Content-Type", "application/octet-stream".to_owned()),
                    ("Content-Length", total.to_string()),
                ],
                &[][..],
            )
        } else if let Some(bounds) = range_header.and_then(|value| value.strip_prefix("bytes=")) {
            let Some((start_text, end_text)) = bounds.split_once('-') else {
                return 1;
            };
            let Ok(start) = start_text.parse::<usize>() else {
                return 1;
            };
            let end = end_text
                .parse::<usize>()
                .unwrap_or_else(|_| total.saturating_sub(1))
                .min(total.saturating_sub(1));
            if start > end || end >= total {
                return 1;
            }
            let body = &payload[start..=end];
            (
                206,
                vec![
                    ("Content-Type", "application/octet-stream".to_owned()),
                    ("Content-Length", body.len().to_string()),
                    ("Content-Range", format!("bytes {start}-{end}/{total}")),
                ],
                body,
            )
        } else {
            (
                200,
                vec![
                    ("Content-Type", "application/octet-stream".to_owned()),
                    ("Content-Length", total.to_string()),
                ],
                payload.as_slice(),
            )
        };
        let response = json!({
            "status": status,
            "final_url": url,
            "headers": headers,
            "body_base64": encode_base64(body_slice)
        });
        let Ok(encoded) = serde_json::to_vec(&response) else {
            return 1;
        };
        if encoded.len() > output_capacity {
            return 4;
        }
        // SAFETY: output capacity is checked above.
        unsafe {
            std::ptr::copy_nonoverlapping(encoded.as_ptr(), output, encoded.len());
            output_len.write(encoded.len());
        }
        0
    }

    fn fetch_http(
        local_url: &str,
        capability: &str,
        range: Option<&str>,
    ) -> Result<(u16, Vec<u8>), Box<dyn std::error::Error>> {
        let rest = local_url
            .strip_prefix("http://")
            .ok_or("expected http://")?;
        let (address, path) = rest.split_once('/').ok_or("missing path")?;
        let request_range = range.unwrap_or("full");
        let socket = TcpStream::connect(address)?;
        socket.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        let mut stream = BufReader::new(socket);
        let mut request = format!(
            "GET /{path} HTTP/1.1\r\nHost: {address}\r\nX-BXG-Capability: {capability}\r\nConnection: close\r\n"
        );
        if let Some(range) = range {
            request.push_str(&format!("Range: {range}\r\n"));
        }
        request.push_str("\r\n");
        stream.get_mut().write_all(request.as_bytes())?;
        stream.get_mut().flush()?;

        let mut head = String::new();
        loop {
            let mut line = String::new();
            let read = stream.read_line(&mut line).map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "read response headers failed for {path} range={request_range}: {error}"
                    ),
                )
            })?;
            if read == 0 {
                return Err(format!(
                    "connection closed before response headers for {path} range={request_range}"
                )
                .into());
            }
            let is_end = line == "\r\n";
            head.push_str(&line);
            if is_end {
                break;
            }
            if head.len() > 32 * 1024 {
                return Err("HTTP response headers exceed test limit".into());
            }
        }
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or("missing HTTP status")?;
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .ok_or("missing HTTP Content-Length")?;
        if content_length > 2 * 1024 * 1024 {
            return Err("HTTP test response exceeds body limit".into());
        }
        let mut body = vec![0; content_length];
        let mut received = 0usize;
        while received < content_length {
            let result = stream.read(&mut body[received..]);
            match result {
                Ok(0) => {
                    return Err(format!(
                        "early EOF for {path} range={request_range} status={status}: expected {content_length} bytes, received {received}; headers={head:?}"
                    ).into());
                }
                Ok(count) => received += count,
                Err(error) => {
                    return Err(format!(
                        "read body failed for {path} range={request_range} status={status}: expected {content_length} bytes, received {received}; error={error}; headers={head:?}"
                    ).into());
                }
            }
        }
        Ok((status, body))
    }

    #[test]
    fn resident_proxy_reuses_urls_serves_independent_streams_and_prefetches_in_one_rtt()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload_a: Vec<u8> = (0..128 * 1024)
            .map(|index| ((index * 7) % 251) as u8)
            .collect();
        let payload_b: Vec<u8> = (0..96 * 1024)
            .map(|index| ((index * 13 + 5) % 251) as u8)
            .collect();
        let expected_a = payload_a.clone();
        let expected_b = payload_b.clone();
        let context = Box::into_raw(Box::new(ProxyHostContext {
            payload_a,
            payload_b,
            head_calls: AtomicUsize::new(0),
            get_calls_a: AtomicUsize::new(0),
            get_calls_b: AtomicUsize::new(0),
        }));
        let callbacks = BxgHostCallbacks {
            abi_version: HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<BxgHostCallbacks>(),
            context: context.cast(),
            exchange: Some(media_exchange),
            sign: None,
            registration_encode: None,
            cancel_all: None,
            close: None,
        };
        let created = invoke_create_with_host(DEVICE_JSON, "", callbacks)?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        let client = ProxyTestClient { handle, context };

        let reg_a = invoke_call(
            client.handle,
            "RegisterMediaProxyStream",
            &json!({"url": URL_A}).to_string(),
        )?;
        let reg_b = invoke_call(
            client.handle,
            "RegisterMediaProxyStream",
            &json!({"url": URL_B}).to_string(),
        )?;
        assert_eq!(reg_a["reused"].as_bool(), Some(false));
        assert_eq!(reg_b["reused"].as_bool(), Some(false));
        assert_eq!(reg_b["active_streams"].as_u64(), Some(2));
        let cap_a = reg_a["headers"]["X-BXG-Capability"]
            .as_str()
            .ok_or("missing capability A")?;
        let cap_b = reg_b["headers"]["X-BXG-Capability"]
            .as_str()
            .ok_or("missing capability B")?;
        assert_eq!(cap_a, cap_b);

        let reg_a_again = invoke_call(
            client.handle,
            "RegisterMediaProxyStream",
            &json!({"url": URL_A}).to_string(),
        )?;
        assert_eq!(reg_a_again["reused"].as_bool(), Some(true));
        assert_eq!(reg_a_again["stream_id"], reg_a["stream_id"]);

        let url_a = reg_a["url"]
            .as_str()
            .ok_or("missing local url A")?
            .to_owned();
        let url_b = reg_b["url"]
            .as_str()
            .ok_or("missing local url B")?
            .to_owned();
        let capability = Arc::new(cap_a.to_owned());
        let cap_a = Arc::clone(&capability);
        let cap_b = Arc::clone(&capability);
        let thread_a = std::thread::spawn(move || {
            fetch_http(&url_a, &cap_a, None)
                .map_err(|error| format!("full stream {url_a}: {error}"))
        });
        let thread_b = std::thread::spawn(move || {
            fetch_http(&url_b, &cap_b, Some("bytes=1024-4095"))
                .map_err(|error| format!("ranged stream {url_b}: {error}"))
        });
        let (status_a, body_a) = thread_a
            .join()
            .map_err(|_| "stream A thread panicked")?
            .map_err(std::io::Error::other)?;
        let (status_b, body_b) = thread_b
            .join()
            .map_err(|_| "stream B thread panicked")?
            .map_err(std::io::Error::other)?;
        assert_eq!(status_a, 200);
        assert_eq!(body_a, expected_a);
        assert_eq!(status_b, 206);
        assert_eq!(body_b, expected_b[1024..=4095]);

        // SAFETY: the callback context remains owned by client until Drop.
        let state = unsafe { &*client.context };
        assert_eq!(
            state.head_calls.load(Ordering::SeqCst),
            0,
            "initial prefetch should not issue HEAD"
        );
        assert_eq!(
            state.get_calls_a.load(Ordering::SeqCst),
            1,
            "metadata prefetch should satisfy the initial stream"
        );

        let stream_id_a = reg_a["stream_id"].as_str().ok_or("missing stream id A")?;
        let unregistered = invoke_call(
            client.handle,
            "UnregisterMediaProxyStream",
            &json!({"stream_id": stream_id_a}).to_string(),
        )?;
        assert_eq!(unregistered["removed"].as_bool(), Some(true));
        assert_eq!(unregistered["active_streams"].as_u64(), Some(1));
        let (gone_status, _) = fetch_http(
            reg_a["url"].as_str().ok_or("missing url A")?,
            &capability,
            None,
        )?;
        assert_eq!(gone_status, 404);
        let (still_ok, full_b) = fetch_http(
            reg_b["url"].as_str().ok_or("missing url B")?,
            &capability,
            None,
        )?;
        assert_eq!(still_ok, 200);
        assert_eq!(full_b, expected_b);

        for index in 0..17 {
            let url = format!("https://media.example.invalid/lru-{index}.bin");
            let _ = invoke_call(
                client.handle,
                "RegisterMediaProxyStream",
                &json!({"url": url}).to_string(),
            )?;
        }
        let status = invoke_call(client.handle, "GetMediaProxyStatus", "{}")?;
        assert_eq!(status["active_streams"].as_u64(), Some(16));
        let stream_rows = status["streams"].as_array().ok_or("missing stream rows")?;
        let b_id = reg_b["stream_id"].as_str().ok_or("missing stream id B")?;
        assert!(
            !stream_rows
                .iter()
                .any(|row| row["stream_id"].as_str() == Some(b_id)),
            "LRU should evict the least-recently-used registered stream"
        );
        Ok(())
    }
}
