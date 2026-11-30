# DEFLATE level 1 throughput

`bench.hirsel` and `zlib_level1.c` compress the same 960x540 frame, 2,073,600
bytes of blue, green, red and a zero pad byte per pixel, as raw DEFLATE at
level 1. The Hirsel side uses `std.flate` with `Raw()` and level 1. The C side
uses zlib's deflate with window bits -15, level 1 and the default strategy.

Both generate the frame from fixed seeds and print its FNV-1a hash as
`input_fnv`, which must be equal on both sides:

- `screen` is a dark terminal: 33 lines of 120 cells of 8x16 pixels, with
  pseudo-random glyphs at four coverage levels in six colours.
- `noisy` is photo-like: three smooth gradients with uniform noise of ±8 per
  channel.

The arguments are the frame, the piece size, the warm-up passes, the timed
passes and the mode. A piece size of 0 compresses the frame as one stream. Any
other size cuts it into pieces of that many bytes and writes one stream for
each; 15360 is one 64x60 tile and 624 is a small damage rectangle. The mode
says where each stream's state comes from:

- `fresh` makes it for every stream: `std.flate.encode` on the Hirsel side,
  `deflateInit2` and `deflateEnd` on the C side.
- `reuse` makes it once and resets it for every stream: `std.flate.reset` on
  the Hirsel side, `deflateReset` on the C side.

Each side prints the output size, the median and fastest pass in nanoseconds,
`kb_per_s`, which is input bytes per millisecond of the median pass, the
number of streams as `calls`, and the median pass divided by it as
`ns_per_call`. Before timing, the Hirsel side decodes every stream and fails
unless it gives back its input, and in `reuse` mode fails unless the reset
encoder writes the bytes a fresh one does.

Build the Hirsel entry as module `main` of a package that depends on `std@1`,
with the canonical core and std sources, LLVM release, the release compiler,
the shipping runtime, and Stdout and Clock grants. `inputs` in
`core/tools/omap_bench.py` writes such a manifest. Build the C side with
`cc -O2 -static zlib_level1.c -lz`.

Run both on one pinned core of the same host, in turn:

```
taskset -c 8 BINARY screen 0 5 31 fresh
taskset -c 8 BINARY noisy 0 5 31 fresh
taskset -c 8 BINARY screen 624 5 31 reuse
```

With `dump` as a sixth argument the Hirsel side writes its streams for the
frame to stdout, one after another, instead. With `check` the C side inflates
such streams from stdin and fails unless they are the frame's pieces in order:

```
HIRSEL screen 0 0 0 fresh dump | ZLIB screen 0 0 0 fresh check
HIRSEL noisy 15360 0 0 reuse dump | ZLIB noisy 15360 0 0 reuse check
```
