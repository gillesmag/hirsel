use super::*;

fn nanos(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

#[expect(clippy::too_many_arguments, reason = "one worker's whole input")]
pub(super) fn work(
    ad: &Admission,
    id: u64,
    mut attempt: Attempt,
    peer: UnixStream,
    attested: Option<ContentHash>,
    publication: Option<(ContentHash, UnixStream)>,
    recovered: Option<recovery::Verified>,
    green: Option<Green>,
    approvals: &Approvals,
    mut directory: PolicyDir,
    go: &mpsc::Receiver<Order>,
    cancel: &AtomicBool,
    hub: Option<open_publish::Hub<'_>>,
    mut deadline: Instant,
    tell: &impl Fn(Note),
) -> Option<Note> {
    fn policy_dir(directory: &PolicyDir) -> hirsel_core_driver::exec_launch::PolicyDir<'_> {
        hirsel_core_driver::exec_launch::PolicyDir {
            dir: directory.0.as_ref().map(std::os::fd::AsFd::as_fd),
            display: &directory.1,
        }
    }
    let fail = |why| Some(Note::Failed(id, attempt, why));
    let mut start = Instant::now();
    if start >= deadline {
        return fail(Failure::Invalid(
            "the admission deadline passed before verification".into(),
        ));
    }
    if let Err(why) = assemble::recording_room(approvals) {
        return fail(why);
    }
    let foreign: BTreeSet<String> = approvals.foreign.iter().cloned().collect();
    let exec: BTreeSet<String> = approvals.exec.iter().cloned().collect();
    let mut connection = ControlConnection::local(peer);
    let published = publication.as_ref().map(|(root, _)| *root);
    let restored = recovered.as_ref().map(|verified| &verified.release);
    let admitted = std::thread::scope(|scope| {
        let sender = publication.map(|(root, mut local)| {
            scope.spawn(move || match restored {
                Some(Release::Archived { profile, .. }) => {
                    recovery::code::send(&mut local, Path::new(profile), root, &ad.limits, deadline)
                }
                _ => send_release_until(&mut local, &ad.code, root, &ad.limits, deadline),
            })
        });
        let mut admitted = ad.store.admit_for_runtime(
            &mut connection,
            &ad.limits,
            deadline,
            &NativeSemantics,
            approvals.recording,
            Some(&foreign),
            Some((&exec, policy_dir(&directory))),
            attested,
            restored.and_then(Release::retained_link),
            &ad.passes,
        );
        match &admitted {
            Err(AdmissionError::RecordingForeign(reason) | AdmissionError::Refused(reason)) => {
                let _ = connection.refuse_before_need(reason, deadline);
            }
            Ok(_) if attested.is_some() => {
                if let Err(error) = connection.finished(deadline) {
                    admitted = Err(error);
                }
            }
            _ => {}
        }
        drop(connection);
        let sent = sender.map(|sender| sender.join());
        match (admitted, sent) {
            (Err(AdmissionError::Disconnected), Some(Ok(Err(error))))
                if let Some(Release::Archived { recipe, .. }) = restored =>
            {
                let why = format!("Corrupt: {error}");
                Err(Failure::CodeMissing(recipe.0.to_vec(), why))
            }
            (_, Some(Ok(Err(AdmissionError::Missing(hash))))) if Some(hash) == published => {
                Err(Failure::MissingRecipe(hash.0.to_vec()))
            }
            (Err(error), _) => Err(exchange_failure(error)),
            (Ok(_), Some(Err(_))) => Err(Failure::Invalid(
                "admission exchange: publication sender failed".into(),
            )),
            (Ok(_), Some(Ok(Err(error)))) => Err(exchange_failure(error)),
            (Ok(admitted), _) => Ok(admitted),
        }
    });
    let admitted = match admitted {
        Ok(admitted) => admitted,
        Err(why) => return fail(why),
    };
    let (prefix, fetch, executor, summary_allowance, describe) = loop {
        let fetch = nanos(start);
        let fail = |why| Some(Note::Failed(id, attempt, why));
        let recipe = admitted.release().recipe();
        let root = admitted.release().root();
        use hirsel_core_driver::native::recipe_build::ServingExecutor;
        let options = NativeOptions::development(
            ad.identity,
            recipe.launch.target.clone(),
            PathBuf::new(),
            hirsel_core_driver::native::Link::Driver(PathBuf::new()),
            PathBuf::new(),
            PathBuf::new(),
        );
        let (plan, executor) = match admitted.release().serving_plan(&options) {
            Ok(pair) => pair,
            Err(why) => return fail(Failure::Invalid(crate::toolchain::diagnostic(&why))),
        };
        if let Err(why) = ad.protected.check_plan(&plan, &directory.1) {
            return fail(Failure::Denied(why.to_string()));
        }
        let executor = match assemble::approved_executor(approvals, executor) {
            Ok(executor) => executor,
            Err(why) => return fail(why),
        };
        let summary = match summary(ad, admitted.release(), approvals.old.as_deref()) {
            Ok(summary) => Summary {
                dedicated: match executor {
                    ServingExecutor::Packed => None,
                    ServingExecutor::Dedicated(reason) => Some(reason.to_owned()),
                },
                gate: green.clone(),
                ..summary
            },
            Err(why) => return fail(why),
        };
        if (hub.is_some() || approvals.room.is_some())
            && summary
                .bindings
                .iter()
                .any(|binding| binding.kind == hirsel_core_ids::launch::GrantKind::ChildCall)
        {
            return fail(Failure::Denied(
                "a child template cannot request ChildCall".into(),
            ));
        }
        if hub.is_some()
            && let Err(why) = open_publish::Hub::check(admitted.release(), &summary.bindings)
        {
            return fail(why);
        }
        let mut display = deploy_foreign_lines(recipe, root);
        for audit in admitted.release().foreign_audits() {
            match serde_json::to_string(audit) {
                Ok(row) => {
                    display.push_str("FFI-3 ");
                    display.push_str(&row);
                    display.push('\n');
                }
                Err(error) => return fail(Failure::Invalid(error.to_string())),
            }
        }
        display.push_str(&admitted.exec_lines);
        if Instant::now() >= deadline {
            return fail(Failure::Invalid(
                "the admission deadline passed while describing the verified release".into(),
            ));
        }
        let summary_allowance = summary.n_place;
        tell(Note::Admitted {
            id,
            attempt,
            root: root.0.to_vec(),
            summary,
            display,
            hub_evidence: hub.as_ref().map(|hub| hub.evidence.clone()),
        });
        match go.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Order::Assemble(prefix, describe)) if Instant::now() < deadline => {
                break (prefix, fetch, executor, summary_allowance, describe);
            }
            Ok(Order::Resume(next, at, until)) => {
                let _reuse = hirsel_meter::trace::span("admission approval reuse");
                attempt = next;
                deadline = until;
                directory = at;
                start = Instant::now();
                if let Err(why) = crate::toolchain::check_registered_runtime(approvals.recording) {
                    return Some(Note::Failed(id, attempt, Failure::Denied(why.to_string())));
                }
                match admitted.release().recheck_host_approvals(
                    ad.identity,
                    approvals.recording,
                    policy_dir(&directory),
                ) {
                    Ok(lines) if lines == admitted.exec_lines => (),
                    Ok(_) => {
                        return Some(Note::Failed(
                            id,
                            attempt,
                            Failure::Denied("Exec policy changed while awaiting approval".into()),
                        ));
                    }
                    Err(why) => return Some(Note::Failed(id, attempt, exchange_failure(why))),
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            _ => {
                return fail(Failure::Invalid(
                    "the admission deadline passed while awaiting Assemble".into(),
                ));
            }
        }
    };
    let fail = |why| Some(Note::Failed(id, attempt, why));
    let build = Instant::now();
    let publish = |record: &_| {
        code_publication::publication(&ad.records, &ad.code, prefix.as_ref(), record, deadline)
    };
    match assemble(
        ad,
        admitted,
        approvals.recording,
        executor,
        hub,
        deadline,
        recovered.as_ref(),
        describe.then_some(cancel),
        |record, hub_image, description| {
            let recovered = recovered
                .as_ref()
                .map(|proof| {
                    recovery::confirm(
                        proof,
                        record,
                        &ad.records,
                        &ad.state.join("code"),
                        directory.0.as_ref().map(|_| directory.1.as_path()),
                        summary_allowance,
                        deadline,
                    )
                    .map_err(|e| Failure::Denied(e.to_string()))
                })
                .transpose()?;
            Ok(Note::Assembled {
                id,
                attempt,
                recovered,
                hub_image,
                description,
                key: record.identity.0,
                digest: record.digest.0.to_vec(),
                fetch,
                assembly: nanos(build),
                publish: publish(record),
            })
        },
    ) {
        Ok(note) => {
            tell(note.0);
            drop(note.1);
            ad.release_memory();
            None
        }
        Err(why) => {
            ad.release_memory();
            fail(why)
        }
    }
}
