//! PBKDF2 verification against hashes Django made.

use family_todo_api::auth::password::{CURRENT_DJANGO_ITERATIONS, DjangoHash, encode};
use serde_json::json;

use crate::support::{TestDb, django, new_password};

#[tokio::test]
async fn django_hashes_verify_and_encode_alike() {
    let db = TestDb::migrated().await;
    let unicode = format!("zażółć gęślą jaźń {}", new_password());
    let cases: Vec<(String, Option<u32>, Option<&str>)> = vec![
        (new_password(), Some(1), None),
        (new_password(), Some(1000), None),
        (unicode.clone(), Some(30_000), None),
        (new_password(), Some(260_000), Some("a-salt-with-dashes")),
        (String::new(), Some(1000), None),
        (new_password(), None, None), // make_password: Django's default count and salt
    ];
    let mut ops: Vec<_> = cases
        .iter()
        .map(|(password, iterations, salt)| {
            json!({"op": "encode", "password": password, "iterations": iterations, "salt": salt})
        })
        .collect();
    ops.push(json!({"op": "default_iterations"}));
    let made = django(&db.name, json!(ops)).await;

    assert_eq!(
        made.values.last().unwrap().as_u64(),
        Some(u64::from(CURRENT_DJANGO_ITERATIONS)),
        "CURRENT_DJANGO_ITERATIONS must follow Django's default count: every login attempt does that \
         much PBKDF2 work, so a lower value lets response times tell existing users from missing ones"
    );
    for ((password, iterations, _), value) in cases.iter().zip(&made.values) {
        let encoded = value.as_str().unwrap();
        let hash = DjangoHash::parse(encoded).unwrap_or_else(|e| panic!("{encoded}: {e:?}"));
        assert_eq!(
            hash.iterations,
            iterations.unwrap_or(CURRENT_DJANGO_ITERATIONS)
        );
        assert!(hash.verify(password), "{encoded}");
        assert!(!hash.verify(&format!("{password}x")), "{encoded}");
        assert_eq!(encode(password, hash.salt, hash.iterations), encoded);
    }
}
