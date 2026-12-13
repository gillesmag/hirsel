use super::session::{Reader, Wire, Writer};
use std::io;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl Wire for Grants {
    fn put(&self, w: &mut Writer) {
        w.strings(&self.added);
        w.strings(&self.removed);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            added: r.strings()?,
            removed: r.strings()?,
        })
    }
}
