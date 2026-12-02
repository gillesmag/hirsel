use hirsel_core_contained::wasmtime::{Engine, Instance, Memory, Module, Store, TypedFunc};
use std::error::Error;

pub(super) struct Raw {
    store: Store<()>,
    memory: Memory,
    call: TypedFunc<(u32, u64, u64, u64, u64), u32>,
    base: usize,
}
impl Raw {
    pub(super) fn new(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        Self::with_engine(bytes, &Engine::default())
    }

    pub(super) fn with_engine(bytes: &[u8], engine: &Engine) -> Result<Self, Box<dyn Error>> {
        let mut store = Store::new(engine, ());
        if store.get_fuel().is_ok() {
            store.set_fuel(u64::MAX)?;
        }
        let module = Module::new(store.engine(), bytes)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let base = instance
            .get_global(&mut store, "raw_words")
            .unwrap()
            .get(&mut store)
            .i32()
            .unwrap() as usize;
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        let call = instance.get_typed_func(&mut store, "raw_call")?;
        Ok(Self {
            store,
            memory,
            call,
            base,
        })
    }
    pub(super) fn invoke(
        &mut self,
        id: usize,
        args: &[u64],
        bytes: u64,
        steps: u64,
    ) -> Result<(u32, u64), Box<dyn Error>> {
        for (i, arg) in args.iter().enumerate() {
            self.memory
                .write(&mut self.store, self.base + i * 8, &arg.to_le_bytes())?;
        }
        let status = self
            .call
            .call(&mut self.store, (id as u32, bytes, steps, 0, 0))?;
        Ok((status, self.word(0)?))
    }
    pub(super) fn fuel(&self) -> Result<u64, Box<dyn Error>> {
        Ok(self.store.get_fuel()?)
    }

    pub(super) fn word(&self, i: usize) -> Result<u64, Box<dyn Error>> {
        let mut word = [0; 8];
        self.memory
            .read(&self.store, self.base + i * 8, &mut word)?;
        Ok(u64::from_le_bytes(word))
    }

    pub(super) fn site_path(&self, word: u64) -> Result<&str, Box<dyn Error>> {
        let bytes = &self.memory.data(&self.store)[(word >> 32) as usize..];
        Ok(std::ffi::CStr::from_bytes_until_nul(bytes)?.to_str()?)
    }

    pub(super) fn cause_sites(&self, expected: &[u64]) -> Result<Vec<u64>, Box<dyn Error>> {
        let mut cell = self.word(4)? as usize;
        let mut sites = Vec::new();
        for kind in expected {
            assert_ne!(cell, 0);
            let mut bytes = [0u8; 36];
            self.memory.read(&self.store, cell, &mut bytes)?;
            assert_eq!(
                u64::from_le_bytes(bytes[16..24].try_into()?),
                (1u64 << 63) + kind
            );
            let site = u64::from_le_bytes(bytes[24..32].try_into()?);
            assert_ne!(site, 0);
            sites.push(site);
            cell = u32::from_le_bytes(bytes[32..36].try_into()?) as usize;
        }
        assert_eq!(cell, 0);
        Ok(sites)
    }
}
