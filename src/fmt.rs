/// Human-readable formatting for byte counts, storage sizes, and transfer rates.
pub fn format_rate(bytes_per_sec: f64) -> String {
    let v = bytes_per_sec.max(0.0);
    if v >= 1_000_000_000.0 {
        format!("{:.1}G/s", v / 1_000_000_000.0)
    } else if v >= 1_000_000.0 {
        format!("{:.1}M/s", v / 1_000_000.0)
    } else if v >= 1_000.0 {
        format!("{:.0}K/s", v / 1_000.0)
    } else {
        format!("{:.0}B/s", v)
    }
}

pub fn format_gigabytes(gb: f64) -> String {
    if gb >= 100.0 {
        format!("{:.0} GB", gb)
    } else {
        format!("{:.1} GB", gb)
    }
}

pub fn format_bytes(count: u64) -> String {
    let kb = count as f64 / 1000.0;
    let mb = count as f64 / 1_000_000.0;
    let gb = count as f64 / 1_000_000_000.0;
    if gb >= 1.0 {
        format!("{:.1} GB", gb)
    } else if mb >= 1.0 {
        format!("{:.1} MB", mb)
    } else if kb >= 1.0 {
        format!("{:.0} KB", kb)
    } else {
        format!("{} B", count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_formatting() {
        assert_eq!(format_rate(-5.0), "0B/s");
        assert_eq!(format_rate(512.0), "512B/s");
        assert_eq!(format_rate(248_000.0), "248K/s");
        assert_eq!(format_rate(1_250_000.0), "1.2M/s");
        assert_eq!(format_rate(2_500_000_000.0), "2.5G/s");
    }

    #[test]
    fn gb_and_bytes_formatting() {
        assert_eq!(format_gigabytes(9.84), "9.8 GB");
        assert_eq!(format_gigabytes(164.2), "164 GB");
        assert_eq!(format_bytes(500), "500 B");
        assert_eq!(format_bytes(246_000), "246 KB");
        assert_eq!(format_bytes(5_161_690), "5.2 MB");
    }
}
