# HTTP date

[API overview](../API.md). [Operations and contracts](../http_date.hirsel).

`std.http_date` implements RFC 9110 date/time fields. `parse` accepts exactly the
three HTTP-date forms a recipient must accept: IMF-fixdate, obsolete RFC 850, and
ANSI C asctime. `push` generates only IMF-fixdate, as RFC 9110 requires of senders.
`retry_after_ms` accepts either an HTTP-date or decimal delay-seconds and returns
the delay in milliseconds. An absolute date uses the supplied receiver clock.

`parse(data, now_ms)` needs `now_ms` because RFC 850's two-digit year is defined
relative to the receiver's clock: a timestamp more than 50 years in the future is
read one century earlier. The selected year can cross a century boundary in
either direction. IMF-fixdate and asctime ignore that clock except for
validating that it is in range. HTTP-date is case-sensitive. A leap-second value
of 60 is represented as second 59 because `std.time.Timestamp` has no separate
leap-second instant.

`push(mut out, timestamp)` appends exactly `DATE_BYTES` (29) bytes after an exact
atomic reservation. `retry_after_ms` returns zero for a date at or before
`now_ms` and `Range` when decimal arithmetic or either timestamp leaves the
representable range.

## Types

```
pub type Error = Invalid(u64) | Range
pub const DATE_BYTES: u64 = 29
```

## Decisions

- **RFC 9110 is the oracle.** The accepted grammars, examples, generation rule and
  Retry-After forms come from RFC 9110 §5.6.7 and §10.2.3. Obsolete forms are
  accepted only when parsing; serialization never emits them.
- **Caller-supplied receiver clock.** The two-digit-year rule cannot be exact as a
  pure function of the field bytes. Passing `now_ms` keeps wall-clock access
  explicit and makes retry calculations testable.
- **No robust non-HTTP extensions.** RFC 9110 notes that recipients may see other
  Internet Message Format dates, but HTTP-date conformance requires only these
  three grammars. Extra whitespace, lowercase names and numeric time zones are
  rejected at their offsets rather than guessed.
