# Zstandard

[API overview](../API.md). [Operations and contracts](../zstd.hirsel). [Flate](flate.md).

`std.zstd` reads and writes RFC 8878 Zstandard frames.

The decoder buffers one compressed block for the reverse bitstream. It
retains entropy tables and match history across blocks in a frame. It checks
each input access against its section and verifies the frame's declared
content size and checksum.

```
pub type ZstdError = Truncated | BadMagic | ReservedBit | Corrupt | BlockOversize | Checksum | ContentSize | WindowTooLarge(u64) | TooLarge | TrailingData(u64)
pub type Error = Data(ZstdError)
pub fn zstd.dictionary(data: Bytes) -> Result[Dictionary, Error]
pub fn zstd.decode(mut out: Bytes, data: Bytes, max_output: u64, max_window: u64) -> Result[(), Error]
pub fn zstd.decode_with(d: Dictionary, mut out: Bytes, data: Bytes, max_output: u64, max_window: u64) -> Result[(), Error]
pub fn zstd.decoder(max_window: u64, max_output: u64, take dict: Option[Dictionary]) -> Decoder
pub fn zstd.decode_step(mut d: Decoder, mut out: Bytes, input: Bytes, lo: u64, hi: u64) -> Result[flate.Step, ZstdError]
pub fn zstd.checked_level(value: u8) -> Option[Level] noalloc
pub fn zstd.encoder(level: Level) -> Encoder
pub fn zstd.encode_step(mut e: Encoder, mut out: Bytes, input: Bytes, lo: u64, hi: u64) -> flate.Step
pub fn zstd.finish_step(mut e: Encoder, mut out: Bytes) -> flate.Step
pub fn zstd.encode(mut out: Bytes, data: Bytes, level: Level)
```

**Decoding.** `decode` appends to `out` and reads one or more concatenated frames, and skips skippable frames,
as `zstd -d` does. `max_output` bounds the total output (`TooLarge`). Any error leaves `out` at its entry length. `max_window` bounds
the window a frame may demand (`WindowTooLarge(asked)`), because the window is memory the
decoder must hold. RFC 8878 recommends that decoders support 8 MiB, which suits
`max_window`. A frame whose header states a content size must produce exactly that many
bytes (`ContentSize`). A frame with a checksum must match the low 32 bits of its XXH64
(`Checksum`). XXH64 is private to this module. Bytes that are not a frame give
`TrailingData(offset)`. `Dictionary` is a validated dictionary or raw-content prefix,
reused across frames. A frame that names a dictionary ID must match it, while a frame that
omits the ID may still use the supplied dictionary. `decoder` constructs a streaming decoder
bounded by `max_window` and `max_output`, with an optional owned `Dictionary`. `decode_step`
is `flate.decode_step`'s push protocol, with the same [`Step` and stop reasons](flate.md#streaming),
and it reports `Done` after each frame.

**Encoding.** `checked_level` accepts 1 through 19 and returns `None` for every
other value. Both `encoder` and `encode` take the opaque `Level`, so a refused
level cannot start a stream or touch the output.
`encoder`, `encode_step` and `finish_step` mirror `std.flate`'s streaming
push protocol (reusing `flate.Step` and `flate.Stop`), compressing blocks with LZ77 bounded
hash chains, repeat offsets, Huffman-coded literals (with treeless reuse across blocks), and
FSE-coded sequences (predefined, RLE, compressed, or repeat mode per block). `encode` is the
one-shot form built on the same streaming encoder, writing one frame at `level` 1 to 19 with
the content size and an XXH64 checksum, and no dictionary. Its contract is that `decode`
appends `data` and that `zstd -d` accepts the frame. Levels 1 through 19 select increasing
window log, hash log, chain depth, search length and target length.

- **Authority.** None.
- **Charging.** A streaming `decoder` admits its window (at most `min(max_window, max_output)`)
  and its tables up front; one-shot `decode` and `decode_with` size their history and block
  buffers from each parsed frame header within those caps. An encoder admits its level's
  sliding window, hash/chain tables and per-block scratch up front
  (about 1.1 MiB at level 1, 1.8 MiB at level 3, 3.8 MiB at level 9, and 8.3 MiB at level 19).
  Both are under the current limit. Whole-buffer outputs grow by GROWTH and are refunded on
  failure. The step operations admit nothing.
- **Failures.** A refused allocation raises `Capacity`. A decoder that reports a
  data error returns that error on every later call.
- **Replay.** These operations pass no replay point and are recomputed on replay.
