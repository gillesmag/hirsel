# Tape format

The format-22 header, block framing, checksums and frame codec for a recording
file (tape), shared by the recording runtime and the operator tape commands
(`docs/recording.md#format`). This crate owns the portable provider operation
codes it encodes. It has no execution or host authority. The runtime tape
harness exercises byte vectors, corruption, truncation and schedule laws.

Each unit has its own stream and records its task dispatches as TURN frames.
REPEAT stores periodic CHOOSE frames and replay expands them to their original positions.
