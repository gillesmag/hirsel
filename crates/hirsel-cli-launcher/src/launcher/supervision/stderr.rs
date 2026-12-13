use super::{Child, ChildSupervisor, Status};
use crate::launcher::stderr_tail::StderrTail;

impl ChildSupervisor {
    pub(super) fn drain_stderr(&mut self, child: &Child) {
        let tail = super::packed::starting_in(&mut self.named_packs, child)
            .and_then(|prepared| prepared.stderr.as_mut())
            .or_else(|| {
                self.children
                    .get_mut(child)
                    .and_then(|kept| kept.process.as_mut())
                    .and_then(|process| process.stderr.as_mut())
            });
        let Some(tail) = tail else {
            return;
        };
        if let Some(token) = tail.drain() {
            self.tokens.remove(&token);
        }
    }

    pub(super) fn end_stderr(&mut self, child: &Child, tail: Option<StderrTail>, status: Status) {
        let Some(mut tail) = tail else { return };
        if let Some(token) = tail.token() {
            self.tokens.remove(&token);
        }
        tail.drain();
        if status != Status::Code(0)
            && let Some(text) = tail.text()
        {
            let line = format!(
                "hirsel launcher: group {} ({:?}) ended ({status:?}): {text}",
                child.group.name, child.role
            );
            eprintln!("{line}");
            #[cfg(test)]
            self.logged_stderr.push(line);
        }
    }
}
