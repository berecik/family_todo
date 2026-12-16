//! Family Todo's front data provider: ONE crate for both fronts.
//!
//! ```text
//! React (front/web)      wasm-bindgen + tsify   \
//!                                                 >  provider::Provider  ->  app  ->  generated models (models_rs)
//! Flutter (front/mobile) flutter_rust_bridge    /                             |
//!                                                                           Store  <-  remote: RemoteStore, the service's data API
//! ```
//!
//! - [`app`]: what the app does with the data, once, against the generated models and a store.
//! - [`views`]: the plain structs that cross to the fronts (a row and its members' values).
//! - [`session`]: login, sign-in with a provider, logout.
//! - [`platform`]: the clock and the randomness of the platform the crate runs on.
//! - [`error`]: the one error the fronts see.
//! - [`remote`]: the store: django_orm_bridge's `RemoteStore`, a connection per session.
//! - [`connect`]: that connection, a WebSocket with the token on its upgrade request.
//! - [`provider`]: the type the fronts hold; [`inner`]: the same over any transport.

pub mod app;
pub mod connect;
pub mod error;
pub mod http;
pub mod inner;
pub mod platform;
pub mod provider;
pub mod remote;
pub mod session;
pub mod views;

// Written by flutter_rust_bridge_codegen (`make front-mobile-bindings`) from `provider`.
#[cfg(not(target_arch = "wasm32"))]
#[rustfmt::skip]
mod frb_generated;

#[cfg(test)]
mod provider_tests;
#[cfg(test)]
mod testing;
