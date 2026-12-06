use super::*;

impl Replayer {
    #[expect(clippy::unwrap_used, reason = "the lookahead was just filled")]
    pub(super) fn peek(&mut self) -> Result<&Frame, Fault> {
        if self.lookahead.is_none() {
            self.lookahead = Some(self.next()?);
            self.taken -= 1;
        }
        Ok(self.lookahead.as_ref().unwrap())
    }

    pub(super) fn next(&mut self) -> Result<Frame, Fault> {
        loop {
            let at = self.taken + 1;
            let frame = match self.lookahead.take() {
                Some(frame) => frame,
                None => self.reader.next(at)?,
            };
            self.taken = at;
            match CloseKey::record(&frame)? {
                Some(key) => self.closes.observe(key, at, frame, true)?,
                None => return Ok(frame),
            }
        }
    }

    pub(super) fn close(&mut self, key: CloseKey) -> Result<Out, Fault> {
        while !self.closes.contains(key) && self.lookahead.is_none() {
            let at = self.taken + 1;
            let frame = self.reader.next(at)?;
            match CloseKey::record(&frame)? {
                Some(recorded) => {
                    self.taken = at;
                    self.closes.observe(recorded, at, frame, true)?;
                }
                None => self.lookahead = Some(frame),
            }
        }
        match self.closes.take(key)? {
            Some(out) => Ok(out),
            None => Err(self.diverged_next(Mismatch::Object)),
        }
    }

    /// A divergence at the frame `next` returned last.
    pub(super) fn diverged(&self, kind: Mismatch) -> Fault {
        Fault::Diverged(Divergence {
            at: self.taken,
            kind,
        })
    }
    #[cold]
    pub(super) fn compared(
        &mut self,
        kind: Mismatch,
        frame: &Frame,
        observed: std::fmt::Arguments<'_>,
    ) -> Fault {
        let expected = FrameEvidence(frame);
        self.comparison = Some(format!(
            "frame {}; expected {expected}; observed {observed}",
            expected.kind()
        ));
        self.diverged(kind)
    }

    #[cold]
    pub(super) fn note_next(&mut self, observed: std::fmt::Arguments<'_>) {
        self.comparison = Some(match self.lookahead.as_ref() {
            Some(frame) => {
                let expected = FrameEvidence(frame);
                format!(
                    "frame {}; expected {expected}; observed {observed}",
                    expected.kind()
                )
            }
            None => format!("frame unavailable; expected unavailable; observed {observed}"),
        });
    }

    /// A divergence at the frame after the last one taken.
    pub(super) fn diverged_next(&self, kind: Mismatch) -> Fault {
        Fault::Diverged(Divergence {
            at: self.taken + 1,
            kind,
        })
    }
}
