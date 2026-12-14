use miykost::wa::{normalize_phone, render_template, wa_link};

#[test]
fn normalizes_indonesian_numbers() {
    for raw in [
        "0812-3456-7890",
        "+62 812 3456 7890",
        "6281234567890",
        "81234567890",
    ] {
        assert_eq!(
            normalize_phone(raw).as_deref(),
            Some("6281234567890"),
            "{raw}"
        );
    }
    assert_eq!(normalize_phone("123"), None);
    assert_eq!(normalize_phone(""), None);
}

#[test]
fn link_encodes_text() {
    let link = wa_link("6281234567890", "Halo Budi & co").unwrap();
    assert_eq!(
        link,
        "https://wa.me/6281234567890?text=Halo%20Budi%20%26%20co"
    );
    assert_eq!(wa_link("123", "x"), None);
}

#[test]
fn renders_placeholders() {
    let s = render_template(
        "Halo {nama}, kamar {kamar} {bulan} {sisa} {batas} {nama}",
        "Budi",
        "07",
        "Desember 2026",
        "Rp750.000",
        "10 Desember 2026",
    );
    assert_eq!(
        s,
        "Halo Budi, kamar 07 Desember 2026 Rp750.000 10 Desember 2026 Budi"
    );
}
