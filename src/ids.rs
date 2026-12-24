//! Opaque identifier generation.
//!
//! Kept intentionally dependency-free. The `uuid` crate's `v4` feature pulls
//! `getrandom 0.4`, whose Windows backend links `bcryptprimitives.dll` via
//! `kind = "raw-dylib"`; on `x86_64-pc-windows-gnu` that forces rustc to shell
//! out to GNU binutils (`dlltool` + `as`), which the rustup MinGW component
//! does not ship. A `rand` dependency has the same problem in spirit (it needs
//! an OS entropy backend), so identifiers are derived from std primitives
//! instead: nanosecond time, a monotonic counter, the process id, and an
//! ASLR-derived stack address mixed with a splitmix64 finalizer.
//!
//! These IDs are opaque handles (task ids, tag suffixes, JWT `jti`, temp-file
//! names) — they need uniqueness and low collision probability, not
//! cryptographic secrecy. Token authenticity comes from the HMAC signature,
//! never from an unguessable `jti`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn entropy_word() -> (u64, u64) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    // Stack addresses vary per process under ASLR; this is deliberately just
    // one more source of variance, not a secret.
    let stack = &nanos as *const u64 as usize as u64;
    let pid = std::process::id() as u64;
    let hi = splitmix64(nanos ^ stack.rotate_left(17) ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let lo = splitmix64(seq ^ hi.rotate_left(29) ^ nanos.rotate_left(41));
    (hi, lo)
}

/// 32 lowercase hex characters — same shape as `Uuid::new_v4().simple()`.
pub fn simple() -> String {
    let (hi, lo) = entropy_word();
    format!("{hi:016x}{lo:016x}")
}

/// A shorter opaque suffix for backup / temp file names.
pub fn short(len: usize) -> String {
    let mut s = simple();
    s.truncate(len.min(s.len()));
    s
}
