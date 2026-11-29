# Ordered key writers

A hand-written ordered key encoder receives a borrowed `codec.KeySink`.
The unsigned writers append big-endian bytes. The signed writers flip the
sign bit before writing that width. The string and byte writers escape zero
bytes and terminate the field with two zero bytes. A descending component
inverts each emitted byte, including both bytes of the terminator.

The checked encoder may inspect borrowed fields, match variants and call
component writers. An integer transformation declared `@codec_value` may use
scalar arithmetic, local variables and range loops. Its declaration requires
the compiler to check its body before it can participate in an encoding.

[Ordered key format](codec.md)
