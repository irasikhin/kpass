//! TOTP generation from `otpauth://` URIs.
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Sha256, Sha512};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub secret: String,
    pub digits: u32,
    pub period: i64,
    pub algorithm: String,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = bytes.get(i + 1).and_then(|b| (*b as char).to_digit(16));
                let lo = bytes.get(i + 2).and_then(|b| (*b as char).to_digit(16));
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_get(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some(kv) => kv,
            None => (pair, ""),
        };
        if percent_decode(k) == key {
            return Some(percent_decode(v));
        }
    }
    None
}

pub fn parse(uri: &str) -> Result<Spec> {
    let rest = match uri.strip_prefix("otpauth://") {
        Some(rest) => rest,
        None => bail!("OTP value is not an otpauth URI"),
    };
    let query = rest.split_once('?').map(|(_, q)| q).unwrap_or("");
    let secret = match query_get(query, "secret") {
        Some(s) if !s.is_empty() => s,
        _ => bail!("OTP URI does not contain a secret"),
    };
    let digits = match query_get(query, "digits") {
        Some(v) if !v.is_empty() => v
            .parse::<u32>()
            .map_err(|_| anyhow::anyhow!("invalid OTP digits: {v}"))?,
        _ => 6,
    };
    let period = match query_get(query, "period") {
        Some(v) if !v.is_empty() => v
            .parse::<i64>()
            .map_err(|_| anyhow::anyhow!("invalid OTP period: {v}"))?,
        _ => 30,
    };
    let mut algorithm = query_get(query, "algorithm")
        .unwrap_or_default()
        .to_uppercase();
    if algorithm.is_empty() {
        algorithm = "SHA1".to_string();
    }
    Ok(Spec {
        secret,
        digits,
        period,
        algorithm,
    })
}

pub fn generate(uri: &str, now: Option<DateTime<Utc>>) -> Result<String> {
    if uri.is_empty() {
        bail!("entry does not contain OTP data");
    }
    let spec = parse(uri)?;
    let normalized: String = spec.secret.to_uppercase();
    let key = BASE32_NOPAD
        .decode(normalized.trim_end_matches('=').as_bytes())
        .or_else(|_| BASE32_NOPAD.decode(normalized.as_bytes()))
        .context("invalid OTP secret")?;

    if spec.period <= 0 {
        bail!("invalid OTP period: {}", spec.period);
    }
    let now = now.unwrap_or_else(Utc::now);
    let counter = (now.timestamp() / spec.period) as u64;

    let digest = match spec.algorithm.as_str() {
        "SHA1" => hmac_sha1(&key, counter),
        "SHA256" => hmac_sha256(&key, counter),
        "SHA512" => hmac_sha512(&key, counter),
        other => bail!("unsupported OTP algorithm: {other}"),
    };

    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let code = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    let modulus = 10u64.saturating_pow(spec.digits);
    let value = (code as u64) % modulus;
    Ok(format!("{:0width$}", value, width = spec.digits as usize))
}

fn hmac_sha1(key: &[u8], counter: u64) -> Vec<u8> {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(&counter.to_be_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hmac_sha256(key: &[u8], counter: u64) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(&counter.to_be_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hmac_sha512(key: &[u8], counter: u64) -> Vec<u8> {
    let mut mac = Hmac::<Sha512>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(&counter.to_be_bytes());
    mac.finalize().into_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).unwrap()
    }

    #[test]
    fn parses_defaults() {
        let spec = parse(
            "otpauth://totp/Example:alice@example.com?secret=JBSWY3DPEHPK3PXP&issuer=Example",
        )
        .unwrap();
        assert_eq!(spec.secret, "JBSWY3DPEHPK3PXP");
        assert_eq!(spec.digits, 6);
        assert_eq!(spec.period, 30);
        assert_eq!(spec.algorithm, "SHA1");
    }

    #[test]
    fn parses_digits_period_algorithm() {
        let spec =
            parse("otpauth://totp/foo?secret=AAA&digits=8&period=60&algorithm=sha256").unwrap();
        assert_eq!(spec.digits, 8);
        assert_eq!(spec.period, 60);
        assert_eq!(spec.algorithm, "SHA256");
    }

    #[test]
    fn rejects_bad_uris() {
        assert!(parse("not-a-uri").is_err());
        assert!(parse("https://example.com").is_err());
        assert!(parse("otpauth://totp/foo?digits=6").is_err());
        assert!(parse("otpauth://totp/foo?secret=AAA&digits=abc").is_err());
        assert!(parse("otpauth://totp/foo?secret=AAA&period=zz").is_err());
    }

    #[test]
    fn rfc6238_vectors() {
        let sha1 =
            "otpauth://totp/test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&digits=8&algorithm=SHA1";
        assert_eq!(generate(sha1, Some(at(59))).unwrap(), "94287082");
        assert_eq!(generate(sha1, Some(at(1111111109))).unwrap(), "07081804");

        let sha256 = "otpauth://totp/test?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA&digits=8&algorithm=SHA256";
        assert_eq!(generate(sha256, Some(at(59))).unwrap(), "46119246");
    }

    #[test]
    fn rejects_unknown_algorithm_and_secret() {
        assert!(generate("otpauth://totp/t?secret=AAA&algorithm=MD5", None).is_err());
        assert!(generate("otpauth://totp/t?secret=!!!!!!", None).is_err());
        assert!(generate("", None).is_err());
    }
}
