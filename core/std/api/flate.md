# Flate, zlib and gzip

[API overview](../API.md). [Operations and contracts](../flate.hirsel). [CRC-32](crc32.md).
[Zstandard](zstd.md).

`std.flate` is DEFLATE (RFC 1951) in three framings, `pub type Format = Raw | Zlib | Gzip`,
for zlib (RFC 1950) and gzip (RFC 1952). Go splits these into `compress/flate`,
`compress/zlib` and `compress/gzip`. Here one module and one `Format` serve all three,
because they share every block and differ only in header and trailer.

The decoder uses a 32 KiB history ring, with a bit reservoir that retains a
partial symbol across input calls. The same engine serves whole buffers and
push calls. Gzip header fields and header CRCs are included in the framing checks.

## Whole buffers

```
pub type FlateError = Truncated | Corrupt(u64) | Header | Checksum | TooLarge | TrailingData(u64)
pub type Error = Data(FlateError)
pub fn flate.checked_level(value: u8) -> Option[Level] noalloc
pub fn flate.decode(mut out: Bytes, format: Format, data: Bytes, max_output: u64) -> Result[(), Error]
pub fn flate.encode(mut out: Bytes, format: Format, data: Bytes, level: Level)
```

Both append to `out`. `decode` reads exactly one stream: one gzip member, one zlib stream, or one raw stream up
to its final block. `max_output` bounds the decoded size, and passing it gives `TooLarge`. Any error leaves `out`
at its entry length.
That bound is the defence against decompression bombs, and a caller states it. Bytes after
the stream give `TrailingData(offset)`, where Go would ignore them. A gzip file of several
members is decoded one member at a time with the streaming decoder. `Corrupt(offset)`
gives the input offset of the bad unit. `Checksum` is a CRC-32 (gzip) or Adler-32 (zlib)
mismatch, and `Header` is an invalid header or reserved flag.

`checked_level` accepts 0 through 9 and returns `None` for every other value.
`encode`, `encoder`, `compact_encoder` and `reset` take the opaque `Level`, so a
refused level cannot start a stream, drop an active stream, or touch the output.
Level 0 writes stored blocks, 1 is the
fastest, 6 is the usual default, and 9 is the smallest, as in zlib and Go. A gzip header has
no name, comment or modification time (MTIME 0) and OS 255, so the output depends only on
`data` and `level`. The contract is that `decode` appends `data`. The exact bytes are this
implementation's and may change between releases. They are not a format to compare
against.

## Streaming

```
pub type Stop = NeedInput | NeedOutput | Done
pub type Step { consumed: u64, produced: u64, stop: Stop }
pub fn flate.decoder(format: Format) -> Decoder
pub fn flate.decode_step(mut d: Decoder, mut out: Bytes, input: Bytes, lo: u64, hi: u64) -> Result[Step, FlateError]
pub fn flate.encoder(format: Format, level: Level) -> Encoder
pub fn flate.compact_encoder(format: Format, level: Level) -> Encoder
pub fn flate.reset(mut e: Encoder, format: Format, requested: Level)
pub fn flate.encode_step(mut e: Encoder, mut out: Bytes, input: Bytes, lo: u64, hi: u64) -> Step
pub fn flate.finish_step(mut e: Encoder, mut out: Bytes) -> Step
```

The streaming operations are push-style, like zlib's `inflate`/`deflate` and Rust
`flate2`'s `Decompress::decompress`. Each call consumes from `input[lo, hi)` and appends at
most the spare capacity of `out`, so the caller owns every buffer and chooses its sizes. The
spare capacity is the step's window, the one exception to the
[output-buffer limits rule](../API.md#output-buffers). `stop` says why the call returned:

- `NeedInput`: `input[lo + consumed, hi)` is spent. A decoder keeps its partial unit and
  resumes when the caller supplies the bytes that follow.
- `NeedOutput`: `out` is full. The caller makes room and calls again, with or without new
  input. A step offered no spare room leaves `out` unchanged.
- `Done`: the stream ended. After that, `decode_step` consumes nothing, and the caller reads
  `lo + consumed` to find what follows (the next gzip member, a protocol frame).
  `finish_step` returns `Done` once the final block and trailer are written, and
  `NeedOutput` until then.

`reset` starts another stream on an encoder and keeps its buffers, so a caller that writes
many short streams makes one encoder and resets it for each. The new stream's bytes are those
of a fresh encoder with the same format, level and block size. Reset drops any
unfinished stream. `compact_encoder` uses 1 KiB blocks and smaller match tables
for callers with a smaller byte grant. It produces the same stream formats and
uses the same step operations.

Above level 0, each block of up to 32 KiB is written as stored bytes, fixed codes or dynamic
codes, whichever is smallest.

A caller branches on `stop`, never on `consumed` or `produced` being zero: a step can
consume header bytes and still need output room, and a full `out` is not the end of input.

- **Authority.** None. Compression is pure computation over bytes the caller holds.
- **Charging.** `decoder` admits its 32 KiB window plus its code tables, and `encoder` its
  block and staging buffers and, above level 0, its hash chains, token buffer and code
  tables (about 72 KiB at level 0 and 400 KiB above it). The compact encoder charges
  2,192 B for buffer storage at level 0 and 22,208 B above level 0. Both constructors
  are under the current limit, and the state is refunded when it is dropped. The step
  operations admit nothing. `reset` admits nothing, except that an encoder made at level 0
  admits the chains, tokens and tables on its first reset to a higher level. The whole-buffer operations admit their state and their
  output, which grows by GROWTH, and on failure they clean and refund it.
  Steps are O(input + output).
- **Failures.** A refused allocation raises `Capacity`. A decoder that reports a
  data error returns that error on every later call.
- **Replay.** These operations pass no replay point. A replay recomputes them from the
  bytes that reached the run.
