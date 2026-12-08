use super::*;

/// A pending carry query over another body, or a carry proven by this body's
/// own call. Local instructions and origins can leave before recursion.
enum Carry {
    Forwarded(Target, Vec<u32>),
    Local,
}

impl Work<'_, '_> {
    /// The code words body `t` can use of what a caller knows.
    pub(super) fn demands(&self, t: Target) -> Result<Rc<Vec<Demand>>, NativeStop> {
        let m = &self.modules[t.unit];
        let code = self.callable(t.unit, t.function).code;
        if let Some(d) = self.demands.borrow().get(&code) {
            return Ok(d.clone());
        }
        let function = &m.functions[t.function.index()];
        if self.computing.borrow().contains(&code) {
            // A recursive forward carries nothing the outer body does not.
            return Ok(Rc::new(Vec::new()));
        }
        let mut keys = Vec::new();
        let mut carries = Vec::new();
        if let Some(body) = self.body(t)?.as_deref()
            && (!body.callable_parameters.is_empty() || takes_code(m, t.function))
        {
            let signature = &m.signatures[function.signature.index()];
            let recipes = self.recipes(t.unit);
            let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
            for v in &body.callable_parameters {
                keys.push(Demand {
                    param: entry.iter().position(|x| x == v).unwrap() as u32,
                    offset: 0,
                    callable: true,
                    carries: false,
                });
            }
            for (v, param, place) in origins::frozen_parameters(signature, body) {
                if body.callable_parameters.contains(&v) {
                    continue;
                }
                for offset in place
                    .map(|t| origins::code_words(&m.types, &recipes, TypeRef(t.0)))
                    .unwrap_or_default()
                {
                    keys.push(Demand {
                        param,
                        offset,
                        callable: false,
                        carries: true,
                    });
                }
            }
            if !keys.is_empty() {
                let mut o = origins::Origins::new(m, &recipes, signature, body);
                let called: Vec<_> = body
                    .calls
                    .iter()
                    .filter_map(|c| match c.callee {
                        Callee::Indirect(v) => o.value(v),
                        Callee::Closure(a) => o.word(hirsel_core_ir::Arg::Address(a), 0),
                        _ => None,
                    })
                    .collect();
                keys.retain(|d| {
                    o.uses(d.param)
                        || called.contains(&origins::Origin::Parameter(d.param, d.offset))
                });
                carries.extend(
                    keys.iter()
                        .enumerate()
                        .filter(|(_, demand)| demand.callable)
                        .map(|(i, demand)| {
                            (
                                i,
                                self.carry_routes(t, body, &recipes, &mut o, demand.param),
                            )
                        }),
                );
            }
        }
        if !carries.is_empty() {
            self.computing.borrow_mut().insert(code);
            for (i, routes) in carries {
                for route in routes {
                    let carries = match route {
                        Carry::Local => true,
                        Carry::Forwarded(target, forwarded) => self
                            .demands(target)?
                            .iter()
                            .any(|d| d.callable && d.carries && forwarded.contains(&d.param)),
                    };
                    if carries {
                        keys[i].carries = true;
                        break;
                    }
                }
            }
            self.computing.borrow_mut().remove(&code);
        }
        let keys = Rc::new(keys);
        self.demands.borrow_mut().insert(code, keys.clone());
        Ok(keys)
    }
    /// Whether `t`'s callable parameter `p` carries record-held code: `t` calls
    /// through it passing a viewed record with a code word it knows or is bound,
    /// or passes it on to a callee whose parameter carries.
    fn carry_routes(
        &self,
        t: Target,
        body: &Body,
        recipes: &[RecipeRow],
        o: &mut origins::Origins,
        p: u32,
    ) -> Vec<Carry> {
        let m = &self.modules[t.unit];
        let this = origins::Origin::Parameter(p, 0);
        let mut routes = Vec::new();
        for call in &body.calls {
            let args = call.args.get(&body.pools.args).unwrap();
            match call.callee {
                Callee::Indirect(v) if o.value(v) == Some(this) => {
                    let signature = &m.signatures[call.signature.index()];
                    let dest = usize::from(signature.dest.is_some());
                    if args.iter().enumerate().any(|(i, &arg)| {
                        let place = i.checked_sub(dest).and_then(|i| signature.params.get(i));
                        let Some(Param::Address {
                            place: PlaceTy::Declared(ty),
                            loan: Loan::View,
                        }) = place
                        else {
                            return false;
                        };
                        origins::code_words(&m.types, recipes, TypeRef(ty.0))
                            .into_iter()
                            .any(|k| o.word(arg, k).is_some())
                    }) {
                        routes.push(Carry::Local);
                        break;
                    }
                }
                Callee::Closure(a) if o.word(hirsel_core_ir::Arg::Address(a), 0) == Some(this) => {
                    let signature = &m.signatures[call.signature.index()];
                    let dest = usize::from(signature.dest.is_some());
                    if args.iter().enumerate().any(|(i, &arg)| {
                        let place = i
                            .checked_sub(dest)
                            .and_then(|k| signature.params.get(k + 1));
                        let Some(Param::Address {
                            place: PlaceTy::Declared(ty),
                            loan: Loan::View,
                        }) = place
                        else {
                            return false;
                        };
                        origins::code_words(&m.types, recipes, TypeRef(ty.0))
                            .into_iter()
                            .any(|k| o.word(arg, k).is_some())
                    }) {
                        routes.push(Carry::Local);
                        break;
                    }
                }
                Callee::Direct(f) => {
                    let Some(to) = self.callable(t.unit, f).original else {
                        continue;
                    };
                    let forwarded: Vec<u32> = (0..args.len() as u32)
                        .filter(|&i| o.word(args[i as usize], 0) == Some(this))
                        .collect();
                    if !forwarded.is_empty() {
                        routes.push(Carry::Forwarded(to, forwarded));
                    }
                }
                _ => {}
            }
        }
        routes
    }
}
