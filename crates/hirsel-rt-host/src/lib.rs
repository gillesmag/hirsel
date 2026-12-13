//! The OS host: launch and grants, files, processes and Exec, sockets, TLS,
//! secrets, credentials and media, the Linux and Darwin mechanisms behind
//! them, and the native Compiler service.
#![deny(clippy::disallowed_methods)]

pub mod abi_host;
pub mod abi_sites;
pub mod argon2id;
pub mod crc;
pub mod crc32;
pub mod crc32c;
pub mod cred;
pub mod crypto_packet;
pub mod ct;
pub mod entry;
pub mod env;
#[path = "host/exec_grant.rs"]
pub mod exec;
#[path = "host/exec_runtime.rs"]
pub mod exec_runtime;
pub mod host;
pub mod host_file;
#[cfg(all(hirsel_fault_laws, feature = "testing"))]
mod host_fixture;
pub mod host_ops;
pub mod media;
pub mod native_kit;
pub mod net;
pub mod os;
pub mod os_net;
mod os_resolve;
pub mod os_tls;
pub mod places;
pub mod port;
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
#[cfg(feature = "sim-world")]
pub mod sim_world;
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

#[cfg(hirsel_fault_laws)]
mod wire_law;
