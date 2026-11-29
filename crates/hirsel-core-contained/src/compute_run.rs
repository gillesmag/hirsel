//! Runner for the freestanding framed compute ABI.
use crate::wasmtime::{Instance, Memory, Module, Store, Trap, TypedFunc};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug)]
pub enum Outcome {
    Returned(Vec<u8>),
    Refused(Cause),
    Failed(Vec<Cause>),
    WireLimit,
    HostMemory,
    EngineTrap(Trap),
}

#[derive(Debug)]
pub struct Cause {
    pub kind: u32,
    pub site: u32,
    pub a: u64,
    pub b: u64,
}

pub struct Guest {
    store: Store<()>,
    memory: Memory,
    base: usize,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
}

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
            base,
            begin: instance.get_typed_func(&mut store, "hc_begin")?,
            run: instance.get_typed_func(&mut store, "hc_run")?,
            detail: instance.get_typed_func(&mut store, "hc_detail")?,
            release: instance.get_typed_func(&mut store, "hc_release")?,
            store,
        })
    }

    fn span(&self, offset: u32, len: u32) -> Result<&[u8]> {
        let start = offset as usize;
        let end = start.checked_add(len as usize).ok_or("span overflow")?;
        self.memory
            .data(&self.store)
            .get(start..end)
            .ok_or_else(|| "invalid Wasm span".into())
    }

    fn control(&self) -> Result<[u32; 8]> {
        let words = self.span(self.base.try_into()?, 32)?;
        Ok(std::array::from_fn(|i| {
            u32::from_le_bytes(words[4 * i..4 * i + 4].try_into().unwrap())
        }))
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
            let [_, _, _, _, offset, 32, kind, site] = self.control()? else {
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

    pub fn invoke(
        &mut self,
        id: u32,
        data: &[u8],
        bytes: u64,
        steps: u64,
        [key_lo, key_hi]: [u64; 2],
    ) -> Result<Outcome> {
        match self.begin.call(
            &mut self.store,
            (id, data.len().try_into()?, bytes, steps, key_lo, key_hi),
        )? {
            0 => (),
            3 => return self.host_memory(),
            5 => return Ok(Outcome::WireLimit),
            other => return Err(format!("unexpected begin status {other}").into()),
        }
        let [1, 1, offset, size, 0, 0, 0, 0] = self.control()? else {
            return Err("invalid staged control record".into());
        };
        if size as usize != data.len() {
            return Err("staged size differs from input".into());
        }
        self.memory.write(&mut self.store, offset as usize, data)?;
        let outcome = match self.run.call(&mut self.store, ()) {
            Ok(0) => {
                let [1, 2, 0, 0, at, n, 0, 0] = self.control()? else {
                    return Err("invalid returned control record".into());
                };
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
            Ok(3) => return self.host_memory(),
            Ok(5) => Outcome::WireLimit,
            Ok(other) => return Err(format!("unexpected call status {other}").into()),
            Err(error) => match error.downcast::<Trap>() {
                Ok(trap) => return Ok(Outcome::EngineTrap(trap)),
                Err(error) => return Err(error.into()),
            },
        };
        if self.release.call(&mut self.store, ())? != 0
            || self.control()? != [1, 0, 0, 0, 0, 0, 0, 0]
        {
            return Err("compute invocation did not release".into());
        }
        Ok(outcome)
    }

    fn host_memory(&self) -> Result<Outcome> {
        if self.control()? != [1, 4, 0, 0, 0, 0, 32, 0] {
            return Err("invalid retired control record".into());
        }
        Ok(Outcome::HostMemory)
    }
}
