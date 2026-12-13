use super::{Bridge, Error, Op, Outcome, ZERO_AT, is_segment};
use std::{ffi::c_void, slice};

pub(super) struct Eio {
    phase: u64,
    ordinal: u64,
    op: String,
    role: String,
    reached: Option<bool>,
}

pub(super) const PHASES: [&str; 4] = ["init", "write", "read", "reopen"];

fn role(name: &str) -> String {
    name.chars().filter(|c| !c.is_ascii_digit()).collect()
}

fn fnv(mut hash: u64, text: &str) -> u64 {
    for byte in text.bytes().chain([b'\n']) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    hash
}

impl Bridge {
    pub(super) fn apply(&mut self, op: Op<'_>) -> bool {
        self.apply_to(op, None, None)
    }

    pub(super) fn apply_open_file(&mut self, inode: u64, name: &str, bytes: &[u8]) -> bool {
        // Retirement can unlink the name before the worker closes the file.
        let orphaned = (self.fs.inode(name) != Some(inode)).then_some(inode);
        self.apply_to(Op::Write(name, bytes), orphaned, None)
    }

    pub(super) fn apply_file_barrier(
        &mut self,
        inode: u64,
        name: &str,
        range: Option<std::ops::Range<usize>>,
    ) -> bool {
        self.apply_to(Op::Sync(name), Some(inode), range)
    }

    fn apply_to(
        &mut self,
        op: Op<'_>,
        inode: Option<u64>,
        range: Option<std::ops::Range<usize>>,
    ) -> bool {
        assert!(
            self.read_only.is_none()
                || matches!(op, Op::Sync(name) if is_segment(name))
                || matches!(op, Op::SyncDir),
            "read-only open issued {op:?}"
        );
        if !self.reach(&op) {
            return false;
        }
        if self.phase == 1 && self.trace_cuts {
            if let Op::Append(name, _) = &op
                && is_segment(name)
                && self.fs.has_sector_writes(name)
            {
                let at = self.fs.read(name).unwrap().len();
                eprintln!("w2-append {} {name} {at}", self.events + 1);
            }
        }
        match (inode, &op) {
            (Some(inode), Op::Write(_, bytes)) => self.fs.write_inode(inode, bytes.to_vec()),
            (Some(inode), Op::Sync(_)) => match range {
                Some(range) => self.fs.sync_range(inode, range),
                None => self.fs.sync_inode(inode),
            },
            _ => self.fs.issue(&op),
        }
        if self.phase == 1 {
            self.events += 1;
        }
        true
    }

    fn step(&self, op: &Op<'_>) -> String {
        let kind = match op {
            Op::Create(_) => "create",
            Op::Write(name, bytes) => {
                let old = self.fs.read(name).unwrap_or(&[]);
                let differs = old.iter().zip(*bytes).any(|(old, new)| old != new);
                if name.ends_with(".end") && differs && bytes.len() % 512 != 0 {
                    "straddle"
                } else if differs {
                    "overwrite"
                } else {
                    "write"
                }
            }
            Op::Append(name, _) if is_segment(name) && self.fs.read(name).unwrap().len() == 72 => {
                "first-append"
            }
            Op::Append(name, _) if is_segment(name) => "later-append",
            Op::Append(..) => "append",
            Op::Sync(_) => "sync",
            Op::Rename(..) => "rename",
            Op::Remove(_) => "unlink",
            Op::SyncDir => "sync-dir",
        };
        let role = match op {
            Op::Create(name)
            | Op::Write(name, _)
            | Op::Append(name, _)
            | Op::Sync(name)
            | Op::Remove(name) => role(name),
            Op::Rename(from, to) => format!("{}>{}", role(from), role(to)),
            Op::SyncDir => "dir".to_owned(),
        };
        format!("{kind} {role}")
    }

    pub(super) fn reach(&mut self, op: &Op<'_>) -> bool {
        let step = (self.phase == 1 && !self.crashed).then(|| self.step(op));
        if self.phase == 1 && self.events == self.cut && !self.crashed {
            self.crashed = true;
            let receipt = format!(
                "{} {} {:016x}",
                self.events + 1,
                step.as_ref().unwrap(),
                self.prefix
            );
            eprintln!("w2-receipt {receipt}");
            self.receipt = Some(receipt);
        }
        if self.crashed {
            return false;
        }
        if let Some(step) = &step {
            if self.trace_cuts {
                eprintln!("w2-cut {} {step} {:016x}", self.events + 1, self.prefix);
            }
            self.prefix = fnv(self.prefix, step);
        }
        true
    }

    pub(super) fn eligible(&mut self, op: u8, handle: u64, path: &[u8]) -> Option<Outcome> {
        let text = |bytes: &[u8]| {
            std::str::from_utf8(bytes)
                .expect("Hirsel String path")
                .to_owned()
        };
        let (name, role) = match op {
            0 => ("open", role(&text(path))),
            1 | 37 => ("read", role(&self.files[&handle].name)),
            2 | 38 => ("write", role(&self.files[&handle].name)),
            3 => ("close", role(&self.files.get(&handle)?.name)),
            4 | super::TRY_LOCK_SHARED => ("lock", role(&self.files[&handle].name)),
            5 => ("unlock", role(&self.files[&handle].name)),
            46 => ("stat", role(&text(path))),
            47 => ("stat", role(&self.files[&handle].name)),
            16 => ("sync", role(&self.files[&handle].name)),
            ZERO_AT => ("zero", role(&self.files[&handle].name)),
            8 => ("remove", role(&text(path))),
            14 => {
                let split = path.iter().position(|&b| b == 0).expect("rename delimiter");
                let from = role(&text(&path[..split]));
                (
                    "rename",
                    format!("{from}>{}", role(&text(&path[split + 1..]))),
                )
            }
            17 => ("sync-dir", "dir".to_owned()),
            _ => return None,
        };
        self.calls += 1;
        let phase = PHASES[self.phase as usize];
        if self.trace_cuts {
            eprintln!("w2-call {phase} {} {name} {role}", self.calls);
        }
        let eio = self.eio.as_mut()?;
        if eio.phase != self.phase || eio.ordinal != self.calls {
            return None;
        }
        let matched = eio.op == name && eio.role == role;
        eio.reached = Some(matched);
        if !matched {
            eprintln!("w2-eio {phase} {} reached {name} {role}", self.calls);
            return None;
        }
        eprintln!("w2-eio-receipt {phase} {} {name} {role}", self.calls);
        Some(Outcome {
            error: Error { tag: 5, code: 5 },
            ..Outcome::default()
        })
    }
}

/// # Safety
/// `p` is live and quiescent before the first run; `spec` points to `len`
/// readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn store_crash_eio(p: *mut c_void, spec: *const u8, len: usize) -> u8 {
    // SAFETY: the wrapper passes its own argument buffer before any run.
    let (bridge, spec) = unsafe { (&mut *p.cast::<Bridge>(), slice::from_raw_parts(spec, len)) };
    let Ok(spec) = std::str::from_utf8(spec) else {
        return 0;
    };
    let mut fields = spec.splitn(4, ':');
    let (Some(phase), Some(ordinal), Some(op), Some(role)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return 0;
    };
    let (Some(phase), Ok(ordinal)) = (
        PHASES.iter().position(|&name| name == phase),
        ordinal.parse(),
    ) else {
        return 0;
    };
    bridge.eio = Some(Eio {
        phase: phase as u64,
        ordinal,
        op: op.to_owned(),
        role: role.to_owned(),
        reached: None,
    });
    1
}

/// # Safety
/// `p` is live and quiescent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn store_crash_eio_reached(p: *const c_void) -> u8 {
    // SAFETY: the wrapper reads between synchronous runs.
    match unsafe { &*p.cast::<Bridge>() }
        .eio
        .as_ref()
        .and_then(|eio| eio.reached)
    {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}

/// # Safety
/// `p` is live and quiescent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn store_crash_intercepted(p: *const c_void) -> u8 {
    // SAFETY: the wrapper reads between synchronous runs.
    u8::from(unsafe { &*p.cast::<Bridge>() }.receipt.is_some())
}
