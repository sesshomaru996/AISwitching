//! Human-readable numbers only. Keep serialized data and editable fields raw.
fn grouped(mut text: String) -> String {
    let end = text.find('.').unwrap_or(text.len());
    let start = usize::from(text.starts_with('-'));
    let mut i = end;
    while i > start + 3 {
        i -= 3;
        text.insert(i, ',');
    }
    text
}

pub fn integer(n: impl ToString) -> String {
    grouped(n.to_string())
}

pub fn decimal(n: f64, places: usize) -> String {
    grouped(format!("{n:.places$}"))
}

pub fn compact(n: u64) -> String {
    match n {
        0..=999 => integer(n),
        1_000..999_950 => format!("{:.1}K", ((n + 50) / 100) as f64 / 10.),
        999_950..999_995_000 => format!("{:.2}M", ((n + 5000) / 10000) as f64 / 100.),
        _ => format!("{}B", decimal(n as f64 / 1e9, 2)),
    }
}

#[test]
fn human_numbers() {
    for (n, expected) in [
        (0, "0"), (999, "999"), (1000, "1,000"), (999999, "999,999"),
        (1000000, "1,000,000"), (u64::MAX, "18,446,744,073,709,551,615"),
    ] {
        assert_eq!(integer(n), expected);
    }
    assert_eq!(integer(-123456), "-123,456");
    assert_eq!(decimal(-1234.56, 2), "-1,234.56");
    assert_eq!(decimal(999.999, 2), "1,000.00");
    assert_eq!(decimal(10.7432, 4), "10.7432");
    for (n, expected) in [
        (999, "999"), (1000, "1.0K"), (219901, "219.9K"), (999949, "999.9K"),
        (999950, "1.00M"), (999999, "1.00M"), (58090528, "58.09M"),
        (999994999, "999.99M"), (999995000, "1.00B"), (1234560000, "1.23B"),
    ] {
        assert_eq!(compact(n), expected);
    }
}
