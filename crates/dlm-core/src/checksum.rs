//! SHA-256 checks of finished downloads.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// Bytes read from the file at a time; the file is never loaded whole.
const CHUNK: usize = 64 * 1024;

/// Checks a SHA-256 the user typed: spaces around it are ignored, letters
/// may be upper case. Returns it in lower case.
pub fn parse_sha256(s: &str) -> Result<String> {
    let hex = s.trim().to_ascii_lowercase();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::InvalidChecksum(
            "a SHA-256 is exactly 64 hex digits (0-9, a-f)".into(),
        ));
    }
    Ok(hex)
}

/// The SHA-256 of the file at `path`, as 64 lower-case hex digits.
pub async fn sha256_file(path: &Path) -> Result<String> {
    let path = path.to_path_buf();
    // Hashing is CPU work with blocking reads: run it on tokio's blocking
    // threads so downloads in other tasks keep moving.
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Ok(to_hex(&hasher.finalize()))
    })
    .await
    .map_err(|e| Error::Io(e.into()))?
}

/// `[0x0f, 0xab]` → `"0fab"`.
fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn parse_sha256_normalizes() {
        let typed = format!("  {}  ", ABC.to_uppercase());
        assert_eq!(parse_sha256(&typed).unwrap(), ABC);
    }

    #[test]
    fn parse_sha256_rejects() {
        let g = format!("{}g", &ABC[..63]);
        for bad in [&ABC[..63], &format!("{ABC}0"), g.as_str(), ""] {
            assert!(parse_sha256(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hex_is_lowercase_two_digits_per_byte() {
        assert_eq!(to_hex(&[0x00, 0x0f, 0xab, 0xff]), "000fabff");
    }

    #[tokio::test]
    async fn sha256_of_known_bytes() {
        let path = std::env::temp_dir().join(format!("dlm-sha-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(sha256_file(&path).await.unwrap(), ABC);
        std::fs::remove_file(path).unwrap();
    }
}
