# Io

[API overview](../API.md). [Process](process.md). [Stdin](stdin.md). [Operations and contracts](../io.hirsel).

Buffered I/O uses explicit host capabilities. `Lines` owns its input source and
lexical line views freeze its buffer. `BufferedInput` reads raw bytes into a
reusable buffer. `read_until_lf` appends through the delimiter or EOF.
`Out` exposes `pending` and explicit
`flush`; it performs no hidden close or flush work. Source contracts specify
allocation, buffer growth and partial host effects for each operation.

**Input sources.** `pub type Input = File(HostFile) | Stdin(Stdin)` is the one source
type for every buffered reader in this module. `lines(take src: Input, cap: u64) -> Lines`
and `buffered_input(take src: Input, cap: u64) -> BufferedInput` take ownership of the source.
If buffer allocation raises `Capacity`, cleanup closes the source. A `File` source reads
through `host.read`. A `Stdin` source reads through `stdin.read` with deadline `Never`, so it
is a cancellation point while it waits. `io.Error` is
`Io(IoError) | Stdin(StdinError) | Capacity(Capacity) | NotUtf8`, and each arm comes
from the source that produced it. `read_all(i: Stdin) -> Result[Bytes, Error] waits`
reads to end of input. It grows by GROWTH from 4096 bytes under the current limit, as
`file.read` does, and on failure the bytes read so far are cleaned and refunded.

**Copying.** `copy_all` copies to EOF and `copy_n` copies up to a requested
number of bytes. Hirsel reserves the name `copy`. Both operations accept an
`Output` of `OutFile(HostFile)` or `OutStdout(Stdout)` and reuse caller-owned
scratch. A zero-capacity scratch reserves 8192 bytes on the first use. A
zero-byte request returns immediately. Both operations return the committed
byte count. `CopyWrite(error, copied)` reports all earlier chunks plus the
committed prefix of the failing chunk. A short `copy_n` result means EOF.
`copy_n` leaves bytes beyond the requested count unread. A failed write can
leave the source advanced through the chunk that contained the failure.
