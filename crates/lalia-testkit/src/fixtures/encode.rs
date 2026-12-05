// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Encoders used to build fixture mail by hand. They are written here rather
//! than taken from a mail library so that fixtures can contain exactly the
//! odd forms found in real mail.

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Base64 broken into CRLF-terminated lines of 76 characters.
pub fn base64_lines(data: &[u8]) -> String {
    let b = base64(data);
    let mut out = String::with_capacity(b.len() + b.len() / 76 * 2 + 2);
    for line in b.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push_str("\r\n");
    }
    out
}

/// Quoted-printable body encoding (RFC 2045) with soft line breaks.
/// Input lines are separated by `\n`; output uses CRLF.
pub fn quoted_printable(data: &[u8]) -> String {
    let mut out = String::new();
    for (li, line) in data.split(|&b| b == b'\n').enumerate() {
        if li > 0 {
            out.push_str("\r\n");
        }
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut col = 0;
        for (i, &b) in line.iter().enumerate() {
            let last = i + 1 == line.len();
            let lit = (b == b' ' || b == b'\t') && !last || (33..=126).contains(&b) && b != b'=';
            let piece = if lit {
                (b as char).to_string()
            } else {
                format!("={b:02X}")
            };
            if col + piece.len() > 75 {
                out.push_str("=\r\n");
                col = 0;
            }
            col += piece.len();
            out.push_str(&piece);
        }
    }
    out
}

/// An RFC 2047 encoded word using B encoding.
pub fn encoded_word_b(charset: &str, bytes: &[u8]) -> String {
    format!("=?{charset}?B?{}?=", base64(bytes))
}

/// An RFC 2047 encoded word using Q encoding.
pub fn encoded_word_q(charset: &str, bytes: &[u8]) -> String {
    let mut s = format!("=?{charset}?Q?");
    for &b in bytes {
        match b {
            b' ' => s.push('_'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'!' | b'*' | b'+' | b'-' | b'/' => {
                s.push(b as char)
            }
            _ => s.push_str(&format!("={b:02X}")),
        }
    }
    s.push_str("?=");
    s
}

/// Encode text in a single-byte charset. Characters that do not fit become
/// `?`. Supported: iso-8859-1, iso-8859-15, windows-1252.
pub fn to_charset(text: &str, charset: &str) -> Vec<u8> {
    text.chars()
        .map(|c| encode_char(c, charset).unwrap_or(b'?'))
        .collect()
}

/// True if every character of `text` fits in `charset`.
pub fn fits_charset(text: &str, charset: &str) -> bool {
    text.chars().all(|c| encode_char(c, charset).is_some())
}

fn encode_char(c: char, charset: &str) -> Option<u8> {
    let u = c as u32;
    match charset {
        "iso-8859-1" => (u < 0x100).then_some(u as u8),
        "iso-8859-15" => match c {
            '€' => Some(0xA4),
            'Š' => Some(0xA6),
            'š' => Some(0xA8),
            'Ž' => Some(0xB4),
            'ž' => Some(0xB8),
            'Œ' => Some(0xBC),
            'œ' => Some(0xBD),
            'Ÿ' => Some(0xBE),
            _ if matches!(u, 0xA4 | 0xA6 | 0xA8 | 0xB4 | 0xB8 | 0xBC..=0xBE) => None,
            _ => (u < 0x100).then_some(u as u8),
        },
        "windows-1252" => match c {
            '€' => Some(0x80),
            '‚' => Some(0x82),
            '„' => Some(0x84),
            '…' => Some(0x85),
            '‘' => Some(0x91),
            '’' => Some(0x92),
            '“' => Some(0x93),
            '”' => Some(0x94),
            '–' => Some(0x96),
            '—' => Some(0x97),
            '™' => Some(0x99),
            _ if (0x80..0xA0).contains(&u) => None,
            _ => (u < 0x100).then_some(u as u8),
        },
        _ => None,
    }
}

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Days since 1970-01-01 for a civil date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// RFC 5322 date for Unix time `t` shown in the zone `offset_min` minutes
/// east of UTC, such as `Sat, 05 Dec 2026 11:40:38 +0100`.
pub fn rfc5322_date(t: i64, offset_min: i32) -> String {
    let local = t + offset_min as i64 * 60;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let sign = if offset_min < 0 { '-' } else { '+' };
    let off = offset_min.abs();
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} {}{:02}{:02}",
        DAYS[days.rem_euclid(7) as usize],
        d,
        MONTHS[m as usize - 1],
        y,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        sign,
        off / 60,
        off % 60
    )
}

/// The asctime-style date used on mbox `From ` lines, in UTC.
pub fn mbox_date(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{} {} {:2} {:02}:{:02}:{:02} {}",
        DAYS[days.rem_euclid(7) as usize],
        MONTHS[m as usize - 1],
        d,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        y
    )
}

/// IMAP INTERNALDATE form, such as `05-Dec-2026 11:40:38 +0000`.
pub fn imap_date(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:02}-{}-{} {:02}:{:02}:{:02} +0000",
        d,
        MONTHS[m as usize - 1],
        y,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Fold a header line at spaces so no line exceeds 78 characters.
pub fn fold_header(name: &str, value: &str) -> String {
    let mut out = format!("{name}:");
    let mut col = out.len();
    for (i, word) in value.split(' ').enumerate() {
        if i > 0 || !word.is_empty() {
            if col + 1 + word.len() > 78 && col > name.len() + 1 {
                out.push_str("\r\n");
                col = 0;
            }
            out.push(' ');
            out.push_str(word);
            col += 1 + word.len();
        }
    }
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn qp_lines_are_short() {
        let text = "æ".repeat(100) + "\nshort line \nend";
        let qp = quoted_printable(text.as_bytes());
        for line in qp.split("\r\n") {
            assert!(line.len() <= 76, "{line}");
        }
        // trailing space before a line break is encoded
        assert!(qp.contains("line=20\r\n"));
    }

    #[test]
    fn dates() {
        assert_eq!(rfc5322_date(0, 0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(
            rfc5322_date(1_796_467_238, 60),
            "Sat, 05 Dec 2026 11:40:38 +0100"
        );
        assert_eq!(
            rfc5322_date(1_796_467_238, -330),
            "Sat, 05 Dec 2026 05:10:38 -0530"
        );
        assert_eq!(mbox_date(1_796_467_238), "Sat Dec  5 10:40:38 2026");
        assert_eq!(imap_date(1_796_467_238), "05-Dec-2026 10:40:38 +0000");
        for days in [-1000, 0, 365, 20_000, 30_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn charsets() {
        assert_eq!(to_charset("blåbær €", "iso-8859-15"), b"bl\xe5b\xe6r \xa4");
        assert_eq!(to_charset("“€”", "windows-1252"), b"\x93\x80\x94");
        assert!(!fits_charset("日本", "iso-8859-1"));
    }

    #[test]
    fn folding() {
        let v = "word ".repeat(40);
        let h = fold_header("Subject", v.trim_end());
        for line in h.split("\r\n") {
            assert!(line.len() <= 78);
        }
        assert!(h.starts_with("Subject: word"));
    }
}
