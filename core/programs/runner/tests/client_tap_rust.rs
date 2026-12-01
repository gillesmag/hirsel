// Tap laws for the Rust client. client_corpus_rust.rs includes this module only under
// `--cfg hirsel_tap`, so the plain build compiles none of it.
use crate::{Emit, Law, Live, View, advance, codec, config, hex, require, submit, unhex};
use hirsel_client::bindings::EventBinding;
use hirsel_client::codec::decode;
use hirsel_client::frame::Driver;
use hirsel_client::protocol::*;
use hirsel_client_tap::{
    Observe, ObserveAnswer, ObserveDenial, ObserveField, ObserveQuery, ObserveResult, TapCapture,
    TapImage, TapProjectionVerdict, TapRange, TapRecorder, TapServingEvidence, TapWorldEvidence,
    tap_replay,
};

/// The image the host's own view holds, in the recorder's spelling. `View::fold` folds it
/// independently of the recorder.
fn view_image(view: &View, handle: u32) -> Option<TapImage> {
    let (_, (value, rows)) = view.images.get(&handle)?;
    let rows = rows.iter().map(|((slot, key), value)| (format!("{slot}:{}", hex(key)), hex(value)));
    Some(TapImage { value: hex(value), rows: rows.collect() })
}

/// Subscribes, takes the first image, then commits `writes` values and takes each update.
fn traffic(
    live: &Live,
    event: &EventBinding<u8, (), u8>,
    write: &Emit,
    recorder: &TapRecorder,
    writes: &[u64],
) -> Law<(Driver, View)> {
    let mut remote = live.session(b"allow");
    recorder.attach(&mut remote);
    let mut view = View::default();
    submit(&mut remote, HostCommand::Open(config()))?;
    submit(&mut remote, codec(event.query.command(&live.place, 90, &7))?)?;
    advance(&mut remote, &mut view)?;
    for (index, value) in writes.iter().enumerate() {
        let id = vec![index as u8 + 1];
        submit(&mut remote, codec(write.command(&live.place, id, value, 10_000))?)?;
        advance(&mut remote, &mut view)?;
    }
    Ok((remote, view))
}

pub fn tap_laws(live: &Live, event: &EventBinding<u8, (), u8>, write: &Emit) -> Law {
    let world = |fixture: &str| TapWorldEvidence {
        fixture: fixture.into(),
        driver: "driver.seed".into(),
        verdict: "Pass".into(),
        concurrent_writers_recorded: false,
    };
    let serving = |verdict: &str| TapServingEvidence { tape: "tape:1".into(), verdict: verdict.into() };

    // Bug: a payload capture exports the Hello credential, or claims a grade its evidence does
    // not establish. Oracle: the credential literal; the image `View` folded from the same
    // pulls; the grade table of DESIGN.md Step 4.
    let whole = TapRecorder::new("law", TapCapture::Payload, 4096);
    let (mut first, first_view) = traffic(live, event, write, &whole, &[9])?;
    let recording = whole.recording();
    // This Place binds the credential bytes as the caller's subject, so the Welcome and the
    // principal legitimately carry them. Decode every exported step instead: no Hello and no
    // completed credential request may still hold a credential.
    for entry in &recording.entries {
        if let Some(text) = &entry.payload_input {
            if let StepInput::Completed(_, Completion::Credential(value)) = codec(decode(&unhex(text)))? {
                require(value.is_none(), "the recording exported a completed credential")?;
            }
        }
        if let Some(text) = &entry.payload_output {
            let output: StepOutput = codec(decode(&unhex(text)))?;
            for effect in output.effects {
                if let DriverRequest::Send(Frame::Hello(credential, ..)) = effect.request {
                    require(credential.is_none(), "the recording exported the Hello credential")?;
                }
            }
        }
    }
    let mut redacted: Vec<&str> = recording.redactions.iter().map(|r| r.field).collect();
    redacted.sort_unstable();
    redacted.dedup();
    require(
        redacted == ["Completed.Credential", "Hello.credential"],
        "the recording did not name both credential redactions",
    )?;
    let TapProjectionVerdict::Complete(projection) = tap_replay(&recording) else {
        return Err("a whole capture did not replay".into());
    };
    let published = view_image(&first_view, 90);
    require(
        published.is_some() && projection.images.get(&90) == published.as_ref(),
        "the replayed projection differs from the published image",
    )?;
    require(projection.pending.is_empty(), "the replayed projection kept a settled intent")?;
    let alone = whole.export_repro(None, None);
    require(alone.grade == 1 && alone.world.is_none(), "a capture alone is grade 1")?;
    require(
        whole.export_repro(Some(world("store.fixture")), None).grade == 2,
        "a fixture, driver and verdict establish grade 2",
    )?;
    require(
        whole.export_repro(Some(world("")), None).grade == 1,
        "a scenario without its Store fixture was exported as grade 2",
    )?;
    require(
        whole.export_repro(None, Some(serving("Match"))).grade == 3,
        "a sealed tape and its verdict establish grade 3",
    )?;
    require(
        whole.export_repro(None, Some(serving(""))).grade == 1,
        "a tape without its replay verdict was exported as grade 3",
    )?;
    println!("PASS tap_recording_redacts_and_grades");

    // Bug: Observe leaks a private entry or field, hands out the credential, raises the capture
    // level, or changes the session. Oracle: the denial table of DESIGN.md Step 4.
    let all = [ObserveField::State, ObserveField::Timeline, ObserveField::Pending, ObserveField::Images];
    let want = live.place.entries[event.query.index].want.clone();
    let granted = whole.observe(&[want.clone()], &all);
    let stranger = whole.observe(&[], &[ObserveField::State, ObserveField::Images]);
    let commands = || -> Vec<String> {
        let entries = whole.recording().entries;
        entries.into_iter().map(|e| e.input).filter(|input| input.starts_with("host.")).collect()
    };
    let before = commands();
    let denied = |observe: &Observe, query: ObserveQuery, denial: ObserveDenial, assertion: &str| {
        require(observe.read(&query) == ObserveResult::Denied(denial), assertion)
    };
    require(Observe::TOOLS == ["read"], "Observe lists a tool besides read")?;
    denied(&granted, ObserveQuery::Credential, ObserveDenial::Credential, "Observe read the credential")?;
    denied(&granted, ObserveQuery::Storage, ObserveDenial::StorageArguments, "Observe read storage arguments")?;
    denied(&granted, ObserveQuery::Recording, ObserveDenial::PrivateField, "Observe read the whole recording")?;
    denied(
        &granted,
        ObserveQuery::Capture(TapCapture::Payload),
        ObserveDenial::CaptureEscalation,
        "Observe raised the capture level",
    )?;
    denied(&granted, ObserveQuery::Command("call".into()), ObserveDenial::Mutation, "Observe accepted a command")?;
    denied(
        &granted,
        ObserveQuery::Pending { arguments: true },
        ObserveDenial::PrivateField,
        "Observe read ungranted arguments",
    )?;
    denied(&stranger, ObserveQuery::Image(90), ObserveDenial::PrivateEntry, "Observe read an ungranted entry")?;
    denied(&stranger, ObserveQuery::Timeline(None), ObserveDenial::PrivateField, "Observe read an ungranted field")?;
    let version = first_view.images.get(&90).and_then(|image| image.0);
    require(
        granted.read(&ObserveQuery::Image(90)) == ObserveResult::Ok(ObserveAnswer::Image(version, published)),
        "a granted read differs from the published image",
    )?;
    require(commands() == before, "an Observe read submitted a command")?;
    submit(&mut first, HostCommand::Close)?;
    println!("PASS tap_observe_denies");

    // Bug: a bounded ring drops steps silently, or a metadata capture keeps payload bytes.
    // Oracle: sequences are 0..next and a ring of four keeps the last four.
    let small = TapRecorder::new("law", TapCapture::Metadata, 4);
    let (mut second, _) = traffic(live, event, write, &small, &[11, 12])?;
    let bounded = small.recording();
    let kept: Vec<u64> = bounded.entries.iter().map(|entry| entry.sequence).collect();
    require(kept == (bounded.next - 4..bounded.next).collect::<Vec<_>>(), "the ring kept the wrong steps")?;
    require(
        bounded.lost == [TapRange { from: 0, to: bounded.next - 5, reason: "Evicted" }],
        "the recording did not name its evicted range",
    )?;
    require(
        bounded.entries.iter().all(|e| e.payload_input.is_none() && e.payload_output.is_none())
            && bounded.checkpoint.is_none(),
        "a metadata capture kept payload bytes",
    )?;
    match tap_replay(&bounded) {
        TapProjectionVerdict::Partial { holes, .. } if holes.iter().any(|h| h.reason == "CaptureLevel") => {}
        _ => return Err("a metadata capture replayed as a whole projection".into()),
    }
    require(
        small.export_repro(Some(world("store.fixture")), None).grade == 0,
        "a partial timeline was exported above grade 0",
    )?;
    denied(
        &small.observe(&[want], &[ObserveField::Images]),
        ObserveQuery::Image(90),
        ObserveDenial::CaptureEscalation,
        "Observe read payload from a metadata capture",
    )?;
    submit(&mut second, HostCommand::Close)?;

    // A payload ring that overflows folds evicted steps into its checkpoint, so the projection
    // stays whole.
    let ring = TapRecorder::new("law", TapCapture::Payload, 4);
    let (mut third, third_view) = traffic(live, event, write, &ring, &[13, 14, 15])?;
    let wrapped = ring.recording();
    require(
        wrapped.checkpoint_sequence == wrapped.next - 4 && wrapped.lost.is_empty(),
        "the payload ring lost steps",
    )?;
    let TapProjectionVerdict::Complete(folded) = tap_replay(&wrapped) else {
        return Err("an overflowed payload ring did not replay".into());
    };
    let published = view_image(&third_view, 90);
    require(
        published.is_some() && folded.images.get(&90) == published.as_ref(),
        "ring overflow changed the replayed projection",
    )?;
    submit(&mut third, HostCommand::Close)?;
    println!("PASS tap_metadata_ring_names_its_holes");
    Ok(())
}
