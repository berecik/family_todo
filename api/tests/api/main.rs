//! The API's tests, against a throw-away PostgreSQL that Django migrated (see `support.rs`).
//! One test binary, so the template database is made once per run.

mod support;

mod endpoints;
mod limiter;
mod login;
mod passwords;
mod schema;
mod tokens;
