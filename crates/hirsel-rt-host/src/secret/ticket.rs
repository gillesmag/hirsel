//! TLS ticket operations expose a ciphertext or authenticated metadata. Secret
//! outputs are designations, including when a recording supplies the delivery.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{
    key::{KEY_DENIED, KEY_INVALID, key_capacity, key_error},
    *,
};
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::tls_ticket;

enum Operation<'a> {
    Mint(u64),
    Seal {
        key: &'a Secret,
        psk: &'a Secret,
        size: usize,
        scope: &'a [u8],
        metadata: &'a [u8],
    },
    Open {
        key: &'a Secret,
        ticket: &'a [u8],
        size: usize,
        scope: &'a [u8],
    },
}

impl Operation<'_> {
    fn live(&self, out: &mut Buffer, child: &mut Option<Arc<SecretBytes>>) -> Outcome {
        // Only a replaying unit holds a Secret without bytes, and its tape
        // answers in place of this sink.
        fn bytes(s: &Secret) -> Option<&[u8]> {
            s.bytes.as_deref().map(|bytes| bytes.as_slice())
        }
        match *self {
            Self::Mint(_) => {
                *child = Some(Arc::new(SecretBytes::new(tls_ticket::mint())));
            }
            Self::Seal {
                key,
                psk,
                size,
                scope,
                metadata,
            } => {
                let (Some(key), Some(psk)) = (bytes(key), bytes(psk)) else {
                    return key_error(KEY_INVALID);
                };
                if psk.len() != size {
                    return key_error(KEY_INVALID);
                }
                let Some(wire) = tls_ticket::seal(key, size as u8, scope, psk, metadata) else {
                    return key_error(KEY_INVALID);
                };
                unsafe { super::sign_generation::append_public(out, &wire) };
                return Outcome {
                    value: wire.len() as u64,
                    ..Outcome::default()
                };
            }
            Self::Open {
                key,
                ticket,
                size,
                scope,
            } => {
                let Some(key) = bytes(key) else {
                    return key_error(KEY_INVALID);
                };
                if key.len() != 32 {
                    return key_error(KEY_INVALID);
                }
                let Some(body) = tls_ticket::open(key, size as u8, scope, ticket) else {
                    return key_error(super::key::KEY_TAMPERED);
                };
                let (psk, metadata) = body.split_at(size);
                *child = Some(Arc::new(SecretBytes::new(Zeroizing::new(psk.to_vec()))));
                if !metadata.is_empty() {
                    unsafe { super::sign_generation::append_public(out, metadata) };
                }
            }
        }
        Outcome::default()
    }

    #[cfg(feature = "record")]
    fn arguments(&self, spare: usize) -> (u8, hirsel_tape_format::Args) {
        let mut origins = Vec::new();
        let mut designate = |s: &Secret| {
            s.origin.put(&mut origins);
            let text = s.policy.text();
            hirsel_tape_format::put_varint(&mut origins, text.len() as u64);
            origins.extend_from_slice(text.as_bytes());
        };
        let (mode, first, second): (_, &[u8], &[u8]) = match *self {
            Self::Mint(id) => {
                origins.extend_from_slice(&id.to_le_bytes());
                (26, &[], &[])
            }
            Self::Seal {
                key,
                psk,
                scope,
                metadata,
                ..
            } => {
                designate(key);
                designate(psk);
                (27, scope, metadata)
            }
            Self::Open {
                key, ticket, scope, ..
            } => {
                designate(key);
                (28, scope, ticket)
            }
        };
        (
            mode,
            capture::arguments(mode, spare as u64, &[&origins, first, second]),
        )
    }

    unsafe fn issue(
        self,
        context: *mut Context,
        output: &mut Buffer,
        len: usize,
        site: u64,
        child: Option<(SecretPolicy, usize)>,
    ) -> Outcome {
        let spare = output.capacity - output.len;
        if spare < len {
            return key_capacity(len, spare);
        }
        let charge = if let Some((policy, size)) = child {
            match admit(unsafe { (*context).current.payer() }, 0, size as u64) {
                Ok(charge) => Some((policy, charge)),
                Err(error) => return key_capacity(error.value as usize, error.written as usize),
            }
        } else {
            None
        };
        let mut secret = None;
        #[cfg(feature = "record")]
        let answer = {
            let (mode, args) = self.arguments(spare);
            let delivery = match self {
                Self::Mint(_) => capture::Delivery::Child { refusals: &[] },
                _ => capture::Delivery::Ticket {
                    bytes: len,
                    open: matches!(self, Self::Open { .. }),
                },
            };
            unsafe {
                capture::issue(
                    context,
                    mode,
                    args,
                    delivery,
                    output,
                    |out| self.live(out, &mut secret),
                    site,
                )
            }
        };
        #[cfg(not(feature = "record"))]
        let answer = {
            let _ = site;
            self.live(output, &mut secret)
        };
        if answer.status != 0 || answer.error != IoError::OK {
            return answer;
        }
        match charge {
            Some((policy, charge)) => unsafe {
                store_sealed(
                    context,
                    policy,
                    secret,
                    charge,
                    Some(Origin::here(Made::Derived {
                        ordinal: answer.value,
                        opaque: true,
                    })),
                )
            },
            None => answer,
        }
    }
}

pub(crate) fn authorized(key: &Secret) -> bool {
    key.origin.opaque() && key.policy.uses() == SecretUse::TLS_TICKET
}

pub(super) fn fleet_kek(origin: &Origin, policy: &SecretPolicy) -> bool {
    matches!(origin.made, Made::Granted(_))
        && policy.uses() == SecretUse::WRAP
        && policy.send().is_empty()
        && policy.client().is_empty()
}

/// # Safety
/// The caller supplies its live host Random designation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_ticket_key(
    context: *mut Context,
    random: u64,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let provider = &*crate::entry::hirsel_core_capability_provider(context, random);
        if hirsel_rt_kernel::cell::owns(provider) {
            return key_error(KEY_DENIED);
        }
        #[cfg(feature = "record")]
        let random = if hirsel_rt_kernel::recording::owns(provider) {
            (hirsel_core_capability_handle(context, random) as u32) as u64
        } else {
            random
        };
        #[expect(
            clippy::unwrap_used,
            reason = "\"tls_ticket\" is a fixed policy that parses"
        )]
        let policy = SecretPolicy::parse("tls_ticket").unwrap();
        Operation::Mint(random).issue(
            context,
            &mut crate::net::empty_buffer(),
            0,
            site,
            Some((policy, 32)),
        )
    }
}

/// # Safety
/// The caller pins both designations, both input carriers and the disjoint output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_ticket_seal(
    context: *mut Context,
    key: u64,
    psk: u64,
    scope: *const Buffer,
    metadata: *const Buffer,
    out: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        let psk = resolve(context, psk);
        if !authorized(&key) {
            return key_error(KEY_DENIED);
        }
        if !psk.origin.opaque() {
            return key_error(KEY_DENIED);
        }
        let Some(size) = tls_ticket::psk_size(&psk.policy) else {
            return key_error(KEY_DENIED);
        };
        let (scope, metadata) = (crate::tls::bytes(&*scope), crate::tls::bytes(&*metadata));
        let len = tls_ticket::OVERHEAD + size + metadata.len();
        if !hirsel_rt_kernel::steps::take_work(
            context,
            table::AEAD,
            &[scope.len() as u64, len as u64],
            site,
        ) {
            return Outcome::CANCELLED;
        }
        Operation::Seal {
            key: &key,
            psk: &psk,
            size,
            scope,
            metadata,
        }
        .issue(context, &mut *out, len, site, None)
    }
}

/// # Safety
/// The caller pins the designation, both input carriers and the disjoint metadata output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_ticket_open(
    context: *mut Context,
    key: u64,
    ticket: *const Buffer,
    scope: *const Buffer,
    metadata: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let key = resolve(context, key);
        if !authorized(&key) {
            return key_error(KEY_DENIED);
        }
        let (ticket, scope) = (crate::tls::bytes(&*ticket), crate::tls::bytes(&*scope));
        if !hirsel_rt_kernel::steps::take_work(
            context,
            table::AEAD,
            &[scope.len() as u64, ticket.len() as u64],
            site,
        ) {
            return Outcome::CANCELLED;
        }
        let Some(((size, len), policy)) = tls_ticket::parts(ticket)
            .and_then(|(size, len)| Some(((size, len), tls_ticket::psk_policy(size)?)))
        else {
            return key_error(super::key::KEY_TAMPERED);
        };
        Operation::Open {
            key: &key,
            ticket,
            size,
            scope,
        }
        .issue(context, &mut *metadata, len, site, Some((policy, size)))
    }
}
