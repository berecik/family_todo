//! Django's password hashes, verified: `pbkdf2_sha256$<iterations>$<salt>$<base64 hash>`.
//!
//! Only Django's default hasher is accepted. Any other algorithm, an unusable password (`!...`)
//! or a malformed value is a refusal, never a guess.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::Sha256;
use subtle::ConstantTimeEq;

const ALGORITHM: &str = "pbkdf2_sha256";
/// Django's default PBKDF2 count (`PBKDF2PasswordHasher.iterations`) in the Django version the
/// backend installs (6.1). Every login attempt does at least this much PBKDF2 work (see
/// [`verify_with_equal_work`]). It must follow Django: the API tests compare it with the count of a
/// hash Django makes, so a Django upgrade that raises it fails a test instead of silently letting
/// response times tell existing users from missing ones.
pub const CURRENT_DJANGO_ITERATIONS: u32 = 1_500_000;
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

/// PBKDF2 work whose result is thrown away: `iterations` rounds of `password` against a fixed
/// salt.
fn dummy_work(password: &str, iterations: u32) {
    if iterations > 0 {
        std::hint::black_box(derive(password, "familytodo0dummy0salt0", iterations));
    }
}

/// The PBKDF2 rounds a login attempt ran: on the stored hash, and thrown away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    pub real: u32,
    pub dummy: u32,
}

/// Verifies `password` against `stored` (None: no user, an inactive user, or a value that cannot
/// be verified) doing the same PBKDF2 work for every attempt, `max(stored count,
/// CURRENT_DJANGO_ITERATIONS)` rounds, so the time of the answer does not tell which case it was:
///
/// - nothing to verify: a dummy run at the current count;
/// - a hash with fewer rounds (an older Django, or tests): it, then a dummy run for the rest;
/// - a hash with more rounds (up to [`MAX_ITERATIONS`]; beyond that it does not parse): it alone.
///
/// Slow on purpose: call it on a blocking thread.
pub fn verify_with_equal_work(password: &str, stored: Option<&DjangoHash<'_>>) -> (bool, Work) {
    match stored {
        None => {
            dummy_work(password, CURRENT_DJANGO_ITERATIONS);
            (
                false,
                Work {
                    real: 0,
                    dummy: CURRENT_DJANGO_ITERATIONS,
                },
            )
        }
        Some(hash) => {
            let ok = hash.verify(password);
            let rest = CURRENT_DJANGO_ITERATIONS.saturating_sub(hash.iterations);
            dummy_work(password, rest);
            (
                ok,
                Work {
                    real: hash.iterations,
                    dummy: rest,
                },
            )
        }
    }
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
    fn every_attempt_does_the_same_work() {
        let low = DjangoHash::parse(DJANGO_1000).unwrap();
        let (ok, work) = verify_with_equal_work("correct horse", Some(&low));
        assert!(ok);
        assert_eq!(
            work,
            Work {
                real: 1000,
                dummy: CURRENT_DJANGO_ITERATIONS - 1000
            }
        );
        let (ok, work) = verify_with_equal_work("correct horse", None);
        assert!(!ok);
        assert_eq!(
            work,
            Work {
                real: 0,
                dummy: CURRENT_DJANGO_ITERATIONS
            }
        );
        // more rounds than Django's current count: those, nothing added
        let high = encode("pw", "salt", CURRENT_DJANGO_ITERATIONS + 1);
        let (ok, work) = verify_with_equal_work("pw", Some(&DjangoHash::parse(&high).unwrap()));
        assert!(ok);
        assert_eq!(
            work,
            Work {
                real: CURRENT_DJANGO_ITERATIONS + 1,
                dummy: 0
            }
        );
    }

    #[test]
    fn the_count_cap_is_inclusive() {
        let at_cap = format!(
            "pbkdf2_sha256${MAX_ITERATIONS}$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps="
        );
        assert!(DjangoHash::parse(&at_cap).is_ok());
    }
}
