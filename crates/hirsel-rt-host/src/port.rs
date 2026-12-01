//! The served ports' ledger as the host adapters see it. The virtual
//! providers above the host define each function under its exported name, so
//! a program links only the operations it reaches.
use crate::{host_file::CellWords, net::Counts, net::Refusal, udp_net::served::Retirement};
use hirsel_rt_kernel::provider::Provider;

unsafe extern "Rust" {
    /// Whether a port socket's key is still live (a non-port socket always is).
    #[link_name = "hirsel_rt_port_socket_live"]
    pub safe fn socket_live(provider: &Provider, key: u64) -> bool;

    /// Whether `handle` is a grant of the generation that is still serving.
    #[link_name = "hirsel_rt_port_grant_live"]
    pub safe fn grant_live(provider: &Provider, handle: u64) -> bool;

    /// Register a narrowed grant only on the generation that authorized its
    /// parent.
    #[link_name = "hirsel_rt_port_grant_child"]
    pub safe fn grant_child(provider: &Provider, parent: u64, child: u64) -> bool;

    /// Whether `provider` is a served Exec port.
    #[link_name = "hirsel_rt_port_exec"]
    pub safe fn exec_port(provider: &Provider) -> bool;

    /// `net.split` on a port's socket: both halves are live and the server is
    /// asked nothing.
    #[link_name = "hirsel_rt_port_split_socket"]
    pub safe fn split_socket(provider: &Provider, key: u64);

    /// `net.join` on a port socket's live halves. False when the halves are
    /// not both live.
    #[link_name = "hirsel_rt_port_join_socket"]
    pub safe fn join_socket(provider: &Provider, key: u64) -> bool;

    /// A dropped port socket, half or listener (FAIL-13). Returns whether the
    /// caller now holds no part of it.
    #[link_name = "hirsel_rt_port_release_socket"]
    pub safe fn release_socket(provider: &Provider, key: u64) -> bool;

    /// A dropped served UDP socket: the port keeps `retirement` until its
    /// server sees the release.
    #[link_name = "hirsel_rt_port_release_udp"]
    pub safe fn release_udp(provider: &Provider, key: u64, retirement: Retirement);

    /// NET-18 counts of the generation that authorized `handle`, after
    /// recording `increment`. None for a non-port provider, `Err` for a
    /// withdrawn generation.
    #[link_name = "hirsel_rt_port_denials"]
    pub safe fn port_denials(
        provider: &Provider,
        handle: Option<u64>,
        increment: Option<Refusal>,
    ) -> Option<Result<Counts, ()>>;

    /// A derived Dir or narrowed grant word lives until its issuing port
    /// withdraws; `words` is called once, now or at withdrawal.
    #[link_name = "hirsel_rt_port_track_derived_word"]
    pub safe fn track_derived_word(
        provider: &Provider,
        handle: u64,
        words: &mut dyn FnMut() -> CellWords,
    );

    /// The slot-pinned provider a provide cell's grant resolves to.
    #[link_name = "hirsel_rt_port_pinned"]
    pub safe fn pinned(provider: &Provider) -> Option<*const Provider>;

    /// Fill `out` from a virtual Random designated with `handle`. A withdrawn
    /// cell fails as an exhausted tape does.
    /// # Safety
    /// `provider` is a run-pinned virtual Random cell.
    #[link_name = "hirsel_rt_port_fill_random"]
    pub fn fill_virtual(provider: &Provider, handle: u64, out: &mut [u8]) -> Result<(), ()>;
}

/// Every served Net starts with the same immutable rules. Datagrams and UDP
/// rules caches may still name this view after the port that issued it ends.
pub(crate) fn served_rules() -> u64 {
    struct Root(crate::net::RulesStorage);
    // SAFETY: RulesStorage owns both boxed allocations. Its view points into
    // the immutable rows and the process-wide root never moves or drops them.
    unsafe impl Sync for Root {}
    unsafe impl Send for Root {}
    static ROOT: std::sync::OnceLock<Root> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        use hirsel_core_net::{GrantRule, ResolveRule, TlsRule, UnixDirection, UnixRule};
        let tls = GrantRule::Tls(TlsRule::served());
        let resolve = GrantRule::Resolve(ResolveRule::served());
        let unix = UnixDirection::ALL
            .into_iter()
            .map(|dir| GrantRule::Unix(UnixRule::served(dir)));
        Root(crate::net::RulesStorage::new(
            GrantRule::served_addresses()
                .chain([tls, resolve])
                .chain(unix),
        ))
    })
    .0
    .handle()
}
