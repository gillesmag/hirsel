use super::*;
use crate::test_run::LawReport;

impl Units {
    pub(super) fn report(
        &self,
        report: &mut Report,
        unit: usize,
        result: Option<TestResult>,
        pending: Option<Pending>,
    ) {
        let (test, seed, engine) = self.instances[unit].clone();
        let doc = self
            .doc_locations
            .as_ref()
            .and_then(|sites| sites.get(&test));
        let (json, several) = (self.json, self.engines);
        let label = match (seed, several) {
            (None, false) => test.to_string(),
            (Some(seed), false) => format!("{test} (seed {seed})"),
            (None, true) => format!("{test} ({})", engine.name()),
            (Some(seed), true) => format!("{test} (seed {seed}, {})", engine.name()),
        };
        let label = if let Some(site) = doc {
            format!("{label} ({site})")
        } else {
            label
        };
        let Some(result) = result else {
            if !json {
                self.reporter.not_run(&label);
            }
            let mut row =
                serde_json::json!({"definition":test.to_string(),"passed":false,"not_run":true});
            if let Some(seed) = seed {
                row["seed"] = seed.into();
            }
            row["engine"] = engine.name().into();
            if let Some(member) = &self.member {
                row["member"] = member.as_str().into();
            }
            report.rows.push(row);
            return;
        };
        let repro = self.repro.line(&test, seed, several.then_some(engine));
        let mut row = match result {
            Ok((outcome, source)) => {
                let stderr_path = self.write_outputs(report, &test, seed, engine, &outcome.output);
                let passed = outcome.passed();
                let wall_ms =
                    (source == Source::Executed).then(|| outcome.wall_time.as_secs_f64() * 1000.0);
                let original_wall_ms = (source == Source::Cached)
                    .then(|| u64::try_from(outcome.wall_time.as_millis()).unwrap_or(u64::MAX));
                let source = source.as_str();
                let corpus_note = outcome
                    .corpus
                    .map_or_else(String::new, |state| format!(" [property corpus {state}]"));
                let strength = self.laws.then(|| outcome.laws.strength());
                let mut laws_note = strength.map_or_else(String::new, |class| format!(" {class}"));
                let index = report.rows.len();
                if let Some((session, _)) = &mut report.coverage {
                    laws_note.push_str(&session.run(index, &test, seed, passed, &outcome.coverage));
                }
                let mut repro = repro;
                if let Some(sim) = &outcome.sim
                    && let Some(token) = &sim.token
                {
                    let base = self.repro.line(&test, None, several.then_some(engine));
                    repro = format!("{base} --sim-replay {token}");
                }
                if !json {
                    self.reporter.outcome(
                        &outcome,
                        passed,
                        wall_ms,
                        source,
                        &label,
                        &corpus_note,
                        &laws_note,
                        &repro,
                    );
                }
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":passed,"source":source,"status":outcome.output.status.code(),"stdout":String::from_utf8_lossy(&outcome.output.stdout),"timed_out":outcome.timed_out,"wall_ms":wall_ms,"original_wall_ms":original_wall_ms});
                if outcome.incomplete() {
                    row["incomplete"] = true.into();
                    row["verdict"] = "incomplete".into();
                } else if outcome.host_nondeterministic {
                    row["verdict"] = "host-nondeterministic".into();
                }
                if let Some(sim) = &outcome.sim {
                    row["sim"] = serde_json::json!(sim);
                }
                if !passed {
                    row["failure"] = failure::of_outcome(&outcome);
                    row["repro"] = repro.into();
                    failure::attach_stderr_path(&mut row, stderr_path, json);
                }
                if let Some(state) = outcome.corpus {
                    row["property_corpus"] = state.into();
                }
                if let Some(debug) = &self.debug
                    && !passed
                {
                    let retained =
                        pending.map(|pending| debug.finish(self.first_row + index, pending));
                    let tape = retained.as_ref().or(outcome.tape.as_ref());
                    let missing = Tape::Unrecorded("the run wrote no tape".into());
                    tape.unwrap_or(&missing).report(
                        &self.repro,
                        &test,
                        seed,
                        several.then_some(engine),
                        json,
                        &mut row,
                    );
                }
                if let Some(strength) = strength {
                    let reach = report
                        .reach
                        .as_mut()
                        .and_then(|suite| suite.test(&label, Some(&outcome.laws)));
                    if !json {
                        outcome.laws.print();
                        if let Some(reach) = reach {
                            println!("  reach {reach} tripwires");
                        }
                    }
                    row["law_strength"] = strength.into();
                    row["laws"] = outcome.laws.json_rows();
                    row["reach"] = reach.into();
                }
                row
            }
            Err(error) => {
                let index = report.rows.len();
                if let Some((session, _)) = &mut report.coverage {
                    session.run(
                        index,
                        &test,
                        seed,
                        false,
                        &RunCoverage::Unobserved("stopped".into()),
                    );
                }
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":false,"source":"executed","failure":failure::of_stop(&error),"repro":repro,"wall_ms":null});
                if self.debug.is_some() {
                    Tape::Unrecorded("the test stopped before it could record a tape".into())
                        .report(
                            &self.repro,
                            &test,
                            seed,
                            several.then_some(engine),
                            json,
                            &mut row,
                        );
                }
                if let Some(suite) = &mut report.reach {
                    let foreign = matches!(error, NativeStop::ForeignRecording { .. });
                    suite.test(&label, foreign.then_some(&LawReport::Foreign));
                }
                if self.laws {
                    row["law_strength"] = if matches!(error, NativeStop::ForeignRecording { .. }) {
                        "unobserved (FFI-8)"
                    } else {
                        "unobserved"
                    }
                    .into();
                    row["laws"] = serde_json::json!([]);
                }
                if !json {
                    self.reporter.stopped(&label, &error, &repro);
                }
                row
            }
        };
        if let Some(site) = doc
            && let Some(failure) = row.get_mut("failure")
            && failure["site"].is_null()
        {
            failure["site"] = site.as_str().into();
        }
        if let Some(seed) = seed {
            row["seed"] = seed.into();
        }
        row["engine"] = engine.name().into();
        if let Some(member) = &self.member {
            row["member"] = member.as_str().into();
        }
        report.rows.push(row);
    }
}
