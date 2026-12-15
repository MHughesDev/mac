//! A string that never shows up in logs: its `Debug` output is fixed text.
//!
//! Used for the OSK key and the guest token. Reading the value takes an explicit [`Secret::expose`], so every place
//! a secret leaves the type is easy to find (and to audit).

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// A fresh random token: 64 lowercase hex digits (256 bits, from the operating system's random source).
    pub fn random_token() -> Self {
        let mut out = String::with_capacity(64);
        for _ in 0..2 {
            for b in uuid::Uuid::new_v4().into_bytes() {
                out.push_str(&format!("{b:02x}"));
            }
        }
        Secret(out)
    }

    /// The value. Do not log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_value() {
        let s = Secret::new("hunter2-hunter2");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(
            format!("{:#?}", Some(&s)),
            "Some(\n    Secret(<redacted>),\n)"
        );
        assert_eq!(s.expose(), "hunter2-hunter2");
    }

    #[test]
    fn tokens_are_random_hex() {
        let a = Secret::random_token();
        let b = Secret::random_token();
        assert_ne!(a, b);
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
