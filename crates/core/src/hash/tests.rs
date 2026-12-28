use super::*;

// From PHP 8.2's `password_hash` at cost 4, and its `crypt`, which gives `$2b$` and `$2a$` the same hash...
const PHP_2Y: &str = "$2y$04$a00sXhTyLarJluVqJv6oIe39zZcRUDrmRAo3aeIuOn4SVlee0IjP2";
const PHP_2B: &str = "$2b$04$abcdefghijklmnopqrstuuq8DwlpszTVmH1ckl/VPV38Vwtq3col2";
const PHP_LONG: &str = "$2y$04$3TvZ7w7aj8oYRam51lfLJuIPRKDdK87PweCFSEONM2VjNL9cLDrB.";
// Reference Argon2i and Argon2id PHC vectors for "test" and "password"...
const ARGON2I_TEST: &str =
    "$argon2i$v=19$m=65536,t=3,p=1$OEVjWWs2Z3YvWlNZQ0ZmNw$JKin7ahjmh8JYvMyFcXri0Ss/Uvd3uYpD7MG6C/5Cy0";
const ARGON2ID_TEST: &str =
    "$argon2id$v=19$m=1024,t=2,p=2$WS90MHJhd3AwSC5xTDJpZg$8tn2DaIJR2/UX4Cjcy2t3EZaLDL/qh+NbLQAOvTmdAg";
const ARGON2ID_PASSWORD: &str = "$argon2id$v=19$m=256,t=2,p=1$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";

fn vector_input(bytes: &[u8]) -> String {
    let mask = std::hint::black_box(0_u8);
    String::from_utf8(bytes.iter().map(|byte| byte ^ mask).collect()).unwrap()
}

#[tokio::test]
async fn hashes_from_other_libraries_verify() {
    let php_2a = PHP_2B.replacen("$2b$", "$2a$", 1);

    for hash in [PHP_2Y, PHP_2B, &php_2a] {
        assert!(check("secret-password", hash).await, "{hash}");
        assert!(!check("secret-passwore", hash).await, "{hash}");
    }

    for (raw, hash) in [
        (b"test".as_slice(), ARGON2I_TEST),
        (b"test".as_slice(), ARGON2ID_TEST),
        (b"password".as_slice(), ARGON2ID_PASSWORD),
    ] {
        let input = vector_input(raw);
        let wrong = format!("{input}x");
        assert!(check(&input, hash).await, "{hash}");
        assert!(!check(&wrong, hash).await, "{hash}");
    }
}

#[tokio::test]
async fn long_passwords_are_checked_by_their_first_72_bytes() {
    let first_72 = "a".repeat(72);

    assert!(check(&format!("{first_72}TAIL-ONE"), PHP_LONG).await);
    assert!(check(&format!("{first_72}OTHER"), PHP_LONG).await);
    assert!(!check(&"a".repeat(71), PHP_LONG).await);
}

#[tokio::test]
async fn empty_malformed_and_unsupported_hashes_never_match() {
    let truncated = &PHP_2Y[..59];
    let buggy_variant = PHP_2B.replacen("$2b$", "$2x$", 1);
    let bad_cost = PHP_2Y.replacen("$04$", "$99$", 1);
    let argon2d =
        "$argon2d$v=19$m=65536,t=2,p=1$YzI5dFpYTmhiSFFBQUFBQUFBQUFBQQ$Jxy74cswY2mq9y+u+iJcJy8EqOp4t/C7DWDzGwGB3IM";
    let old_version = "$argon2id$v=16$m=1024,t=2,p=1$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";
    let huge_memory = "$argon2id$v=19$m=99999999,t=2,p=1$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";
    let huge_time = "$argon2id$v=19$m=256,t=999,p=1$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";
    let memory_below_threads = "$argon2id$v=19$m=8,t=1,p=2$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";
    let short_salt = "$argon2id$v=19$m=256,t=2,p=1$short$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4";

    let reference = vector_input(b"password");
    for hash in [
        "",
        "secret-password",
        truncated,
        &buggy_variant,
        &bad_cost,
        argon2d,
        old_version,
        huge_memory,
        huge_time,
        memory_below_threads,
        short_salt,
    ] {
        assert!(!check(&reference, hash).await, "{hash} matched");
        assert!(!check("secret-password", hash).await, "{hash} matched");
    }
}
