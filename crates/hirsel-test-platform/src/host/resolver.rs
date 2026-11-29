//! Select the private NSS fixture only in an isolated test launcher.
pub fn configure() {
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
