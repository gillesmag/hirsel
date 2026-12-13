use super::pure::{Embed, Pure, frame_prices, run_embedded};
use super::*;
use hirsel_core_layout::map_hash::PreparedKey;
use hirsel_data::image::Image;
use hirsel_data::validate::{Exit, Memory, Rules};
use hirsel_data::{Limits, ReadFault};
use std::rc::Rc;

const MAGIC: &str = "hirsel.rules.v1\n";
const ACTIVATIONS: usize = 64;
/// Fixed map hash key so map iteration order is deterministic across engines.
const MAP_KEY: [u8; 16] = [0; 16];
const CLEANUP_SLOT: u64 = 32;

pub fn encode_rules(rules: &[(FuncId, String)]) -> Vec<u8> {
    let mut out = String::from(MAGIC);
    out.push_str(&format!("{}\n", rules.len()));
    for (entry, text) in rules {
        out.push_str(&format!("{} {}\n", entry.0, text.len()));
        out.push_str(text);
    }
    out.into_bytes()
}

fn open_rules(bytes: &[u8]) -> Vec<Prepared> {
    fn line<'t>(rest: &mut &'t str) -> &'t str {
        let (head, tail) = rest.split_once('\n').expect("compiler rule image");
        *rest = tail;
        head
    }
    let text = std::str::from_utf8(bytes).expect("compiler rule image");
    let mut rest = text.strip_prefix(MAGIC).expect("compiler rule image");
    let count: usize = line(&mut rest).parse().expect("compiler rule image");
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (entry, len) = line(&mut rest)
            .split_once(' ')
            .expect("compiler rule image");
        let entry = FuncId(entry.parse().expect("compiler rule image"));
        let len: usize = len.parse().expect("compiler rule image");
        let (code, tail) = rest.split_at(len);
        rest = tail;
        let module = hirsel_core_ir::text::parse(code).expect("compiler rule image");
        let module = PureModule::owned(module);
        out.push(Prepared {
            prices: frame_prices(&module),
            module,
            entry,
        });
    }
    out
}

struct Prepared {
    module: PureModule<'static>,
    entry: FuncId,
    prices: Vec<Option<u64>>,
}

thread_local! {
    static OPENED: std::cell::RefCell<HashMap<Vec<u8>, Rc<[Prepared]>>> =
        Default::default();
}

pub struct Executor {
    rules: Rc<[Prepared]>,
    steps: u64,
    bytes: u64,
    pub spent: u64,
}

impl Executor {
    pub fn new(image: &[u8], limits: &Limits) -> Self {
        let rules = OPENED.with(|opened| {
            let mut opened = opened.borrow_mut();
            if let Some(rules) = opened.get(image) {
                return rules.clone();
            }
            if opened.len() >= 64 {
                opened.clear();
            }
            let rules: Rc<[Prepared]> = open_rules(image).into();
            opened.insert(image.to_vec(), rules.clone());
            rules
        });
        Self {
            rules,
            steps: limits.validation_steps,
            bytes: limits.validation_bytes,
            spent: 0,
        }
    }
}

struct Canonical;

impl hirsel_data::validate::Engine for Canonical {
    fn rules<'a>(&'a self, image: &[u8], limits: &Limits) -> Box<dyn Rules + 'a> {
        Box::new(Executor::new(image, limits))
    }
}

pub fn install() {
    hirsel_data::validate::install(&Canonical);
}

impl Rules for Executor {
    fn key(&self) -> PreparedKey {
        PreparedKey::new(&hirsel_core_layout::map_index::derive(&MAP_KEY).2)
    }

    fn run(
        &mut self,
        rule: usize,
        canonical: u64,
        value: Option<Image>,
        check: Image,
        read: &mut dyn FnMut(&dyn Memory, u64) -> Result<(), ReadFault>,
    ) -> Result<Exit, ReadFault> {
        let left = self.steps - self.spent;
        if canonical > left {
            self.spent = self.steps;
            return Ok(Exit::Steps);
        }
        if canonical > self.bytes {
            return Ok(Exit::Bytes);
        }
        let prepared = &self.rules[rule];
        let account = Account {
            prices: &prepared.prices,
            root: Limit::new(self.bytes - canonical, None, 0),
        };
        // Instructions and byte work meter separately; both are monotonic so checking their sum after catches exhaustion.
        let budget = left - canonical;
        let input = PureInput {
            activations: ACTIVATIONS,
            instructions: budget,
            steps: Some(budget.saturating_add(1)),
            map_hash_key: Some(MAP_KEY),
            unit_work: true,
            ..PureInput::default()
        };
        let mut embed = Invocation {
            account: &account,
            entry: prepared.entry,
            value,
            check: Some(check),
            sink: 0,
            read,
            fault: None,
        };
        let run = run_embedded(
            &prepared.module,
            prepared.entry,
            input,
            &account,
            &mut embed,
        );
        if let Some(fault) = embed.fault {
            return Err(fault);
        }
        let taken = run.instructions.saturating_add(run.steps.saturating_sub(1));
        if taken > budget {
            self.spent = self.steps;
            return Ok(Exit::Steps);
        }
        self.spent += canonical + taken;
        Ok(match run.outcome {
            Outcome::Returned(_) => Exit::Returned,
            Outcome::Stopped(PureStop::OutOfTime | PureStop::Instructions) => Exit::Steps,
            Outcome::Stopped(PureStop::Capacity) => Exit::Bytes,
            Outcome::Stopped(PureStop::Activations) => Exit::Activations,
            Outcome::Stopped(PureStop::HostMemory) => {
                return Err(ReadFault::resource(hirsel_data::ErrorKind::HostMemory));
            }
            _ => Exit::Failed,
        })
    }
}

pub fn witness_artifact(module: Module, entry: FuncId) -> Result<(Vec<u8>, Vec<u8>), String> {
    let module = PureModule::owned(module);
    let prices = frame_prices(&module);
    let account = Account {
        prices: &prices,
        root: Limit::new(64 << 20, None, 0),
    };
    let mut witness = Witness {
        root: account.root.clone(),
        strings: None,
    };
    let run = run_embedded(
        &module,
        entry,
        PureInput::constant(Default::default()),
        &account,
        &mut witness,
    );
    match (run.outcome, witness.strings) {
        (Outcome::Returned(_), Some(strings)) => Ok(strings),
        (outcome, _) => Err(format!("the witness run ended with {outcome:?}")),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Evaluated {
    Returned(Vec<u8>),
    OutOfTime,
    Capacity,
    Failed(Vec<String>),
}

pub fn evaluate(
    module: Module,
    entry: FuncId,
    input: Vec<u8>,
    steps: u64,
    bytes: u64,
) -> (Evaluated, u64) {
    let size = input.len() as u64;
    let Some(left) =
        hirsel_core_layout::charge::seq(size, 1).and_then(|charge| bytes.checked_sub(charge))
    else {
        return (Evaluated::Capacity, 0);
    };
    let module = PureModule::owned(module);
    let prices = frame_prices(&module);
    let account = Account {
        prices: &prices,
        root: Limit::new(left, None, 0),
    };
    let mut embed = Guest {
        root: account.root.clone(),
        entry,
        input: Some(input),
        output: None,
    };
    let run_input = PureInput {
        activations: ACTIVATIONS,
        instructions: steps,
        steps: Some(steps.saturating_add(1)),
        map_hash_key: Some(MAP_KEY),
        unit_work: true,
        ..PureInput::default()
    };
    let run = run_embedded(&module, entry, run_input, &account, &mut embed);
    let taken = run.instructions.saturating_add(run.steps.saturating_sub(1));
    if taken > steps {
        return (Evaluated::OutOfTime, steps);
    }
    let ended = match run.outcome {
        Outcome::Returned(_) => match embed.output {
            Some(output) => Evaluated::Returned(output),
            None => Evaluated::Failed(vec!["the adapter returned no bytes".into()]),
        },
        Outcome::Stopped(PureStop::OutOfTime | PureStop::Instructions) => Evaluated::OutOfTime,
        Outcome::Stopped(PureStop::Capacity) => Evaluated::Capacity,
        Outcome::Failed(causes) => Evaluated::Failed(causes),
        other => Evaluated::Failed(vec![format!("{other:?}")]),
    };
    (ended, taken)
}

struct Guest {
    root: Limit,
    entry: FuncId,
    input: Option<Vec<u8>>,
    output: Option<Vec<u8>>,
}

impl<'m> Embed<'m> for Guest {
    fn cause_text<'a>(
        &self,
        machine: &'a Machine<'m, Pure<'m>>,
        cause: &Cause,
    ) -> std::borrow::Cow<'a, str> {
        if cause.kind == "Fail" {
            machine.fail_text(cause)
        } else {
            cause.kind.into()
        }
    }

    fn root(&self) -> Limit {
        self.root.clone()
    }

    fn install(&mut self, m: &mut Machine<'m, Pure<'m>>) -> Vec<u64> {
        let input = self.input.take().unwrap_or_default();
        let n = input.len() as u64;
        let at = m.block_with_bytes(vec![0; 24], None, 0, None);
        m.mem[split(at).0].align = 8;
        if n != 0 {
            let data = m.block_with_bytes(input, None, 0, None);
            m.mem[split(data).0].class = Some(Some(Cleanup::Terminal));
            m.store(at, 8, data);
        }
        m.store(at + 8, 8, n);
        m.store(at + 16, 8, n);
        let signature = &m.m.signatures[m.m.functions[self.entry.index()].signature.index()];
        signature
            .params
            .iter()
            .map(|param| match *param {
                Param::Address { .. } => at,
                p => m.load(at, bytes_of(p.word(|_| unreachable!("not an address")))),
            })
            .collect()
    }

    fn finish(&mut self, m: &Machine<'m, Pure<'m>>, destination: Option<u64>) {
        self.output = destination.map(|at| {
            let len = m.load(at + 8, 8) as usize;
            if len == 0 {
                Vec::new()
            } else {
                m.get(m.load(at, 8), len).to_vec()
            }
        });
    }
}

struct Witness {
    root: Limit,
    strings: Option<(Vec<u8>, Vec<u8>)>,
}

impl<'m> Embed<'m> for Witness {
    fn root(&self) -> Limit {
        self.root.clone()
    }

    fn install(&mut self, _: &mut Machine<'m, Pure<'m>>) -> Vec<u64> {
        Vec::new()
    }

    fn finish(&mut self, m: &Machine<'m, Pure<'m>>, destination: Option<u64>) {
        let string = |at: u64| {
            let len = m.load(at + 8, 8) as usize;
            if len == 0 {
                Vec::new()
            } else {
                m.get(m.load(at, 8), len).to_vec()
            }
        };
        self.strings = destination.map(|at| (string(at), string(at + 24)));
    }
}

struct Account<'a> {
    prices: &'a [Option<u64>],
    root: Limit,
}

impl Account<'_> {
    fn price(&self, workspace: PureWorkspace) -> u64 {
        match workspace {
            PureWorkspace::Frame(f) => self.prices[f.index()].unwrap_or(0),
            PureWorkspace::CleanupSlots(n) => (n as u64).saturating_mul(CLEANUP_SLOT),
        }
    }
}

impl PureScope for Account<'_> {
    fn admit(&self, _: PureOperation) -> Result<(), EnclosingRefusal> {
        Ok(())
    }
    fn reserve(&self, workspace: PureWorkspace) -> Result<(), WorkspaceCapacity> {
        let n = self.price(workspace);
        let mut state = self.root.0.state.lock().unwrap();
        if n > state.cap - state.used {
            return Err(WorkspaceCapacity);
        }
        state.used += n;
        Ok(())
    }
    fn release(&self, workspace: PureWorkspace) {
        self.root.subtract(self.price(workspace));
    }
}

struct Invocation<'a, 'r> {
    account: &'a Account<'a>,
    entry: FuncId,
    value: Option<Image>,
    check: Option<Image>,
    sink: u64,
    read: &'r mut dyn FnMut(&dyn Memory, u64) -> Result<(), ReadFault>,
    fault: Option<ReadFault>,
}

impl<'m> Embed<'m> for Invocation<'_, '_> {
    fn root(&self) -> Limit {
        self.account.root.clone()
    }

    fn install(&mut self, m: &mut Machine<'m, Pure<'m>>) -> Vec<u64> {
        let value = place(m, self.value.take());
        self.sink = place(m, self.check.take());
        let entry = self.entry;
        let signature = &m.m.signatures[m.m.functions[entry.index()].signature.index()];
        let places = if signature.params.len() == 2 {
            vec![value, self.sink]
        } else {
            vec![self.sink]
        };
        signature
            .params
            .iter()
            .zip(places)
            .map(|(param, at)| match *param {
                Param::Address { .. } => at,
                p => m.load(at, bytes_of(p.word(|_| unreachable!("not an address")))),
            })
            .collect()
    }

    fn finish(&mut self, m: &Machine<'m, Pure<'m>>, _: Option<u64>) {
        if let Err(fault) = (self.read)(&Sink(m), self.sink) {
            self.fault = Some(fault);
        }
    }
}

fn place<'m>(m: &mut Machine<'m, Pure<'m>>, image: Option<Image>) -> u64 {
    let Some(mut image) = image else {
        return m.block_with_bytes(Vec::new(), None, 0, None);
    };
    let mut at = Vec::with_capacity(image.blocks.len());
    for (i, b) in image.blocks.iter_mut().enumerate() {
        let ptr = m.block_with_bytes(std::mem::take(&mut b.bytes), None, 0, None);
        let block = &mut m.mem[split(ptr).0];
        block.align = b.align;
        if i != 0 {
            block.class = Some(Some(if b.graph {
                Cleanup::Dynamic
            } else {
                Cleanup::Terminal
            }));
        }
        at.push(ptr);
    }
    for (i, b) in image.blocks.iter().enumerate().skip(1) {
        let (parent, offset) = b.parent.unwrap();
        m.store(at[parent] + offset as u64, 8, at[i]);
    }
    at[0]
}

struct Sink<'a, 'm>(&'a Machine<'m, Pure<'m>>);

impl Memory for Sink<'_, '_> {
    fn load(&self, at: u64, size: u64) -> u64 {
        self.0.load(at, size as usize)
    }
    fn bytes(&self, at: u64, len: u64) -> Vec<u8> {
        self.0.get(at, len as usize).to_vec()
    }
}
