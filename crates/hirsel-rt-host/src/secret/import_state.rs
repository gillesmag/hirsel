use super::*;
use crate::secret::import::ImportMark;

impl Secret {
    /// An import secret's bytes move into its spent mark, which every
    /// designation shares and the import zeroes (TLS-8, imports), so the
    /// secret itself holds none.
    pub fn new(
        origin: Origin,
        policy: SecretPolicy,
        bytes: Option<Arc<SecretBytes>>,
        seal: Option<Arc<ChargeCell>>,
    ) -> Self {
        let (bytes, import) = if policy.import().is_some() {
            #[expect(
                clippy::unreachable,
                reason = "unwrap refuses an import policy and every other maker passes fresh bytes, so no copy of an import secret survives"
            )]
            let owned = bytes.map(|bytes| {
                Arc::try_unwrap(bytes)
                    .unwrap_or_else(|_| unreachable!("an import secret is made from fresh bytes"))
                    .into_bytes()
            });
            (None, ImportMark::new(&policy, owned).map(Arc::new))
        } else {
            (bytes, None)
        };
        Self {
            granted_wrap_only: ticket::fleet_kek(&origin, &policy),
            origin,
            policy,
            bytes,
            seal,
            import,
        }
    }
}
