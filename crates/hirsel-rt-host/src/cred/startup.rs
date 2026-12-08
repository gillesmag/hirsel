//! What startup reads from the Cred grants. The driver links these operations
//! only into a build with a Cred grant, so source parsing stays out of others.
use super::Granted;
use hirsel_core_net::CredSource;

/// Parses the startup grant without contacting the credential source.
pub struct GrantOperations {
    pub(crate) receive_rights: crate::secret::rights::Receive,
    pub(crate) check_settings: fn() -> std::io::Result<()>,
    pub(crate) bind: crate::entry::BindRecord<Granted>,
    pub(crate) receive_launch:
        fn(bool) -> Result<crate::entry::LaunchChannels, crate::entry::StartupError>,
    /// Whether a grant's source names its STS endpoint by DNS, which only the
    /// launcher's resolver answers.
    pub(crate) needs_resolver: fn(&[u8]) -> bool,
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_cred_ops: GrantOperations = GrantOperations {
    receive_rights: crate::secret::rights::bootstrap,
    check_settings: || hirsel_rt_reactor::imds_ttl_s().map(|_| ()),
    bind: |bindings, views, index, (entries, workdir)| {
        bindings
            .add(Granted::read(views, index, entries, workdir))
            .then_some(())
            .ok_or(None)
    },
    receive_launch: crate::entry::receive_resolver_launch,
    needs_resolver: |source| {
        std::str::from_utf8(source)
            .ok()
            .and_then(|source| CredSource::parse(source).ok())
            .is_some_and(|source| source.needs_resolver())
    },
};
