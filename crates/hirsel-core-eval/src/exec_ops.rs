use super::*;

impl Machine<'_> {
    pub(super) fn exec_call(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::exec::LogicalLaunch;
        if op == HostOp::ExecSpawn {
            self.check_cancel(t)?;
            let Some((c, rules)) = self.host.world.exec_grants.get(&a[0]) else {
                std::panic::resume_unwind(Box::new(RunStop("NativeExec")));
            };
            let string = |at| std::str::from_utf8(self.carrier_bytes(at)).unwrap();
            let list = |at| (self.load(at, 8), self.load(at + 8, 8));
            let (args, argc) = list(a[2]);
            let (env, envc) = list(a[3]);
            let mut env: Vec<_> = (0..envc)
                .map(|i| {
                    let at = env + i * 48;
                    (string(at), self.carrier_bytes(at + 24))
                })
                .collect();
            env.sort_unstable_by_key(|(key, _)| *key);
            let launch = LogicalLaunch {
                program: string(a[1]),
                args: (0..argc)
                    .map(|i| self.carrier_bytes(args + i * 24))
                    .collect(),
                env,
                dir: string(a[4]),
                path: string(a[5]),
                io: hirsel_core_net::exec::ChildIo::from_words([a[6], a[7], a[8]]).unwrap(),
            };
            if !launch.permitted(rules) {
                return Ok(vec![0, 1, 0, 0, 0, 0, 0]);
            }
            let [args, env] = launch.served_payloads();
            let fields = vec![
                launch.program.as_bytes().to_vec(),
                args,
                env,
                launch.dir.as_bytes().to_vec(),
                launch.path.as_bytes().to_vec(),
            ];
            let mut words = [0; 9];
            for (word, field) in words[1..6].iter_mut().zip(&fields) {
                *word = field.len() as u64;
            }
            words[6..].copy_from_slice(&a[6..9]);
            let c = *c;
            let payer = t.limits.last().unwrap();
            let charge = charge::EXEC_HANDLE
                * (1 + launch.io.halves().into_iter().filter(|&p| p).count() as u64);
            if let Err(available) = self.admit(payer, charge) {
                return Ok(vec![charge, 5, 0, available, 0, 0, 0]);
            }
            let answer = self.port_call(t, c, words, fields, None, true)?;
            if answer[1] == 0 {
                for key in [answer[0], answer[4], answer[5], answer[6]]
                    .into_iter()
                    .filter(|&key| key != 0)
                {
                    self.host.world.exec_handles.insert(key, payer.clone());
                }
            } else {
                self.refund(payer.clone(), charge);
            }
            return Ok(answer);
        }

        if self.check_abort(t) {
            return Ok(vec![0, 3, 0, 0]);
        }
        let Some((c, id, live)) = self.port_socket(a[0], PORT_PROC) else {
            std::panic::resume_unwind(Box::new(RunStop("NativeExec")));
        };
        let wait = op == HostOp::ExecWait;
        if let Some(value) = self.cached_wait(c, id, wait && live) {
            return Ok(vec![value, 0, 0, 0]);
        }
        let mut words = [0; 9];
        let operation = match op {
            HostOp::ExecWait => exec::AWAIT,
            HostOp::ExecSignal => exec::SIGNAL,
            HostOp::ExecResize => exec::RESIZE,
            _ => unreachable!(),
        };
        words[..2].copy_from_slice(&[operation, id]);
        let deadline = if wait {
            self.until(a, 1)
        } else {
            words[2..a.len() + 1].copy_from_slice(&a[1..]);
            None
        };
        let answer =
            self.port_call_with(t, c, words, Vec::new(), None, live, &mut None, deadline)?;
        if answer[1] == 3 {
            self.check_abort(t);
        }
        if wait && answer[1] == 0 && self.port_socket(a[0], PORT_PROC).is_some() {
            self.host.world.cells[c]
                .port()
                .1
                .get_mut(&id)
                .unwrap()
                .termination = Some(answer[0]);
        }
        Ok(answer)
    }

    pub(super) fn exec_narrow(&mut self, t: &Task, a: &[u64]) -> Vec<u64> {
        use hirsel_core_net::exec::{ArgToken, ExecRule, Form, Names};
        let Some(&(c, ref parent)) = self.host.world.exec_grants.get(&a[0]) else {
            std::panic::resume_unwind(Box::new(RunStop("NativeExec")));
        };
        let text = |at| std::str::from_utf8(self.carrier_bytes(at)).unwrap();
        let name = text(a[2]);
        let names = || Names::parse(text(a[3]));
        let rule = match a[1] {
            0 => Names::parse(name).map(ExecRule::Programs),
            1 => {
                let data = self.load(a[3], 8);
                let len = self.load(a[3] + 8, 8);
                let tokens = (0..len)
                    .map(|i| {
                        let at = data + i * 24;
                        match self.load(at + 16, 8) {
                            0x8000_0000_0000_0000 => ArgToken::Any,
                            0x8000_0000_0000_0001 => ArgToken::Rest,
                            _ => ArgToken::Lit(self.carrier_bytes(at).to_vec()),
                        }
                    })
                    .collect();
                Form::new(tokens).map(|form| ExecRule::Form(name.to_owned(), form))
            }
            2 => names().map(|keys| ExecRule::EnvKeys(name.to_owned(), keys)),
            3 => names().map(|labels| ExecRule::Dirs(name.to_owned(), labels)),
            4 => Some(ExecRule::NoTerminal(name.to_owned())),
            _ => unreachable!(),
        };
        let Some(rules) = rule.and_then(|rule| parent.narrow(&rule)) else {
            return vec![0, 1, 0, 0];
        };
        let size = rules.charge();
        let charge = size.unwrap_or(u64::MAX);
        let payer = t.limits.last().unwrap();
        if let Err(available) = self.admit_charge(payer, charge, size.is_none()) {
            return vec![charge, 2, 0, available];
        }
        let key = self.host.world.new_port_grant(c);
        self.host.world.exec_grants.insert(key, (c, rules));
        self.host.world.grant_charges.push((payer.clone(), charge));
        vec![key, 0, 0, 0]
    }
}
