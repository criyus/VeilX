use std::fmt::Write as _;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rand::{rngs::SysRng, TryRng};

use crate::error::DeckError;

/// Byte length of the cryptographic session token (256 bits).
pub const SESSION_TOKEN_BYTES: usize = 32;

/// Returns `true` when `ip` belongs to an RFC1918 private LAN subnet
/// (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) or localhost (`127.0.0.1` / `::1`)
/// for local testing.
pub fn is_allowed_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_allowed_v4(v4),
        IpAddr::V6(v6) => {
            if v6 == Ipv6Addr::LOCALHOST {
                return true;
            }
            v6.to_ipv4_mapped().is_some_and(is_allowed_v4)
        }
    }
}

const fn is_allowed_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    // 127.0.0.1 (localhost testing) or 10.0.0.0/8 or 172.16.0.0/12 or 192.168.0.0/16
    (octets[0] == 127 && octets[1] == 0 && octets[2] == 0 && octets[3] == 1)
        || is_rfc1918_v4(v4)
}

/// Returns `true` strictly for RFC1918 IPv4 private addresses (`10/8`, `172.16/12`, `192.168/16`).
pub const fn is_rfc1918_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    octets[0] == 10
        || (octets[0] == 172 && octets[1] >= 16 && octets[1] <= 31)
        || (octets[0] == 192 && octets[1] == 168)
}

/// Generates a 32-byte (256-bit) cryptographically random hex-encoded session token.
pub fn generate_session_token() -> Result<String, DeckError> {
    let mut bytes = [0u8; SESSION_TOKEN_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|err| DeckError::RngFailed(err.to_string()))?;
    Ok(hex::encode(bytes))
}

/// Performs constant-time byte-slice comparison to avoid timing side channels on tokens.
pub fn constant_time_eq(expected: &[u8], provided: &[u8]) -> bool {
    let mut diff = expected.len() ^ provided.len();
    let max_len = expected.len().max(provided.len());
    for idx in 0..max_len {
        let a = expected.get(idx).copied().unwrap_or(0);
        let b = provided.get(idx).copied().unwrap_or(0);
        diff |= usize::from(a ^ b);
    }
    black_box(diff) == 0
}

/// Builds a header-injection-safe `Content-Disposition: attachment` value with an
/// ASCII fallback and an RFC 5987 UTF-8 `filename*` parameter.
pub fn build_content_disposition(file_name: &str) -> String {
    let sanitized_ascii: String = file_name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '"' | '\\' | '/' | ';') && !c.is_control())
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();

    let fallback = if sanitized_ascii.trim().is_empty() {
        "download"
    } else {
        sanitized_ascii.as_str()
    };

    let cleaned_utf8: String = file_name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '/' | '\\') && !c.is_control())
        .collect();
    let utf8_name = if cleaned_utf8.trim().is_empty() {
        "download"
    } else {
        cleaned_utf8.as_str()
    };

    let mut encoded = String::with_capacity(utf8_name.len());
    for byte in utf8_name.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(*byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }

    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_rfc1918_and_localhost_ips_only() {
        // Allowed RFC1918 & localhost
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(
            10, 255, 255, 254
        ))));
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))));
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(
            172, 31, 255, 254
        ))));
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42))));
        assert!(is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(is_allowed_lan_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(is_allowed_lan_ip(IpAddr::V6(
            Ipv4Addr::new(192, 168, 1, 10).to_ipv6_mapped()
        )));

        // Rejected boundaries, public, link-local, and CGNAT
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(
            172, 15, 255, 255
        ))));
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1))));
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(!is_allowed_lan_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))));
        assert!(!is_allowed_lan_ip(IpAddr::V6(
            Ipv4Addr::new(8, 8, 8, 8).to_ipv6_mapped()
        )));
    }

    #[test]
    fn generates_unique_64_hex_tokens_and_compares_constant_time() -> Result<(), DeckError> {
        let token_a = generate_session_token()?;
        let token_b = generate_session_token()?;

        assert_eq!(token_a.len(), SESSION_TOKEN_BYTES * 2);
        assert_eq!(token_b.len(), SESSION_TOKEN_BYTES * 2);
        assert_ne!(token_a, token_b);
        assert!(token_a.bytes().all(|b| b.is_ascii_hexdigit()));

        assert!(constant_time_eq(token_a.as_bytes(), token_a.as_bytes()));
        assert!(!constant_time_eq(token_a.as_bytes(), token_b.as_bytes()));
        assert!(!constant_time_eq(b"short", b"longer_token"));
        Ok(())
    }

    #[test]
    fn content_disposition_strips_header_injection_and_preserves_utf8() {
        let header = build_content_disposition("rapor\"\r\nSet-Cookie: evil=1; ödev.pdf");
        assert!(!header.contains('\r'));
        assert!(!header.contains('\n'));
        assert!(header.starts_with("attachment; filename=\""));
        assert!(header.contains("filename*=UTF-8''"));
        assert!(header.contains("%C3%B6dev.pdf"));
    }
}
