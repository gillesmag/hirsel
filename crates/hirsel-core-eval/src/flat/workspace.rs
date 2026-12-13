//! A suspended frame's `pc` stays on its call or drop until the callee and its finalizers return.
use super::*;

pub(super) struct Activation<'m> {
    pub(super) function: FuncId,
    _reservation: Option<crate::pure::FrameReservation<'m>>,
    pub(super) body: &'m Body,
    pub(super) lowered: &'m Lowered,
    pub(super) slots: Vec<u64>,
    pub(super) vals: Vec<u64>,
    pub(super) vectors: simd::Vectors,
    pub(super) places: Vec<(u64, At)>,
    pub(super) charges: HashMap<AddressId, u64>,
    pub(super) depth: usize,
    pub(super) reserved: usize,
    pub(super) pc: usize,
    pub(super) held: usize,
    cleaning: bool,
}

pub(super) enum Action<'m> {
    Call(FuncId, Vec<u64>),
    Registers(FuncId, &'m [Source]),
    Finalizer(FuncId, u64),
    Drop(u64, TypeRef),
    Cut(super::closed::Cut),
    Release(u64, TypeRef, bool),
    Return,
}

#[inline(always)]
pub(super) fn write_results(
    l: &Lowered,
    b: &Body,
    c: &Call,
    vals: &mut [u64],
    vectors: &mut simd::Vectors,
    words: &[u64],
) {
    let ids = &l.results[c.results.0 as usize..c.results.1 as usize];
    if l.vectors {
        vectors.unpack_ids(b, vals, ids.iter().copied().map(ValueId), words);
    } else {
        for (&d, &w) in ids.iter().zip(words) {
            set(vals, d, w);
        }
    }
}

enum Arguments<'a> {
    Words(&'a [u64]),
    Registers(&'a [Source]),
}

impl<'m> Machine<'m, Pure<'m>> {
    fn push_activation(
        &mut self,
        t: &mut Task,
        frames: &mut Vec<Activation<'m>>,
        f: FuncId,
        args: Arguments<'_>,
    ) -> X<()> {
        let function = &self.m.functions[f.index()];
        let Some(body) = &function.body else {
            return Err(Pure::bodiless(self, t, f));
        };
        let l =
            self.host.lowered[f.index()].get_or_init(|| self.lower(body, self.null_guard(f, body)));
        let mut slots = self.take_words();
        self.frame_slots(&mut slots, &l.sizes)?;
        t.frame_bytes += l.slot_bytes;
        self.enter_frame(t, f);
        self.begin_roles(f);
        let mut vals = self.take_words();
        vals.extend_from_slice(&l.init);
        let mut places = self.places.pop().unwrap_or_default();
        places.clear();
        places.resize(body.addresses.len(), (0, At::Other));
        assert_eq!(
            l.counts,
            Counts {
                values: vals.len(),
                addresses: places.len(),
                slots: slots.len()
            },
            "a flat frame differs from its lowered body"
        );
        let mut vectors = simd::Vectors::default();
        match args {
            Arguments::Registers(sources) => {
                let parent = frames.last().unwrap();
                for (&param, &source) in l.params.iter().zip(sources) {
                    set(&mut vals, param, source.of(&parent.vals, &parent.places));
                }
            }
            Arguments::Words(words) if l.vectors => {
                vectors.unpack_ids(
                    body,
                    &mut vals,
                    l.params.iter().copied().map(ValueId),
                    words,
                );
            }
            Arguments::Words(words) => {
                for (&param, &word) in l.params.iter().zip(words) {
                    set(&mut vals, param, word);
                }
            }
        }
        let (pc, charge) = l.blocks[0];
        self.charge(charge);
        frames.push(Activation {
            function: f,
            _reservation: self.host.pending.take(),
            body,
            lowered: l,
            slots,
            vals,
            vectors,
            places,
            charges: HashMap::new(),
            depth: t.limits.len(),
            reserved: t.reserved.len(),
            pc: pc as usize,
            held: self.frozen.len(),
            cleaning: false,
        });
        Ok(())
    }

    fn pop_activation(&mut self, t: &mut Task, frame: Activation<'m>) {
        t.at.pop();
        t.frame_bytes -= frame.lowered.slot_bytes;
        self.free_slots(frame.slots);
        self.words.push(frame.vals);
        self.places.push(frame.places);
        if self.checks {
            self.footprints.pop();
        }
    }

    fn resume_instruction(&mut self, t: &mut Task, frame: &mut Activation, done: X<()>) -> X<()> {
        let l = frame.lowered;
        if let Err(stop) = done {
            frame.pc = self
                .flat_stop(t, l, frame.body, frame.pc, stop)
                .ok_or(Stop::Chained)?;
            return Ok(());
        }
        let then = match l.ops[frame.pc] {
            Op::Call { call, then, .. } => {
                write_results(
                    l,
                    frame.body,
                    &l.calls[call as usize],
                    &mut frame.vals,
                    &mut frame.vectors,
                    &self.results,
                );
                then
            }
            Op::Generic { then, .. } => then,
            _ => unreachable!("only calls and cleanup suspend"),
        };
        self.charge(then);
        frame.pc += 1;
        Ok(())
    }

    pub(crate) fn execute(&mut self, t: &mut Task, entry: FuncId, args: &[u64]) -> X<()> {
        let mut frames = Vec::new();
        self.push_activation(t, &mut frames, entry, Arguments::Words(args))?;
        let mut cleanups = Vec::<cleanup::CleanupWork>::new();
        let mut returning: Option<X<()>> = None;
        loop {
            let frame = frames.last_mut().unwrap();
            let action = if let Some(done) = returning.take() {
                if frame.cleaning {
                    cleanups.last_mut().unwrap().failed |= done.is_err();
                    continue;
                }
                self.frozen.truncate(frame.held);
                if let Err(stop) = self.resume_instruction(t, frame, done) {
                    Err(stop)
                } else {
                    continue;
                }
            } else if frame.cleaning {
                match self.next_finalizer(t, cleanups.last_mut().unwrap()) {
                    Ok(Some((f, at))) => Ok(Action::Finalizer(f, at)),
                    Ok(None) => {
                        let failed = cleanups.pop().unwrap().failed;
                        frame.cleaning = false;
                        self.results.clear();
                        returning = Some(if failed { Err(Stop::Chained) } else { Ok(()) });
                        if matches!(frame.lowered.ops[frame.pc], Op::Generic { .. }) {
                            frame.held = self.frozen.len();
                        }
                        continue;
                    }
                    Err(stop) => Err(stop),
                }
            } else {
                if self.host.scope.is_some() {
                    self.run_ops::<true>(t, frame)
                } else {
                    self.run_ops::<false>(t, frame)
                }
            };
            let done = match action {
                Ok(Action::Call(f, args)) => {
                    if self.host.eval_host.is_some() && self.eval_host_handles(f) {
                        let handled = self.try_eval_host(t, f, &args);
                        self.words.push(args);
                        match handled {
                            Ok(true) => {
                                self.host.pending.take();
                                returning = Some(Ok(()));
                                continue;
                            }
                            Ok(false) => Err(Pure::bodiless(self, t, f)),
                            Err(stop) => Err(stop),
                        }
                    } else {
                        let child =
                            self.push_activation(t, &mut frames, f, Arguments::Words(&args));
                        self.words.push(args);
                        match child {
                            Ok(()) => continue,
                            err => err,
                        }
                    }
                }
                Ok(Action::Registers(f, sources)) => {
                    if self.host.eval_host.is_some() && self.eval_host_handles(f) {
                        let parent = frames.last().unwrap();
                        let mut raw_args = self.take_words();
                        raw_args.extend(sources.iter().map(|s| s.of(&parent.vals, &parent.places)));
                        let handled = self.try_eval_host(t, f, &raw_args);
                        self.words.push(raw_args);
                        match handled {
                            Ok(true) => {
                                self.host.pending.take();
                                returning = Some(Ok(()));
                                continue;
                            }
                            Ok(false) => Err(Pure::bodiless(self, t, f)),
                            Err(stop) => Err(stop),
                        }
                    } else {
                        match self.push_activation(t, &mut frames, f, Arguments::Registers(sources))
                        {
                            Ok(()) => continue,
                            err => err,
                        }
                    }
                }
                Ok(Action::Finalizer(f, at)) => {
                    match self.push_activation(t, &mut frames, f, Arguments::Words(&[at])) {
                        Ok(()) => continue,
                        err => err,
                    }
                }
                Ok(Action::Drop(at, ty)) => {
                    frame.cleaning = true;
                    cleanups.push(cleanup::CleanupWork::value(at, ty).scoped(self.host.scope));
                    continue;
                }
                Ok(Action::Cut(cut)) => {
                    frame.cleaning = true;
                    cleanups.push(cleanup::CleanupWork::cut(cut).scoped(self.host.scope));
                    continue;
                }
                Ok(Action::Release(node, ty, shared)) => {
                    frame.cleaning = true;
                    cleanups.push(
                        cleanup::CleanupWork::release(node, ty, shared).scoped(self.host.scope),
                    );
                    continue;
                }
                Ok(Action::Return) => Ok(()),
                Err(stop) => Err(stop),
            };
            if matches!(done, Err(Stop::Run(_))) {
                Pure::run_stopped(self, t);
                return done;
            }
            let ended = frames.pop().unwrap();
            if done.is_err() {
                assert_eq!(
                    t.limits.len(),
                    ended.depth,
                    "a failure left a bound scope open"
                );
                assert_eq!(
                    t.reserved.len(),
                    ended.reserved,
                    "a failure left an isolate open"
                );
            }
            self.pop_activation(t, ended);
            if frames.is_empty() {
                return done;
            }
            returning = Some(done);
        }
    }
}
