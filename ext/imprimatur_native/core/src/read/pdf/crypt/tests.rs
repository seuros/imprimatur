use std::assert_matches;

use super::*;
use crate::read::pdf::object::Name;

#[test]
fn rc4_matches_the_reference_vectors() {
    assert_eq!(rc4(b"Key", b"Plaintext"), [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    assert_eq!(
        rc4(b"Secret", b"Attack at dawn"),
        [0x45, 0xA0, 0x1F, 0x64, 0x5F, 0xC3, 0x5B, 0x38, 0x35, 0x52, 0x54, 0x4B, 0x9B, 0xF5]
    );
}

#[test]
fn refuses_other_handlers() {
    let dict = Dict(vec![(Name::new(b"Filter"), Object::Name(Name::new(b"Adobe.PubSec")))]);
    assert_matches!(Crypt::new(&dict, b"", b"").err(), Some(Error::UnsupportedDocument(_)));
}

#[test]
fn opens_rc4_128_with_user_or_owner_password() {
    // ISO 32000-1 Algorithms 2, 3 and 5 for V=2, R=3 (128-bit RC4).
    let (user_pw, owner_pw, id, perms) = (b"reader", b"boss", b"0123456789abcdef", -4_i32);
    let mut owner_hash = Md5::digest(pad_password(owner_pw)).to_vec();
    for _ in 0..50 {
        owner_hash = Md5::digest(&owner_hash).to_vec();
    }
    let mut owner = pad_password(user_pw).to_vec();
    for round in 0..=19_u8 {
        let round_key: Vec<u8> = owner_hash.iter().map(|byte| byte ^ round).collect();
        owner = rc4(&round_key, &owner);
    }
    let mut key_hash = Md5::new();
    key_hash.update(pad_password(user_pw));
    key_hash.update(&owner);
    key_hash.update(perms.to_le_bytes());
    key_hash.update(id);
    let mut file_key = key_hash.finalize().to_vec();
    for _ in 0..50 {
        file_key = Md5::digest(&file_key).to_vec();
    }
    let mut u_hash = Md5::new();
    u_hash.update(PAD);
    u_hash.update(id);
    let mut user = rc4(&file_key, &u_hash.finalize());
    for round in 1..=19_u8 {
        let round_key: Vec<u8> = file_key.iter().map(|byte| byte ^ round).collect();
        user = rc4(&round_key, &user);
    }
    user.resize(32, 0);

    let dict = Dict(vec![
        (Name::new(b"Filter"), Object::Name(Name::new(b"Standard"))),
        (Name::new(b"V"), Object::Integer(2)),
        (Name::new(b"R"), Object::Integer(3)),
        (Name::new(b"Length"), Object::Integer(128)),
        (Name::new(b"P"), Object::Integer(i64::from(perms))),
        (Name::new(b"O"), Object::String(owner)),
        (Name::new(b"U"), Object::String(user)),
    ]);

    assert_matches!(Crypt::new(&dict, id, b"").err(), Some(Error::PasswordRequired));
    assert_matches!(Crypt::new(&dict, id, b"wrong").err(), Some(Error::PasswordRequired));
    let by_user = Crypt::new(&dict, id, user_pw).unwrap();
    let by_owner = Crypt::new(&dict, id, owner_pw).unwrap();
    assert_eq!(by_user.key, file_key);
    assert_eq!(by_owner.key, file_key);
}
