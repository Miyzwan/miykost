use chrono::{DateTime, NaiveDate, Utc};
use miykost::money::{format_rupiah, parse_rupiah};
use miykost::period::{Period, wib_date};

#[test]
fn formats_rupiah() {
    assert_eq!(format_rupiah(750000), "Rp750.000");
    assert_eq!(format_rupiah(10400000), "Rp10.400.000");
    assert_eq!(format_rupiah(0), "Rp0");
    assert_eq!(format_rupiah(-50000), "-Rp50.000");
    assert_eq!(format_rupiah(999), "Rp999");
}

#[test]
fn parses_valid_rupiah() {
    for s in [
        "750000",
        "750.000",
        "Rp 750.000",
        "Rp750.000",
        " 750000 ",
        "rp750000",
    ] {
        assert_eq!(parse_rupiah(s), Ok(750000), "input {s:?}");
    }
    assert_eq!(parse_rupiah("10.400.000"), Ok(10400000));
    assert_eq!(parse_rupiah("0"), Ok(0));
}

#[test]
fn rejects_invalid_rupiah() {
    for s in [
        "",
        "abc",
        "750,5",
        "-5000",
        "750.5",
        "75.00",
        "Rp",
        ".",
        "1.2345",
        "99999999999999999999",
    ] {
        assert_eq!(
            parse_rupiah(s),
            Err("Jumlah tidak valid".to_string()),
            "input {s:?}"
        );
    }
}

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

#[test]
fn wib_date_crosses_midnight() {
    assert_eq!(
        wib_date(utc("2026-11-30T17:30:00Z")),
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
    );
    assert_eq!(
        wib_date(utc("2026-11-30T16:59:59Z")),
        NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()
    );
}

#[test]
fn period_basics() {
    let p = Period::parse("2026-12").unwrap();
    assert_eq!(p.next(), Period::parse("2027-01").unwrap());
    assert_eq!(p.label(), "Desember 2026");
    assert_eq!(p.to_string(), "2026-12");
    assert_eq!(p.first_day(), NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
    assert_eq!(p.day(10), NaiveDate::from_ymd_opt(2026, 12, 10).unwrap());
    assert_eq!(
        Period::of(NaiveDate::from_ymd_opt(2026, 3, 15).unwrap()),
        Period::parse("2026-03").unwrap()
    );
    assert!(Period::parse("2026-11").unwrap() < p);
    assert_eq!(Period::parse("2026-13"), None);
    assert_eq!(Period::parse("2026-00"), None);
    assert_eq!(Period::parse("garbage"), None);
}

#[test]
fn rejects_absurdly_large_rupiah() {
    assert_eq!(parse_rupiah("1.000.000.000"), Ok(1_000_000_000));
    for s in ["1000000001", "1.000.000.001", "99999999999999999999"] {
        assert_eq!(
            parse_rupiah(s),
            Err("Jumlah tidak valid".to_string()),
            "{s}"
        );
    }
}
