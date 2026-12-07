use hirsel_core_contained::wasmtime::{Engine, Instance, Memory, Module, Store, TypedFunc};
use std::error::Error;

const OK: u32 = 0;
const GUEST_FAILURE: u32 = 2;
const RUN_STOP: u32 = 3;
const END: u32 = 6;

/// One instance of a words-boundary module, driven through the compute ABI's
/// `hc_*` exports. A call reads as `(status, word 0)`: status 0 returned, 1
/// failed with word 0 its first cause's kind, 2 stopped.
pub(super) struct Raw {
    store: Store<()>,
    memory: Memory,
    control: u32,
    begin: TypedFunc<(u32, u32, u64, u64, u64, u64), u32>,
    run: TypedFunc<(), u32>,
    detail: TypedFunc<u32, u32>,
    release: TypedFunc<(), u32>,
    /// The last call's result words, or its first cause's kind, site, `a`
    /// and `b`.
    words: Vec<u64>,
    /// Each cause of the last failed call: its kind and site.
    causes: Vec<(u64, u64)>,
    /// A stop retires the instance.
    stopped: bool,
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
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        let control: TypedFunc<(), u32> = instance.get_typed_func(&mut store, "hc_control")?;
        let control = control.call(&mut store, ())?;
        Ok(Self {
            begin: instance.get_typed_func(&mut store, "hc_begin")?,
            run: instance.get_typed_func(&mut store, "hc_run")?,
            detail: instance.get_typed_func(&mut store, "hc_detail")?,
            release: instance.get_typed_func(&mut store, "hc_release")?,
            store,
            memory,
            control,
            words: Vec::new(),
            causes: Vec::new(),
            stopped: false,
        })
    }

    /// Word `i` of the control record.
    fn control(&self, i: u32) -> Result<u32, Box<dyn Error>> {
        let mut word = [0u8; 4];
        self.memory
            .read(&self.store, (self.control + 4 * i) as usize, &mut word)?;
        Ok(u32::from_le_bytes(word))
    }

    pub(super) fn u64_at(&self, at: u32) -> Result<u64, Box<dyn Error>> {
        let mut word = [0u8; 8];
        self.memory.read(&self.store, at as usize, &mut word)?;
        Ok(u64::from_le_bytes(word))
    }

    pub(super) fn invoke(
        &mut self,
        id: usize,
        args: &[u64],
        bytes: u64,
        steps: u64,
    ) -> Result<(u32, u64), Box<dyn Error>> {
        self.words.clear();
        self.causes.clear();
        if self.stopped {
            return Ok((2, 0));
        }
        let input: Vec<u8> = args.iter().flat_map(|a| a.to_le_bytes()).collect();
        let begun = self.begin.call(
            &mut self.store,
            (id as u32, input.len() as u32, bytes, steps, 0, 0),
        )?;
        match begun {
            OK => {}
            RUN_STOP => {
                self.stopped = true;
                return Ok((2, 0));
            }
            other => return Err(format!("hc_begin returned {other}").into()),
        }
        let at = self.control(2)?;
        self.memory.write(&mut self.store, at as usize, &input)?;
        let status = match self.run.call(&mut self.store, ())? {
            OK => {
                let (at, length) = (self.control(4)?, self.control(5)?);
                let mut bytes = vec![0u8; length as usize];
                self.memory.read(&self.store, at as usize, &mut bytes)?;
                self.words = bytes
                    .chunks(8)
                    .map(|w| {
                        let mut word = [0u8; 8];
                        word[..w.len()].copy_from_slice(w);
                        u64::from_le_bytes(word)
                    })
                    .collect();
                0
            }
            GUEST_FAILURE => {
                for i in 0.. {
                    match self.detail.call(&mut self.store, i)? {
                        OK => {
                            // `{kind, site: u32, a, b: u64, ...}`
                            let record = self.control(4)?;
                            let kind = u64::from(self.control(6)? - 1);
                            let site = u64::from(self.control(7)?);
                            if i == 0 {
                                self.words = vec![
                                    kind,
                                    site,
                                    self.u64_at(record + 8)?,
                                    self.u64_at(record + 16)?,
                                ];
                            }
                            self.causes.push((kind, site));
                        }
                        END => break,
                        other => return Err(format!("hc_detail returned {other}").into()),
                    }
                }
                1
            }
            RUN_STOP => {
                self.stopped = true;
                return Ok((2, 0));
            }
            other => return Err(format!("hc_run returned {other}").into()),
        };
        match self.release.call(&mut self.store, ())? {
            OK => Ok((status, self.word(0)?)),
            other => Err(format!("hc_release returned {other}").into()),
        }
    }

    pub(super) fn fuel(&self) -> Result<u64, Box<dyn Error>> {
        Ok(self.store.get_fuel()?)
    }

    /// Word `i` of the last call: a result word, or after a failure its first
    /// cause's kind, site, `a` and `b`.
    pub(super) fn word(&self, i: usize) -> Result<u64, Box<dyn Error>> {
        Ok(self.words.get(i).copied().unwrap_or(0))
    }

    /// The sites of the last failed call's causes, which have the `expected`
    /// kinds in order.
    pub(super) fn cause_sites(&self, expected: &[u64]) -> Result<Vec<u64>, Box<dyn Error>> {
        let kinds: Vec<u64> = self.causes.iter().map(|c| c.0).collect();
        assert_eq!(kinds, expected);
        let sites: Vec<u64> = self.causes.iter().map(|c| c.1).collect();
        assert!(sites.iter().all(|&s| s != 0));
        Ok(sites)
    }
}

/// Each site word's item path and source offset (W1.5: a site is its rank).
pub(super) struct Sites(std::collections::BTreeMap<u64, (String, u32)>);

impl Sites {
    pub(super) fn new(module: &hirsel_core_ir::Module) -> Self {
        Self(
            hirsel_llvm_lazy::core::compute::sites(module)
                .into_iter()
                .map(|((item, offset), word)| {
                    (word, (module.items[item as usize].to_string(), offset))
                })
                .collect(),
        )
    }

    pub(super) fn get(&self, word: u64) -> &(String, u32) {
        &self.0[&word]
    }
}
