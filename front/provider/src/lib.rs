//! Family Todo's front data provider: ONE crate for both fronts.
//!
//! ```text
//! React (front/web)      wasm-bindgen + tsify   \
//!                                                 >  Data (generated) + own functions (custom)  ->  models_rs
//! Flutter (front/mobile) flutter_rust_bridge    /           |
//!                                                     SessionStore  <-  the service's data API
//! ```
//!
//! - [`generated`]: written by `orm_bridge generate --target dart|typescript --provider`
//!   (`make front-provider`): `Data`, `DataSession`, the views of the models, the error.
//! - [`custom`]: created once by it, then Family Todo's: how the front reaches the service
//!   (`connect`), the texts of its errors (`messages`), its own functions (`app`: `Data::connect`,
//!   the sign-in, the invitations, adding and renaming a todo).
//! - [`account`]: what is not data, under the session rule; [`app`]: what the app does with the
//!   rows beyond a model's operations; [`views`]: what crosses and is no model's row;
//!   [`session`]: login, sign-in with a provider, logout; [`http`]: the service's endpoints;
//!   [`platform`]: the clock and the randomness of the platform.

pub mod account;
pub mod app;
pub mod custom;
pub mod generated;
pub mod http;
pub mod platform;
pub mod session;
pub mod views;

pub use generated::data::{Data, DataSession};
pub use generated::error::{ErrorKind, ProviderError};
pub use generated::views::*;

// What flutter_rust_bridge_codegen writes (from `generated::data` and `custom::app`, as the
// Flutter project's flutter_rust_bridge.yaml names them). Declared here, below the crate's
// comment: in a lib.rs that does not declare it the codegen adds the line itself, at the very
// top, and the crate no longer compiles (E0753).
#[cfg(not(target_arch = "wasm32"))]
#[rustfmt::skip]
mod frb_generated;

#[cfg(test)]
mod provider_tests;
#[cfg(test)]
mod testing;
