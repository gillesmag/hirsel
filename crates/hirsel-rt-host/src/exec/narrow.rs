#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::{
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    host_file,
    net::DENIED,
};
use hirsel_core_net::exec::{ArgToken, ExecRule, Form, Names};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome},
};

pub(crate) struct NarrowedGrant {
    _grant: Option<Box<super::Grant>>,
    payer: hirsel_rt_kernel::funding::Payer,
    charge: u64,
}

impl Drop for NarrowedGrant {
    fn drop(&mut self) {
        self.payer.refund(self.charge);
    }
}

// ArgToken's only dataful case is a Bytes carrier. The two empty cases
// use its first two reserved capacity words (MEM-13).
unsafe fn form(list: &Buffer) -> Option<Form> {
    let mut tokens = Vec::with_capacity(list.len);
    for i in 0..list.len {
        // SAFETY: the List[ArgToken] carrier pins every element. For a unit case
        // only its discriminant word is initialized.
        unsafe {
            let token = list.data.cast::<Buffer>().add(i);
            let tag = (&raw const (*token).capacity).read();
            tokens.push(match tag as u64 {
                CONST_ANY => ArgToken::Any,
                CONST_REST => ArgToken::Rest,
                _ => ArgToken::Lit(crate::tls::bytes(&*token).to_vec()),
            });
        }
    }
    Form::new(tokens)
}

const CONST_ANY: u64 = 1 << 63;
const CONST_REST: u64 = CONST_ANY + 1;

/// # Safety
/// Context belongs to this run. Exec is a live designation, and case, name
/// and argument come from a checked ExecRule whose carriers stay pinned here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_exec_narrow(
    context: *mut Context,
    exec: u64,
    case: u32,
    name: *const Buffer,
    argument: *const Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Ok(name) = std::str::from_utf8(crate::tls::bytes(&*name)) else {
            return DENIED;
        };
        let parse = || Names::parse(std::str::from_utf8(crate::tls::bytes(&*argument)).ok()?);
        let rule = match case {
            0 => Names::parse(name).map(ExecRule::Programs),
            1 => form(&*argument).map(|form| ExecRule::Form(name.to_owned(), form)),
            2 => parse().map(|keys| ExecRule::EnvKeys(name.to_owned(), keys)),
            3 => parse().map(|labels| ExecRule::Dirs(name.to_owned(), labels)),
            4 => Some(ExecRule::NoTerminal(name.to_owned())),
            _ => return crate::provider::bounds(context, site),
        };
        let Some(rule) = rule else { return DENIED };
        let provider = *hirsel_core_capability_provider(context, exec);
        let key = hirsel_core_capability_handle(context, exec);
        if !crate::port::grant_live(&provider, key) {
            return crate::provider::withdrawn(context, site);
        }
        #[cfg(feature = "record")]
        let taped = hirsel_rt_kernel::recording::owns(&provider);
        #[cfg(feature = "record")]
        let (parent, rules) = if taped {
            let parent = hirsel_rt_kernel::recording::source(&provider, key)
                .map(|(_, handle)| super::Grant::from_handle(handle));
            let Some(rules) = crate::recording::exec_rules(&provider, key) else {
                return DENIED;
            };
            (parent, rules.narrow(&rule))
        } else {
            let parent = super::Grant::from_handle(key);
            (Some(parent), parent.rules().narrow(&rule))
        };
        #[cfg(not(feature = "record"))]
        let (parent, rules) = {
            let parent = super::Grant::from_handle(key);
            (Some(parent), parent.rules().narrow(&rule))
        };
        let Some(rules) = rules else { return DENIED };
        let charge = rules.charge();
        let payer = (*context).current.payer();
        if let Err(capacity) = payer.admit_run_owned(charge) {
            return Outcome {
                value: capacity.requested,
                error: IoError { tag: 2, code: 0 },
                written: capacity.available,
                status: 0,
                kind: 0,
            };
        }
        #[expect(clippy::unwrap_used, reason = "admit_run_owned refuses a None charge")]
        let charge = charge.unwrap();
        let grant = parent.map(|parent| Box::new(parent.with_rules(rules.clone())));
        let handle = grant
            .as_deref()
            .map(|grant| std::ptr::from_ref(grant) as u64);
        #[cfg(feature = "record")]
        let handle = if taped {
            crate::recording::narrow_exec(&provider, key, handle, rules)
        } else {
            #[expect(clippy::unwrap_used, reason = "an untaped grant has its parent")]
            let handle = handle.unwrap();
            handle
        };
        #[cfg(not(feature = "record"))]
        #[expect(clippy::unwrap_used, reason = "an untaped grant has its parent")]
        let handle = handle.unwrap();
        let registry = &(*host_file::files(context)).registry;
        registry.run_grants().exec_grants.push(NarrowedGrant {
            _grant: grant,
            payer,
            charge,
        });
        if !crate::port::grant_child(&provider, key, handle) {
            return crate::provider::withdrawn(context, site);
        }
        Outcome {
            value: registry.grant(provider, handle),
            error: IoError::OK,
            written: 0,
            status: 0,
            kind: 0,
        }
    }
}
