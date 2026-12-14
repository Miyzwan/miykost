pub type Rupiah = i64;

const INVALID: &str = "Jumlah tidak valid";

/// Largest amount accepted from user input (Rp1.000.000.000).
pub const MAX_INPUT: Rupiah = 1_000_000_000;

/// Format as `Rp750.000`; negatives as `-Rp50.000`.
pub fn format_rupiah(v: Rupiah) -> String {
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    let sign = if v < 0 { "-" } else { "" };
    format!("{sign}Rp{out}")
}

/// Parse user input such as `750000`, `750.000`, `Rp 750.000`.
/// Dots are accepted only as valid thousands grouping. Amounts above
/// [`MAX_INPUT`] are rejected.
pub fn parse_rupiah(s: &str) -> Result<Rupiah, String> {
    let t = s.trim();
    let t = t
        .strip_prefix("Rp")
        .or_else(|| t.strip_prefix("rp"))
        .unwrap_or(t)
        .trim();
    if t.is_empty() {
        return Err(INVALID.into());
    }
    let digits: String = if t.contains('.') {
        let groups: Vec<&str> = t.split('.').collect();
        let ok = groups.iter().enumerate().all(|(i, g)| {
            g.bytes().all(|b| b.is_ascii_digit())
                && if i == 0 {
                    (1..=3).contains(&g.len())
                } else {
                    g.len() == 3
                }
        });
        if !ok {
            return Err(INVALID.into());
        }
        groups.concat()
    } else {
        if !t.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID.into());
        }
        t.to_string()
    };
    digits
        .parse::<Rupiah>()
        .ok()
        .filter(|v| *v <= MAX_INPUT)
        .ok_or_else(|| INVALID.to_string())
}
