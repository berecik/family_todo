//! The API's tests, against a throw-away PostgreSQL that Django migrated (see `support.rs`).
//! One test binary, so the template database is made once per run.

mod idp;
mod support;

mod data;
mod endpoints;
mod hardening;
mod identity;
mod invitations;
mod limiter;
mod login;
mod logs;
mod passwords;
mod review;
mod schema;
mod social;
mod tokens;
