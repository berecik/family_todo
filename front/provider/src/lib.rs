//! Family Todo's front data provider: ONE crate for both fronts.
//!
//! ```text
//! React (front/web)      wasm-bindgen + tsify   \
//!                                                 >  provider::Provider  ->  app  ->  generated models (models_rs)
//! Flutter (front/mobile) flutter_rust_bridge    /                             |
//!                                                                           Store  <-  source (temporary: the HTTP API)
//! ```
//!
//! - [`app`]: what the app does with the data, once, against the generated models and a store.
//! - [`views`]: the plain structs that cross to the fronts (a row and its members' values).
//! - [`session`]: login, sign-in with a provider, logout.
//! - [`platform`]: the clock and the randomness of the platform the crate runs on.
//! - [`error`]: the one error the fronts see.
//! - [`source`]: **temporary until django_orm_bridge 0.5**: the store over the service's first API.
//! - [`provider`]: the type the fronts hold; [`inner`]: the same over any transport.

pub mod app;
pub mod error;
pub mod http;
pub mod inner;
pub mod platform;
pub mod provider;
pub mod session;
pub mod source;
pub mod views;

// Written by flutter_rust_bridge_codegen (`make front-mobile-bindings`) from `provider`.
#[cfg(not(target_arch = "wasm32"))]
#[rustfmt::skip]
mod frb_generated;

#[cfg(test)]
mod provider_tests;
#[cfg(test)]
mod testing;
