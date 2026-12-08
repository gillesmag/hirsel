//! Runner for the freestanding framed compute ABI v2.
use crate::wasmtime::{Instance, Memory, Module, Store, Trap, TypedFunc};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug)]
pub enum Outcome {
    Returned(Vec<u8>),
    Refused(Cause),
    Failed(Vec<Cause>),
    WireLimit,
    /// The byte budget is below the bytes the machine holds; nothing ran.
    Held(u64),
    HostMemory,
    /// An address formed through a null pointer stopped the run (FAIL-15).
    Null,
    EngineTrap(Trap),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cause {
    pub kind: u32,
    pub site: u32,
    pub a: u64,
    pub b: u64,
}

pub struct Guest {
    store: Store<()>,
    memory: Memory,
    retired: bool,
    base: usize,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
    close: TypedFunc<(), u32>,
}

/// Phase codes of the control record.
pub const IDLE: u32 = 0;
pub const RETIRED: u32 = 4;
pub const HELD: u32 = 5;

impl Guest {
    pub fn new(module: &Module) -> Result<Self> {
        let mut store = Store::new(module.engine(), ());
        let instance = Instance::new(&mut store, module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("missing memory")?;
        let base = instance
            .get_typed_func::<(), u32>(&mut store, "hc_control")?
            .call(&mut store, ())? as usize;
        Ok(Self {
            memory,
            retired: false,
            base,
            begin: instance.get_typed_func(&mut store, "hc_begin")?,
            run: instance.get_typed_func(&mut store, "hc_run")?,
            detail: instance.get_typed_func(&mut store, "hc_detail")?,
            release: instance.get_typed_func(&mut store, "hc_release")?,
            close: instance.get_typed_func(&mut store, "hc_close")?,
            store,
        })
    }

    fn retire(&mut self) {
        if !self.retired {
            self.retired = true;
            self.memory.data_mut(&mut self.store).fill(0);
        }
    }

    fn span(&self, offset: u32, len: u32) -> Result<&[u8]> {
        let start = offset as usize;
        let end = start.checked_add(len as usize).ok_or("span overflow")?;
        self.memory
            .data(&self.store)
            .get(start..end)
            .ok_or_else(|| "invalid Wasm span".into())
    }

    fn control(&self) -> Result<[u32; 10]> {
        let words = self.span(self.base.try_into()?, 40)?;
        Ok(std::array::from_fn(|i| {
            u32::from_le_bytes(words[4 * i..4 * i + 4].try_into().unwrap())
        }))
    }

    /// The phase the instance rests in and the bytes its state holds.
    pub fn rest(&self) -> Result<(u32, u64)> {
        if self.retired {
            return Ok((RETIRED, 0));
        }
        let [2, phase, 0, 0, 0, 0, kind, 0, low, high] = self.control()? else {
            return Err("invalid control record at rest".into());
        };
        let held = u64::from(high) << 32 | u64::from(low);
        match (phase, kind) {
            (IDLE, 0) | (RETIRED, 0 | 32 | 33) if held == 0 => Ok((phase, 0)),
            (HELD, 0) => Ok((phase, held)),
            _ => Err("invalid control record at rest".into()),
        }
    }

    /// Discard the state of a held machine.
    pub fn close(&mut self) -> Result<()> {
        if self.rest()?.0 != HELD {
            return Err("compute machine is not held".into());
        }
        let status = self.close.call(&mut self.store, ());
        match status {
            Ok(0) if matches!(self.rest(), Ok((IDLE, 0))) => Ok(()),
            Ok(_) => {
                self.retire();
                Err("compute machine did not close".into())
            }
            Err(error) => {
                self.retire();
                Err(error.into())
            }
        }
    }

    fn causes(&mut self, refused: bool) -> Result<Vec<Cause>> {
        let mut causes = Vec::new();
        loop {
            match self
                .detail
                .call(&mut self.store, causes.len().try_into()?)?
            {
                6 => return Ok(causes),
                0 => (),
                other => return Err(format!("unexpected detail status {other}").into()),
            }
            let [_, _, _, _, offset, 32, kind, site, _, _] = self.control()? else {
                return Err("invalid diagnostic record size".into());
            };
            let record = self.span(offset, 32)?;
            let a = u64::from_le_bytes(record[8..16].try_into()?);
            let b = u64::from_le_bytes(record[16..24].try_into()?);
            if !(if refused { 16..=23 } else { 1..=9 }).contains(&kind) {
                return Err(format!("unexpected detail kind {kind}").into());
            }
            causes.push(Cause { kind, site, a, b });
        }
    }

    /// Run one entry from rest and release it. An open reads `key`; a begin on
    /// a held machine sends zero, because the state keeps the key it opened with.
    pub fn invoke(
        &mut self,
        id: u32,
        data: &[u8],
        bytes: u64,
        steps: u64,
        key: [u64; 2],
    ) -> Result<Outcome> {
        if self.rest()?.0 == RETIRED {
            return Err("compute machine is retired".into());
        }
        let outcome = self.run_invocation(id, data, bytes, steps, key);
        if matches!(outcome, Err(_) | Ok(Outcome::EngineTrap(_))) {
            // A trap can interrupt guest cleanup. Retirement needs no guest fuel.
            self.retire();
        }
        outcome
    }

    fn run_invocation(
        &mut self,
        id: u32,
        data: &[u8],
        bytes: u64,
        steps: u64,
        key: [u64; 2],
    ) -> Result<Outcome> {
        let (phase, held) = self.rest()?;
        let [key_lo, key_hi] = if phase == HELD { [0; 2] } else { key };
        let rest = [held as u32, (held >> 32) as u32];
        match self.begin.call(
            &mut self.store,
            (id, data.len().try_into()?, bytes, steps, key_lo, key_hi),
        )? {
            0 => (),
            3 => return self.run_stop(),
            4 if phase == HELD && held > bytes && self.rest()? == (phase, held) => {
                return Ok(Outcome::Held(held));
            }
            5 => return Ok(Outcome::WireLimit),
            other => return Err(format!("unexpected begin status {other}").into()),
        }
        let [2, 1, offset, size, 0, 0, 0, 0, low, high] = self.control()? else {
            return Err("invalid staged control record".into());
        };
        if size as usize != data.len() || [low, high] != rest {
            return Err("staged size differs from input".into());
        }
        self.memory.write(&mut self.store, offset as usize, data)?;
        let outcome = match self.run.call(&mut self.store, ()) {
            Ok(0) => {
                let [2, 2, 0, 0, at, n, 0, 0, low, high] = self.control()? else {
                    return Err("invalid returned control record".into());
                };
                if [low, high] != rest {
                    return Err("held bytes changed before release".into());
                }
                Outcome::Returned(self.span(at, n)?.to_vec())
            }
            Ok(1) => {
                let [error] = self
                    .causes(true)?
                    .try_into()
                    .map_err(|_| "expected one codec refusal")?;
                Outcome::Refused(error)
            }
            Ok(2) => Outcome::Failed(self.causes(false)?),
            Ok(3) => return self.run_stop(),
            Ok(5) => Outcome::WireLimit,
            Ok(other) => return Err(format!("unexpected call status {other}").into()),
            Err(error) => match error.downcast::<Trap>() {
                Ok(trap) => return Ok(Outcome::EngineTrap(trap)),
                Err(error) => return Err(error.into()),
            },
        };
        if self.release.call(&mut self.store, ())? != 0 {
            return Err("compute invocation did not release".into());
        }
        self.rest()?;
        Ok(outcome)
    }

    /// A run stop retires the invocation and names itself in word 6.
    fn run_stop(&self) -> Result<Outcome> {
        match self.control()? {
            [2, 4, 0, 0, 0, 0, 32, 0, 0, 0] => Ok(Outcome::HostMemory),
            [2, 4, 0, 0, 0, 0, 33, 0, 0, 0] => Ok(Outcome::Null),
            _ => Err("invalid retired control record".into()),
        }
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        if matches!(self.rest(), Ok((HELD, _))) {
            let _ = self.close();
        }
    }
}
