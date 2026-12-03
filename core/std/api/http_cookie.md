# HTTP cookie

[API overview](../API.md). [Operations and contracts](../http_cookie.hirsel).

`std.http_cookie` parses and serializes bounded RFC 6265 Cookie and Set-Cookie
field values. Cookie pairs are spans into the caller's input, so parsing allocates
only the output list. `parse_cookie` validates the wire grammar, ignores empty
semicolon segments, and fails `TooMany` rather than truncating at the caller's
pair bound. `cookie_writer` serializes pairs in the receiver order with `'; '`
after the first.

`parse_set_cookie` recognizes attribute names case-insensitively. Expires uses
the RFC 6265 cookie-date grammar, including its fixed interpretation of
two-digit years. Domain and Path are input spans. Domain omits one leading
dot. A missing or invalid Path uses `None` so the caller can supply the default
path. Max-Age is signed seconds. Invalid dates and Max-Age values outside the
signed 64-bit range are ignored. When an attribute repeats, the last recognized
value applies. SameSite accepts `Lax`, `Strict` and `None`. The parser leaves
domain matching, default-path selection and cookie storage to the caller.

`write_set_cookie` emits attributes in this order: Expires, Max-Age, Domain,
Path, Secure, HttpOnly, SameSite. The writer requires a non-negative Max-Age
(allowing `Max-Age=0` to clear a cookie) and uses IMF-fixdate for Expires.

Values remain exactly as received when parsing, including surrounding quotes when
present. Serializers validate cookie names as HTTP tokens and values as RFC 6265
cookie values. A Capacity refusal leaves the output unchanged.

## Types

```
pub type Error = Invalid(u64) | TooMany
pub type Pair: key { name: http1.Span, value: http1.Span }
pub type SameSite: key = Lax | Strict | SameSiteNone
pub type SetCookie { ... }
pub opaque type CookieWriter { ... }
```

## Decisions

- **RFC 6265 is the oracle.** Cookie pair syntax, permissive Set-Cookie parsing,
  and expiry parsing follow RFC 6265 §4 and §5. SameSite is the deployed extension carried as a small closed sum.
- **Strict Cookie parsing.** A server receiving a Cookie header needs the field
  grammar, not browser repair. Malformed pairs are offset errors; empty segments
  are skipped because they carry no pair.
- **Spans rather than copies.** Pair and attribute slices borrow their meaning
  from the input, matching `std.uri`; only ownership of the output
  list grows.
