//! The OS host: launch and grants, files, processes and Exec, sockets, TLS,
//! secrets, credentials and media, the Linux and Darwin mechanisms behind
//! them, and the native Compiler service.
#![deny(clippy::disallowed_methods)]

pub mod abi_host;
pub mod abi_sites;
pub mod argon2id;
pub mod crc;
pub mod crc32c;
pub mod cred;
// The deny sits here so entry.rs keeps its length cap.
#[deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
pub mod entry;
pub mod env;
#[path = "host/exec_grant.rs"]
pub mod exec;
#[path = "host/exec_runtime.rs"]
pub mod exec_runtime;
pub mod host;
// As for entry: the large modules deny here to keep their length caps.
#[deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
pub mod host_file;
pub mod host_ops;
pub mod media;
// As for entry: net.rs keeps its length cap.
#[deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
pub mod net;
#[deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
pub mod os;
pub mod os_net;
mod os_resolve;
pub mod os_tls;
pub mod places;
pub mod port;
pub mod pq_exchange;
pub mod provider;
#[cfg(feature = "record")]
pub mod recording;
pub mod resolve;
pub mod runner_bindings;
pub mod scram;
pub mod secret;
pub mod sha1;
pub mod sha256;
pub mod sha512;
pub mod signature;
pub mod stdin;
pub mod stdin_secret;
pub mod stop_signals;
pub mod term_restore;
pub mod tls;
pub mod tls_server;
pub mod udp_net;
pub mod unix_net;
pub mod xxh3;
pub mod zero;

use hirsel_rt_kernel::Context;
use host::unix_api as os_unix;
