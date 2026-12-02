//! RFC 8446 section 7.1 PSK transitions. Every output is a full digest.
use super::{DigestSecret, Tls13Labels, TlsHash};
use ring::digest;
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum PskStep {
    Early,
    ExternalBinder,
    ResumptionBinder,
    Finished,
    Ticket,
    EarlyTraffic,
}

impl PskStep {
    pub fn new(tag: u64, hash: TlsHash, context: &[u8]) -> Option<Self> {
        Some(match tag {
            0 if context.is_empty() => Self::Early,
            1 if context.is_empty() => Self::ExternalBinder,
            2 if context.is_empty() => Self::ResumptionBinder,
            3 if context.is_empty() => Self::Finished,
            4 if context.len() <= u8::MAX.into() => Self::Ticket,
            5 if context.len() == hash.output_len() => Self::EarlyTraffic,
            _ => return None,
        })
    }

    pub(crate) fn child(
        self,
        hash: TlsHash,
        parent: &crate::SecretPolicy,
        uses: &str,
    ) -> Option<crate::SecretPolicy> {
        use crate::{SecretPolicy, SecretUse};
        let (psk, psk_use) = match hash {
            TlsHash::Sha256 => ("tls_psk(sha256)", SecretUse::TLS_PSK_SHA256),
            TlsHash::Sha384 => ("tls_psk(sha384)", SecretUse::TLS_PSK_SHA384),
        };
        let (required, child) = match self {
            Self::Early => (psk_use, "kdf"),
            Self::ExternalBinder | Self::ResumptionBinder => (SecretUse::KDF, "kdf"),
            Self::Finished => (SecretUse::KDF, "mac"),
            Self::Ticket => (SecretUse::KDF, psk),
            Self::EarlyTraffic
                if matches!(
                    uses,
                    "quic_early_import(send)" | "quic_early_import(receive)"
                ) =>
            {
                (SecretUse::KDF, uses)
            }
            Self::EarlyTraffic => return None,
        };
        if uses != child || !parent.uses().permits(required) {
            return None;
        }
        SecretPolicy::parse(child)
    }

    pub(crate) fn derive(
        self,
        hash: TlsHash,
        parent: &[u8],
        context: &[u8],
    ) -> Option<Zeroizing<Vec<u8>>> {
        if matches!(self, Self::Early) {
            return (!parent.is_empty()).then(|| {
                Zeroizing::new(DigestSecret::extract(hash, &[], parent).as_bytes().to_vec())
            });
        }
        if parent.len() != hash.output_len() {
            return None;
        }
        let empty;
        let (label, context): (&[u8], &[u8]) = match self {
            Self::ExternalBinder | Self::ResumptionBinder => {
                empty = digest::digest(hash.hmac().digest_algorithm(), &[]);
                (
                    if matches!(self, Self::ExternalBinder) {
                        b"ext binder"
                    } else {
                        b"res binder"
                    },
                    empty.as_ref(),
                )
            }
            Self::Finished => (b"finished", &[]),
            Self::Ticket => (b"resumption", context),
            Self::EarlyTraffic => (b"c e traffic", context),
            Self::Early => unreachable!(),
        };
        let mut out = Zeroizing::new(vec![0; hash.output_len()]);
        Tls13Labels::Tls.expand(hash, parent, label, context, &mut out);
        Some(out)
    }
}
