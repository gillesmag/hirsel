//! Native encoding of child-bound cutover observations for the Hirsel supervisor.
use super::session::{
    Attempt, Child, CutoverAnswer, Event, HostCommand, Reader, Wire, Writer, malformed,
};
use super::{Images, Launcher};
use std::io;

pub(super) enum Cut<'a> {
    Route(&'a Child, &'a HostCommand),
    Forwarded(&'a Child, &'a HostCommand),
    Answer(&'a Child, &'a [u8], &'a CutoverAnswer),
    Lost(&'a Child),
    Ack(&'a Child, Attempt),
    Keys,
}

impl Cut<'_> {
    pub(super) fn put(&self, w: &mut Writer) {
        match self {
            Self::Route(c, command) | Self::Forwarded(c, command) => {
                w.u32(u32::from(matches!(self, Self::Forwarded(..))));
                c.put(w);
                command.put(w);
            }
            Self::Answer(c, id, answer) => {
                w.u32(2);
                c.put(w);
                w.bytes(id);
                answer.put(w);
            }
            Self::Lost(c) => {
                w.u32(3);
                c.put(w);
            }
            Self::Ack(c, attempt) => {
                w.u32(4);
                c.put(w);
                attempt.put(w);
            }
            Self::Keys => w.u32(5),
        }
    }
}

pub(super) enum Decision {
    Forward,
    Report(Vec<Event>),
    Keys(Vec<(Child, Attempt)>),
}

impl Decision {
    pub(super) fn read(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(match r.u32()? {
            0 => Self::Forward,
            1 => Self::Report(
                (0..r.count(4)?)
                    .map(|_| Event::get(r))
                    .collect::<io::Result<_>>()?,
            ),
            2 => Self::Keys(
                (0..r.count(4)?)
                    .map(|_| Ok((Child::get(r)?, Attempt::get(r)?)))
                    .collect::<io::Result<_>>()?,
            ),
            _ => return Err(malformed("cutover decision")),
        })
    }
}

impl<I: Images> Launcher<I> {
    pub(super) fn settle_cut(&mut self, action: Cut<'_>) {
        match self.supervisor.cut(action) {
            Some(Decision::Report(events)) => self.session.extend(events),
            None => {}
            _ => self.supervisor.invalid_cut(),
        }
    }

    pub(super) fn route_cut(&mut self, child: &Child, command: &HostCommand) -> bool {
        match self.supervisor.cut(Cut::Route(child, command)) {
            Some(Decision::Forward) => true,
            Some(Decision::Report(events)) => {
                self.session.extend(events);
                false
            }
            None => false,
            _ => {
                self.supervisor.invalid_cut();
                false
            }
        }
    }

    pub(super) fn held_cuts(&mut self) -> Option<Vec<(Child, Attempt)>> {
        match self.supervisor.cut(Cut::Keys)? {
            Decision::Keys(keys) => Some(keys),
            _ => {
                self.supervisor.invalid_cut();
                None
            }
        }
    }
}
