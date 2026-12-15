//! Login tokens: 256 random bits, given to the client once as base64url; the database keeps only
//! their SHA-256, and the fingerprint of the password they were issued under.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

const TOKEN_BYTES: usize = 32;
/// The length of a token's base64url text (no padding).
pub const TOKEN_CHARS: usize = 43;

/// A new token. Panics only when the operating system has no randomness to give.
pub fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `bytes` random bytes as hex (request ids).
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the operating system's random number generator failed");
    hex::encode(buf)
}

/// Whether `text` can be a token at all (checked before any database query).
pub fn looks_like_token(text: &str) -> bool {
    text.len() == TOKEN_CHARS
        && URL_SAFE_NO_PAD
            .decode(text)
            .is_ok_and(|b| b.len() == TOKEN_BYTES)
}

/// What `AuthToken.token_hash` holds: the hex SHA-256 of the token's text.
pub fn token_hash(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

/// `AuthToken.fingerprint_of(user)`: the hex SHA-256 of the user's whole stored password value
/// (the encoded hash string, UTF-8).
pub fn password_fingerprint(stored_password: &str) -> String {
    sha256_hex(stored_password.as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_well_formed() {
        let (a, b) = (new_token(), new_token());
        assert_ne!(a, b);
        assert!(looks_like_token(&a) && looks_like_token(&b));
        assert!(!looks_like_token(&a[1..]));
        assert!(!looks_like_token(&format!("{}=", &a[1..])));
        assert!(!looks_like_token(""));
        let hash = token_hash(&a);
        assert_eq!(hash.len(), 64);
        assert!(
            hash.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }

    #[test]
    fn fingerprint_is_hex_sha256_of_the_stored_value() {
        // hashlib.sha256(b"pbkdf2_sha256$1000$abc$xyz=").hexdigest()
        assert_eq!(
            password_fingerprint("pbkdf2_sha256$1000$abc$xyz="),
            "e3c76d9c7d4250d70ca9e71605ae98c971ed3de7cccfd80324bc835b0a6a7441"
        );
    }
}
