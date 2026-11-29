# Base32

`base32.encode(bytes, padded)` and `base32.decode(text, padded)` use the
RFC 4648 section 6 uppercase alphabet. In padded mode the last group
requires exactly the prescribed number of `=` characters. Unpadded mode
refuses `=`. Both modes refuse lowercase, whitespace, and nonzero unused
trailing bits. Decode returns `None` for invalid input and validates before
reserving the decoded length. The current memory limit governs allocation.
