//! WhatsApp reminder helpers: phone normalisation, message template, wa.me link.

/// Normalise an Indonesian phone number to international digits (`62…`).
/// `None` unless the result has 10–15 digits.
pub fn normalize_phone(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let normalized = if let Some(rest) = digits.strip_prefix('0') {
        format!("62{rest}")
    } else if digits.starts_with("62") {
        digits
    } else if digits.starts_with('8') {
        format!("62{digits}")
    } else {
        digits
    };
    (10..=15).contains(&normalized.len()).then_some(normalized)
}

/// Replace `{nama} {kamar} {bulan} {sisa} {batas}` in `tpl`.
pub fn render_template(
    tpl: &str,
    nama: &str,
    kamar: &str,
    bulan: &str,
    sisa: &str,
    batas: &str,
) -> String {
    tpl.replace("{nama}", nama)
        .replace("{kamar}", kamar)
        .replace("{bulan}", bulan)
        .replace("{sisa}", sisa)
        .replace("{batas}", batas)
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `https://wa.me/<digits>?text=<percent-encoded>`; `None` for an invalid phone.
pub fn wa_link(phone: &str, text: &str) -> Option<String> {
    let digits = normalize_phone(phone)?;
    Some(format!(
        "https://wa.me/{digits}?text={}",
        percent_encode(text)
    ))
}
