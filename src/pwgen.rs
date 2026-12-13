//! Password generation and strength estimation.
use anyhow::{bail, Result};
use rand::seq::SliceRandom;
use rand::Rng;

pub const LOWER_SET: &str = "abcdefghijklmnopqrstuvwxyz";
pub const UPPER_SET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
pub const DIGIT_SET: &str = "0123456789";
pub const SYMBOL_SET: &str = "!@#$%^&*()-_=+[]{}:,.?";
pub const DEFAULT_SET: &str =
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!@#$%^&*()-_=+[]{}:,.?";

pub fn charset(
    lower: bool,
    upper: bool,
    digits: bool,
    symbols: bool,
    custom_symbols: &str,
) -> String {
    let sym_set = if custom_symbols.is_empty() {
        SYMBOL_SET
    } else {
        custom_symbols
    };
    let mut groups: Vec<&str> = Vec::new();
    if lower {
        groups.push(LOWER_SET);
    }
    if upper {
        groups.push(UPPER_SET);
    }
    if digits {
        groups.push(DIGIT_SET);
    }
    if symbols {
        groups.push(sym_set);
    }
    if groups.is_empty() {
        return DEFAULT_SET.to_string();
    }
    groups.concat()
}

pub fn generate(
    length: usize,
    lower: bool,
    upper: bool,
    digits: bool,
    symbols: bool,
    custom_symbols: &str,
) -> Result<String> {
    if length == 0 {
        bail!("password length must be positive");
    }
    let set = charset(lower, upper, digits, symbols, custom_symbols);
    let sym_set = if custom_symbols.is_empty() {
        SYMBOL_SET
    } else {
        custom_symbols
    };
    let mut required: Vec<&str> = Vec::new();
    if lower {
        required.push(LOWER_SET);
    }
    if upper {
        required.push(UPPER_SET);
    }
    if digits {
        required.push(DIGIT_SET);
    }
    if symbols {
        required.push(sym_set);
    }
    if !required.is_empty() && length < required.len() {
        bail!("password length is shorter than the number of required character groups");
    }

    let mut rng = rand::thread_rng();
    let mut out: Vec<char> = Vec::with_capacity(length);
    for group in &required {
        out.push(random_char(group, &mut rng));
    }
    let set_chars: Vec<char> = set.chars().collect();
    while out.len() < length {
        out.push(*set_chars.choose(&mut rng).expect("charset is non-empty"));
    }
    out.shuffle(&mut rng);
    Ok(out.into_iter().collect())
}

fn random_char(set: &str, rng: &mut impl Rng) -> char {
    let chars: Vec<char> = set.chars().collect();
    *chars.choose(rng).expect("character set is non-empty")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Strength {
    pub bits: f64,
    pub label: &'static str,
    pub bar: String,
}

pub fn assess(password: &str) -> Strength {
    let bits = estimate_bits(password);
    let (label, segments) = if bits < 28.0 {
        ("Very Weak", 1)
    } else if bits < 36.0 {
        ("Weak", 2)
    } else if bits < 60.0 {
        ("Fair", 5)
    } else if bits < 80.0 {
        ("Strong", 8)
    } else {
        ("Very Strong", 10)
    };
    Strength {
        bits,
        label,
        bar: bar(segments),
    }
}

fn estimate_bits(password: &str) -> f64 {
    if password.is_empty() {
        return 0.0;
    }
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut has_symbol = false;
    for c in password.chars() {
        if c.is_uppercase() {
            has_upper = true;
        } else if c.is_lowercase() {
            has_lower = true;
        } else if c.is_numeric() {
            has_digit = true;
        } else if is_symbol(c) {
            has_symbol = true;
        }
    }
    let mut pool = 0usize;
    if has_lower {
        pool += 26;
    }
    if has_upper {
        pool += 26;
    }
    if has_digit {
        pool += 10;
    }
    if has_symbol {
        pool += 32;
    }
    if pool == 0 {
        pool = 26;
    }
    password.len() as f64 * (pool as f64).log2()
}

pub fn is_symbol(c: char) -> bool {
    c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace())
}

fn bar(segments: usize) -> String {
    let filled = "█".repeat(segments);
    let empty = "░".repeat(10 - segments);
    format!("[{filled}{empty}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_charset_when_nothing_selected() {
        assert_eq!(charset(false, false, false, false, ""), DEFAULT_SET);
    }

    #[test]
    fn custom_symbols_replace_default() {
        assert_eq!(charset(false, false, false, true, "xyz"), "xyz".to_string());
    }

    #[test]
    fn generated_length_and_classes() {
        for length in [8usize, 16, 32, 64] {
            let pw = generate(length, true, true, true, true, "").unwrap();
            assert_eq!(pw.chars().count(), length);
            assert!(pw.chars().any(|c| c.is_lowercase()));
            assert!(pw.chars().any(|c| c.is_uppercase()));
            assert!(pw.chars().any(|c| c.is_numeric()));
            assert!(pw.chars().any(is_symbol));
        }
    }

    #[test]
    fn rejects_zero_and_short() {
        assert!(generate(0, false, false, false, false, "").is_err());
        assert!(generate(3, true, true, true, true, "").is_err());
    }

    #[test]
    fn strength_labels() {
        assert_eq!(assess("").label, "Very Weak");
        assert_eq!(assess("abc").label, "Very Weak");
        let strong = assess("c0rrect-Horse-Battery-Staple");
        assert!(strong.bits >= 80.0, "bits={}", strong.bits);
        assert_eq!(strong.label, "Very Strong");
        assert_eq!(strong.bar.chars().count(), 12);
    }
}
