//! The per-launch secret the built-in server is started with (`giga_server::auth::DesktopAuth`). It
//! lives only in this process's memory: it goes to the server as a value, never into an environment
//! variable, a file or the log.

use std::fmt::Write as _;
use std::io::{self, Read};

/// 32 random bytes from the kernel, written as 64 hex characters.
pub fn new_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::new_secret;

    #[test]
    fn secrets_are_long_hex_and_differ() {
        let a = new_secret().unwrap();
        let b = new_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
