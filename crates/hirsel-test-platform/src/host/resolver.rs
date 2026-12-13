pub const fn has_nss_oracle() -> bool {
    cfg!(all(target_os = "linux", target_env = "gnu"))
}

pub fn configure_nss_oracle() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("HIRSEL_TEST_NSS").is_some() {
        unsafe extern "C" {
            fn __nss_configure_lookup(
                database: *const libc::c_char,
                services: *const libc::c_char,
            ) -> libc::c_int;
        }
        // SAFETY: glibc reads two static, NUL-terminated strings.
        assert_eq!(
            unsafe { __nss_configure_lookup(c"hosts".as_ptr(), c"hirsellaw".as_ptr()) },
            0
        );
    }
}

#[cfg(hirsel_fault_laws)]
pub struct ResolverLaw(std::sync::Mutex<crate::fault::Armed>);

#[cfg(hirsel_fault_laws)]
impl ResolverLaw {
    pub fn receive(socket: std::os::unix::net::UnixStream) -> std::io::Result<Self> {
        use crate::fault::{Armed, Role};
        let wait = Some(std::time::Duration::from_secs(8));
        socket.set_read_timeout(wait)?;
        socket.set_write_timeout(wait)?;
        let armed = Armed::receive(socket, |role| role == Role::Resolver)?;
        armed.require_controller()?;
        Ok(Self(std::sync::Mutex::new(armed)))
    }

    pub fn lookup(&self, name: &std::ffi::CStr) -> Result<[std::net::IpAddr; 3], i32> {
        use crate::fault::Action;
        let armed = self.0.lock().unwrap();
        armed
            .report(&[])
            .unwrap_or_else(|_| std::process::exit(122));
        if armed.plan().action == Action::ResolverOffline {
            return Err(libc::EAI_AGAIN);
        }
        if name != c"DUP.TEST." {
            return Err(libc::EAI_FAIL);
        }
        use std::net::{Ipv4Addr, Ipv6Addr};
        let v6 = Ipv6Addr::LOCALHOST.into();
        Ok([v6, v6, Ipv4Addr::new(192, 0, 2, 17).into()])
    }
}
