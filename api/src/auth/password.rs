//! Django's password hashes, verified: `pbkdf2_sha256$<iterations>$<salt>$<base64 hash>`.
//!
//! Only Django's default hasher is accepted. Any other algorithm, an unusable password (`!...`)
//! or a malformed value is a refusal, never a guess.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::Sha256;
use subtle::ConstantTimeEq;

const ALGORITHM: &str = "pbkdf2_sha256";
/// What Django's `PBKDF2PasswordHasher.iterations` is in the Django release the project runs
/// (6.1). The dummy verification uses it; a test compares it with Django's value.
pub const DJANGO_ITERATIONS: u32 = 1_500_000;
/// Stored values asking for more are refused, so a hash cannot be turned into a denial of
/// service. Django raises its count by about a fifth per release; this leaves room for years.
pub const MAX_ITERATIONS: u32 = 20_000_000;
/// Longer passwords are refused before any hashing.
pub const MAX_PASSWORD_BYTES: usize = 4096;
const HASH_BYTES: usize = 32;

/// A parsed `pbkdf2_sha256` value.
pub struct DjangoHash<'a> {
    pub iterations: u32,
    pub salt: &'a str,
    hash: [u8; HASH_BYTES],
}

/// Why a stored value cannot be verified. Only for logging and tests: the client always gets
/// the same answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unverifiable {
    /// `set_unusable_password()`: starts with `!`.
    Unusable,
    /// Another hasher (`argon2$...`, `bcrypt_sha256$...`, ...).
    Unsupported,
    /// `pbkdf2_sha256$...` that does not parse, or asks for too many iterations.
    Malformed,
}

impl<'a> DjangoHash<'a> {
    pub fn parse(encoded: &'a str) -> Result<DjangoHash<'a>, Unverifiable> {
        if encoded.starts_with('!') {
            return Err(Unverifiable::Unusable);
        }
        let mut parts = encoded.split('$');
        let (Some(algorithm), Some(iterations), Some(salt), Some(hash), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(if encoded.starts_with("pbkdf2_sha256$") {
                Unverifiable::Malformed
            } else {
                Unverifiable::Unsupported
            });
        };
        if algorithm != ALGORITHM {
            return Err(Unverifiable::Unsupported);
        }
        // Django writes the count in decimal without a sign or leading zeros.
        if iterations.is_empty()
            || iterations.starts_with('0')
            || !iterations.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Unverifiable::Malformed);
        }
        let iterations: u32 = iterations.parse().map_err(|_| Unverifiable::Malformed)?;
        if iterations > MAX_ITERATIONS || salt.is_empty() {
            return Err(Unverifiable::Malformed);
        }
        let decoded = STANDARD.decode(hash).map_err(|_| Unverifiable::Malformed)?;
        let hash: [u8; HASH_BYTES] = decoded.try_into().map_err(|_| Unverifiable::Malformed)?;
        Ok(DjangoHash {
            iterations,
            salt,
            hash,
        })
    }

    /// PBKDF2-HMAC-SHA256 of `password` with the stored salt (its ASCII text, as Django uses it)
    /// and count, compared in constant time. Slow on purpose: call it on a blocking thread.
    pub fn verify(&self, password: &str) -> bool {
        let computed = derive(password, self.salt, self.iterations);
        computed.ct_eq(&self.hash).into()
    }
}

fn derive(password: &str, salt: &str, iterations: u32) -> [u8; HASH_BYTES] {
    pbkdf2::pbkdf2_hmac_array::<Sha256, HASH_BYTES>(
        password.as_bytes(),
        salt.as_bytes(),
        iterations,
    )
}

/// Encodes as Django's `PBKDF2PasswordHasher.encode` does. Used for the dummy hash and tests;
/// the service never writes a password.
pub fn encode(password: &str, salt: &str, iterations: u32) -> String {
    let hash = derive(password, salt, iterations);
    format!("{ALGORITHM}${iterations}${salt}${}", STANDARD.encode(hash))
}

/// The work of one verification at Django's current count, against a fixed value no password
/// matches in practice: for a login whose user does not exist, is inactive, or has a hash that
/// cannot be verified, so that it takes as long as a wrong password.
pub fn dummy_verify(password: &str) {
    let dummy = DjangoHash {
        iterations: DJANGO_ITERATIONS,
        salt: "familytodo0dummy0salt0",
        hash: [0; HASH_BYTES],
    };
    std::hint::black_box(dummy.verify(password));
}

#[cfg(test)]
mod tests {
    use super::*;

    // pbkdf2_sha256 with 1 000 iterations, written by Django 6.1:
    // PBKDF2PasswordHasher().encode("correct horse", "abcdefghijklmnop", 1000)
    const DJANGO_1000: &str =
        "pbkdf2_sha256$1000$abcdefghijklmnop$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=";

    #[test]
    fn verifies_a_django_hash() {
        let h = DjangoHash::parse(DJANGO_1000).unwrap();
        assert_eq!((h.iterations, h.salt), (1000, "abcdefghijklmnop"));
        assert!(h.verify("correct horse"));
        assert!(!h.verify("correct horse "));
        assert!(!h.verify(""));
        assert_eq!(
            encode("correct horse", "abcdefghijklmnop", 1000),
            DJANGO_1000
        );
    }

    #[test]
    fn refuses_what_it_cannot_verify() {
        use Unverifiable::*;
        let cases = [
            ("!e0lUBnAYDQzzXkAkx8qzxL3bWfDRY0eMxFS5tdk4", Unusable),
            ("!", Unusable),
            (
                "argon2$argon2id$v=19$m=102400,t=2,p=8$c2FsdA$aGFzaA",
                Unsupported,
            ),
            ("bcrypt_sha256$$2b$12$abcdefghijklmnopqrstuv", Unsupported),
            ("pbkdf2_sha1$1000$salt$aGFzaA==", Unsupported),
            ("md5$salt$hash", Unsupported),
            ("", Unsupported),
            ("plain text", Unsupported),
            ("pbkdf2_sha256$1000$salt", Malformed),
            ("pbkdf2_sha256$1000$salt$hash$extra", Malformed),
            (
                "pbkdf2_sha256$$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$0$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$01000$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$-1$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$+1000$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$20000001$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$99999999999$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            (
                "pbkdf2_sha256$1000$$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps=",
                Malformed,
            ),
            ("pbkdf2_sha256$1000$salt$not base64!", Malformed),
            ("pbkdf2_sha256$1000$salt$aGFzaA==", Malformed), // 4 bytes, not 32
            (
                "pbkdf2_sha256$1000$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps",
                Malformed,
            ), // no padding
        ];
        for (value, expected) in cases {
            assert_eq!(DjangoHash::parse(value).err(), Some(expected), "{value}");
        }
    }

    #[test]
    fn the_count_cap_is_inclusive() {
        let at_cap = format!(
            "pbkdf2_sha256${MAX_ITERATIONS}$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps="
        );
        assert!(DjangoHash::parse(&at_cap).is_ok());
    }
}
