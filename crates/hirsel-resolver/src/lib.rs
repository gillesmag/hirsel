//! NET-11 answers and the host resolver that produces them. A Linux or macOS
//! launcher calls it for its Place over the private launcher channel. An iOS
//! app has no launcher, so its runtime calls it in-process.
use std::{
    ffi::CStr,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr,
};

#[cfg(test)]
hirsel_guard::install!();

mod host;
mod names;
mod sts_source;

pub use host::*;
pub use names::{Name, Pattern, ResolveRule};
pub use sts_source::StsSource;

pub type Binding = [u8; 32];
#[derive(Debug, Eq, PartialEq)]
pub enum Failure {
    Denied,
    Resolver(i32),
    Transport(i32),
}
pub type Answer = Result<Vec<IpAddr>, Failure>;

pub fn cred_binding(source: &str) -> Binding {
    hirsel_core_ids::ContentHash::of_parts("hirsel.resolver.cred", [source.as_bytes()]).0
}

/// At most `capacity` distinct addresses of `name`, in the host's order.
pub fn getaddrinfo(name: &CStr, capacity: usize) -> Answer {
    struct AddrInfo(*mut libc::addrinfo);
    impl Drop for AddrInfo {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: this owns the head returned by a successful getaddrinfo.
                unsafe { libc::freeaddrinfo(self.0) };
            }
        }
    }
    // SAFETY: zero initializes the unused C hint fields. The C string and
    // hints stay live for the call, which writes only to the out pointer.
    let hints = libc::addrinfo {
        ai_family: libc::AF_UNSPEC,
        ai_socktype: libc::SOCK_STREAM,
        ..unsafe { std::mem::zeroed() }
    };
    let mut head = ptr::null_mut();
    let code = unsafe { libc::getaddrinfo(name.as_ptr(), ptr::null(), &hints, &mut head) };
    match code {
        0 => {}
        libc::EAI_NONAME | libc::EAI_NODATA => return Ok(Vec::new()),
        code => return Err(Failure::Resolver(code)),
    }
    let list = AddrInfo(head);
    let mut entry = list.0;
    let mut addresses = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while addresses.len() < capacity && !entry.is_null() {
        // SAFETY: getaddrinfo owns a list of live records, each pointing to
        // its initialized address structure for the reported family.
        let item = unsafe { &*entry };
        let address = match item.ai_family {
            libc::AF_INET => {
                let v4 = unsafe { &*item.ai_addr.cast::<libc::sockaddr_in>() };
                Some(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let v6 = unsafe { &*item.ai_addr.cast::<libc::sockaddr_in6>() };
                Some(Ipv6Addr::from(v6.sin6_addr.s6_addr).into())
            }
            _ => None,
        };
        if let Some(address) = address
            && seen.insert(address)
        {
            addresses.push(address);
        }
        entry = item.ai_next;
    }
    Ok(addresses)
}
