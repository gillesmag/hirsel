use super::pitr;

const WAIT_EXAMPLES: &[(&str, Option<u64>)] = &[
    ("000ms", Some(0)),
    ("1ms", Some(1)),
    ("002s", Some(2_000)),
    ("3m", Some(180_000)),
    ("4h", Some(14_400_000)),
    ("18446744073709551615ms", Some(u64::MAX)),
    ("5124095576030h", Some(18_446_744_073_708_000_000)),
    ("5124095576031h", None),
    ("18446744073709551616ms", None),
    ("18446744073709552s", None),
    ("", None),
    ("200", None),
    ("ms", None),
    ("1.5s", None),
    ("-1s", None),
    ("+1s", None),
    (" 1m", None),
    ("1ms\n", None),
    ("1MS", None),
    ("１s", None),
];

type SelectorExample = (&'static str, Option<&'static [&'static str]>);
const SELECTOR_EXAMPLES: &[SelectorExample] = &[
    ("latest", Some(&["latest"])),
    ("boundary:Ab00fF", Some(&["boundary", "Ab00fF"])),
    ("at:main,000", Some(&["at", "0", "0"])),
    ("version:+0002,+0003", Some(&["version", "2", "3"])),
    (
        "version:4294967295,18446744073709551615",
        Some(&["version", "4294967295", "18446744073709551615"]),
    ),
    ("version:4294967296,0", None),
    ("at:main,1970-01-01T00:00:00Z", Some(&["at", "0", "0"])),
    (
        "at:7,2026-12-01T10:20:30.123+02:00",
        Some(&["at", "7", "1796113230123"]),
    ),
    (
        "at:main,2024-02-29T23:59:59.5Z",
        Some(&["at", "0", "1709251199500"]),
    ),
    (
        "at:main,1969-12-31T23:30:00-01:00",
        Some(&["at", "0", "1800000"]),
    ),
    ("at:main,2026-12-01T10:20:30.1234Z", None),
    ("at:main,2026-12-01T10:20:30.1230Z", None),
    ("at:main,2025-02-29T00:00:00Z", None),
    ("at:main,2026-12-01T10:20:60Z", None),
    ("at:main,1969-12-31T23:59:59Z", None),
    ("at:main,2026-12-01t10:20:30z", None),
    ("at:main,2026-12-01T10:20:30", None),
    ("version:main,1970-01-01T00:00:00Z", None),
    ("at:main,18446744073709551616", None),
    ("", None),
    ("Latest", None),
    ("latest:", None),
    ("boundary:", None),
    ("boundary:a", None),
    ("boundary:0g", None),
    ("at:MAIN,1", None),
    ("at:-1,2", None),
    ("at:main, 1", None),
    ("at:main,1,2", None),
    ("version:,1", None),
    ("version:main,", None),
    ("version:main,+", None),
    ("version:main,１", None),
];

fn decimal(digits: &str) -> Option<u128> {
    if digits.is_empty() {
        return None;
    }
    digits.chars().try_fold(0u128, |n, c| {
        n.checked_mul(10)?.checked_add(u128::from(c.to_digit(10)?))
    })
}

fn wait_model(text: &str) -> Option<u64> {
    let boundary = text.find(|c: char| !c.is_ascii_digit())?;
    let (digits, units) = text.split_at(boundary);
    let ms = match units {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60 * 1_000,
        "h" => 60 * 60 * 1_000,
        _ => return None,
    };
    decimal(digits)?.checked_mul(ms)?.try_into().ok()
}

// RFC 3339 by counting: each whole year and month before the instant adds its days.
fn instant_model(text: &str) -> Option<u64> {
    let (date, clock) = text.split_once('T')?;
    let (clock, offset) = if let Some(clock) = clock.strip_suffix('Z') {
        (clock, 0i128)
    } else {
        let at = clock.len().checked_sub(6)?;
        let (clock, zone) = (clock.get(..at)?, clock.get(at..)?);
        let sign = match zone.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (hours, minutes) = zone[1..].split_once(':')?;
        let (hours, minutes) = (fixed(hours, 2)?, fixed(minutes, 2)?);
        if hours > 23 || minutes > 59 {
            return None;
        }
        (clock, sign * (hours * 60 + minutes))
    };
    let (clock, millis) = match clock.split_once('.') {
        Some((clock, fraction)) => {
            if !(1..=3).contains(&fraction.len()) {
                return None;
            }
            let padded = format!("{fraction:0<3}");
            (clock, fixed(&padded, 3)?)
        }
        None => (clock, 0),
    };
    let date: Vec<&str> = date.split('-').collect();
    let clock: Vec<&str> = clock.split(':').collect();
    let (&[year, month, day], &[hour, minute, second]) = (&date[..], &clock[..]) else {
        return None;
    };
    let (year, month, day) = (fixed(year, 4)?, fixed(month, 2)?, fixed(day, 2)?);
    let (hour, minute, second) = (fixed(hour, 2)?, fixed(minute, 2)?, fixed(second, 2)?);
    let leap = |y: i128| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let lengths = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month) || day < 1 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if day > lengths[usize::try_from(month - 1).ok()?] {
        return None;
    }
    let mut days: i128 = 0;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    for y in year..1970 {
        days -= if leap(y) { 366 } else { 365 };
    }
    for length in &lengths[..usize::try_from(month - 1).ok()?] {
        days += length;
    }
    days += day - 1;
    let minutes = (days * 24 + hour) * 60 + minute - offset;
    u64::try_from((minutes * 60 + second) * 1000 + millis).ok()
}

fn fixed(text: &str, width: usize) -> Option<i128> {
    (text.len() == width && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn selector_model(text: &str) -> Option<Vec<String>> {
    if text == "latest" {
        return Some(vec![text.into()]);
    }
    if let Some(token) = text.strip_prefix("boundary:") {
        let mut bytes = token.as_bytes().chunks_exact(2);
        return (!token.is_empty()
            && bytes.remainder().is_empty()
            && bytes.all(|p| p.iter().all(u8::is_ascii_hexdigit)))
        .then(|| vec!["boundary".into(), token.into()]);
    }
    for kind in ["version", "at"] {
        if let Some(fields) = text.strip_prefix(kind).and_then(|s| s.strip_prefix(':')) {
            let mut fields = fields.split(',');
            let branch = fields.next()?;
            let number = fields.next()?;
            if fields.next().is_some() {
                return None;
            }
            let branch: u32 = if branch == "main" {
                0
            } else {
                decimal(branch.strip_prefix('+').unwrap_or(branch))?
                    .try_into()
                    .ok()?
            };
            let number: u64 = match decimal(number.strip_prefix('+').unwrap_or(number)) {
                Some(n) => n.try_into().ok()?,
                None if kind == "at" => instant_model(number)?,
                None => return None,
            };
            return Some(vec![kind.into(), branch.to_string(), number.to_string()]);
        }
    }
    None
}

struct Rng(u64);

impl Rng {
    fn index(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn check_generated(seed: u64, examples: impl Iterator<Item = &'static str>, check: impl Fn(&str)) {
    let mut rng = Rng(seed);
    let examples: Vec<Vec<char>> = examples.map(|s| s.chars().collect()).collect();
    let example_chars: Vec<_> = examples.iter().flatten().copied().collect();
    let wider: Vec<_> = (0..=127)
        .map(char::from)
        .chain(['é', '中', '１', '−', '\u{00a0}', '🧪'])
        .collect();
    for _ in 0..4096 {
        let base = &examples[rng.index(examples.len())];
        let mut input = if rng.index(4) == 0 {
            vec![]
        } else {
            base.clone()
        };
        for _ in 0..=rng.index(4) {
            let start = rng.index(input.len() + 1);
            let end = start + rng.index((input.len() - start).min(5) + 1);
            let replacement = match rng.index(3) {
                0 => vec![example_chars[rng.index(example_chars.len())]],
                1 => {
                    let sample = &examples[rng.index(examples.len())];
                    let first = rng.index(sample.len() + 1);
                    let last = first + rng.index(sample.len() - first + 1);
                    sample[first..last].to_vec()
                }
                _ => {
                    let len = rng.index(9);
                    (0..len).map(|_| wider[rng.index(wider.len())]).collect()
                }
            };
            drop(input.splice(start..end, replacement));
        }
        check(&input.into_iter().collect::<String>());
    }
}

#[test]
fn wait_durations_match_example_seeded_model() {
    let parsed = |text: &str| {
        hirsel_cli_args::wait_duration(text)
            .ok()
            .map(|d| d.as_millis())
    };
    for &(text, expected) in WAIT_EXAMPLES {
        assert_eq!(wait_model(text), expected, "{text:?}");
        assert_eq!(parsed(text), expected.map(u128::from), "{text:?}");
    }
    check_generated(
        0x7e99_a2e4_7aea_118b,
        WAIT_EXAMPLES.iter().map(|e| e.0),
        |text| {
            assert_eq!(parsed(text), wait_model(text).map(u128::from), "{text:?}");
        },
    );
}

#[test]
fn pitr_selectors_match_example_seeded_model() {
    for &(text, expected) in SELECTOR_EXAMPLES {
        let expected = expected.map(|args| args.iter().map(|s| (*s).to_owned()).collect());
        assert_eq!(selector_model(text), expected, "{text:?}");
        assert_eq!(pitr::selector(text).ok(), expected, "{text:?}");
    }
    check_generated(
        0x1914_5718_8e8c_8819,
        SELECTOR_EXAMPLES.iter().map(|e| e.0),
        |text| {
            assert_eq!(pitr::selector(text).ok(), selector_model(text), "{text:?}");
        },
    );
}
