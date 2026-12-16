//! What the platform gives and Rust's standard library does not have everywhere: the time, and
//! random bytes. In a browser both are the browser's (`Date.now()`, `crypto.getRandomValues`).

use django_orm_bridge::types::DateTime;

/// Now, as the models' date-time type.
pub fn now() -> DateTime {
    chrono::DateTime::from_timestamp_millis(unix_millis())
        .unwrap_or_default()
        .fixed_offset()
}

#[cfg(not(target_arch = "wasm32"))]
fn unix_millis() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

#[cfg(target_arch = "wasm32")]
fn unix_millis() -> i64 {
    js_sys::Date::now() as i64
}

/// Random bytes from the operating system (the browser's `crypto` on the web). An error says
/// the platform has no randomness to give: nothing is then made up.
#[cfg(not(target_arch = "wasm32"))]
pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        /// `crypto.getRandomValues`, of the page or the worker.
        #[wasm_bindgen(catch, js_namespace = crypto, js_name = getRandomValues)]
        pub fn get_random_values(bytes: &mut [u8]) -> Result<(), JsValue>;
    }
}

#[cfg(target_arch = "wasm32")]
pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    web::get_random_values(&mut bytes)
        .map_err(|_| "the browser gave no random values".to_owned())?;
    Ok(bytes)
}
