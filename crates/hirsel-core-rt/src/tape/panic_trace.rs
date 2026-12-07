//! A native panic reports the first missing replay frame of the recording unit.
use super::{Cell, Live, Side, Sink, writer};
use hirsel_rt_kernel::tasks;
use std::io::Write;
use std::sync::{Arc, Once, Weak};

pub(super) struct Stream {
    generation: u32,
    id: [u8; 16],
    number: u32,
    writer: Weak<writer::Stream>,
}

impl Cell {
    // A runtime panic can occur while its worker owns the tape state lock.
    pub(super) fn set_panic_stream(&self, generation: u32, live: &Live) {
        let stream = match &live.side {
            Side::Record(recorder) => match &recorder.sink {
                Some(Sink::Writer(writer)) => Some(Stream {
                    generation,
                    id: recorder.tape_id,
                    number: recorder.stream,
                    writer: Arc::downgrade(writer),
                }),
                _ => None,
            },
            _ => None,
        };
        *self
            .panic_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stream;
    }
}

pub(super) fn install() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            report();
            previous(info);
        }));
    });
}

fn report() -> Option<()> {
    let group = tasks::provider_group()?;
    let cell = group.owner::<Cell>()?;
    let mut slot = cell.panic_stream.try_lock().ok()?;
    if slot.as_ref()?.generation != group.generation {
        return None;
    }
    let stream = slot.take()?;
    drop(slot);
    let writer = stream.writer.upgrade()?;
    let at = writer::panic_position(&writer, &stream.id, stream.number)?;
    let id = hirsel_core_ids::hex::encode(&stream.id);
    let unit = writer::unit_name(writer.path());
    writeln!(
        std::io::stderr().lock(),
        "record: panic on tape {id} at {at} in {unit}"
    )
    .ok()
}
