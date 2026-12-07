# Hirsel local host and launcher

This crate owns the process supervisor, launch and operator wire contracts, packed
workers, and the local host operations shared by launcher and operator commands.
The CLI parses requests and composes these operations with the compiler, resident
server, and dev control server. The launcher has no dependency on the CLI.

The launcher unit harness runs the host and operator laws from this crate's
working directory. Request subprocesses still use `HIRSEL_REQUEST_TEST_HARNESS`
when they exercise the CLI request test entry point. `host-test-fixtures` is a
test-only dependency feature of the CLI harness, not part of installed builds.
