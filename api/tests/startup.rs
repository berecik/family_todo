//! What the service says when it cannot start (its own test binary: it runs the service's binary
//! and needs no database).

use std::process::Command;

const SERVICE: &str = env!("CARGO_BIN_EXE_family-todo-api");

/// Review of Task 18 (I-1): what the service logs when it cannot reach its database holds
/// nothing of the address. The driver's own error for an address it cannot parse quotes all of
/// it, the password too, and that line would be in the log of whatever runs the service.
#[test]
fn a_database_address_is_never_printed() {
    const SECRET: &str = "SEKRET-OF-tests-startup-rs";
    let cases = [
        // a `#` in a password that was not percent-encoded; a port that is no number
        (
            format!("postgres://app:pa#{SECRET}@127.0.0.1:5432/x"),
            "DATABASE_URL cannot be parsed",
        ),
        (
            format!("postgres://app:{SECRET}@127.0.0.1:port/x"),
            "DATABASE_URL cannot be parsed",
        ),
        // a host there is not
        (
            format!("postgres://app:{SECRET}@db.invalid:5432/x"),
            "the database cannot be reached",
        ),
    ];
    for (address, expected) in cases {
        let stopped = Command::new(SERVICE)
            .env("DATABASE_URL", &address)
            .env("BIND", "127.0.0.1:0")
            .env_remove("RUST_LOG")
            .output()
            .expect("the service's binary runs");
        assert!(!stopped.status.success(), "{expected}");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&stopped.stdout),
            String::from_utf8_lossy(&stopped.stderr)
        );
        assert!(said.contains(expected), "{said}");
        assert!(!said.contains(SECRET), "the password is printed: {said}");
        assert!(!said.contains("app:"), "the address is printed: {said}");
        assert!(
            !said.contains("127.0.0.1:5432") && !said.contains("db.invalid"),
            "the host is printed: {said}"
        );
    }
}
