//! Identifiers: time-sortable ULIDs plus small random-string helpers.

use std::time::{SystemTime, UNIX_EPOCH};
use time::{OffsetDateTime, format_description::FormatItem, macros::format_description};
use uuid::Uuid;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub const RFC3339_MS: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(RFC3339_MS)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".into())
}

pub fn system_time_rfc3339(t: SystemTime) -> String {
    OffsetDateTime::from(t)
        .format(RFC3339_MS)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".into())
}

fn base32(mut value: u128, len: usize) -> String {
    let mut out = vec![b'0'; len];
    for slot in out.iter_mut().rev() {
        *slot = CROCKFORD[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8(out).expect("crockford alphabet is ascii")
}

/// 26-char ULID: 10 chars of millisecond timestamp + 16 chars of randomness.
/// Sortable by creation time, safe as a file name.
pub fn ulid() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let bytes = Uuid::new_v4().into_bytes();
    let mut rnd = [0u8; 16];
    rnd[6..].copy_from_slice(&bytes[..10]);
    format!(
        "{}{}",
        base32(u128::from(ms), 10),
        base32(u128::from_be_bytes(rnd), 16)
    )
}

pub fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.bytes()
            .all(|b| CROCKFORD.contains(&b.to_ascii_uppercase()))
}

/// `len` random chars from the Crockford alphabet.
pub fn random(len: usize) -> String {
    let mut out = String::with_capacity(len + 25);
    while out.len() < len {
        out.push_str(&base32(Uuid::new_v4().as_u128(), 25));
    }
    out.truncate(len);
    out
}

/// Per-file nonce that makes transcript markers unforgeable by model/user content.
pub fn nonce() -> String {
    random(10)
}

pub fn new_key() -> String {
    format!("chat-{}", random(40))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulid_is_sortable_and_well_formed() {
        let a = ulid();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = ulid();
        assert_eq!(a.len(), 26);
        assert!(a < b, "later ULID must sort after earlier one");
        assert!(is_ulid(&a));
        assert!(!is_ulid("../etc"));
    }

    #[test]
    fn random_has_requested_length() {
        assert_eq!(random(1).len(), 1);
        assert_eq!(random(40).len(), 40);
        assert_ne!(random(40), random(40));
    }
}
