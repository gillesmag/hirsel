# Codec sinks

A value encoder receives a borrowed `codec.Sink`. The fixed-width writers append
one scalar in its SEM-10 representation. `unit` emits zero bytes. `write_string`
and `write_bytes` emit the u32 little-endian count followed by the payload, and
return `CountOverflow(n)` if the count exceeds the wire width.

An encoder can forward its sink to a checked helper or to a component codec
through `codec.emit_with`. Only the codec implementation constructs sinks.
The generated encoder for a fixed record may supply its size as a reservation
hint. A refused hint leaves subsequent writes to admit their own storage.

[Value codec contract](codec.md)
