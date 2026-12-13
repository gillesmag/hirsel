//! The stamp of a package's foreign rows.
use super::{Content, ForeignCode, archive_digest};
use hirsel_core_ids::ContentHash;
use std::io::Write;

impl Content {
    /// Hashes every foreign row: its module, symbols, pins, code digests and,
    /// for a contained module, its import bindings (FFI-11).
    pub fn foreign_stamp(&self) -> ContentHash {
        ContentHash::of_parts_stream("hirsel.foreign-stamp.v1", |hash| {
            let mut part =
                |bytes: &[u8]| hash.part_with(bytes.len() as u64, |writer| writer.write_all(bytes));
            part(&(self.foreign.len() as u64).to_le_bytes())?;
            for (module, foreign) in &self.foreign {
                part(&(module.len() as u64).to_le_bytes())?;
                for component in module {
                    part(component.as_bytes())?;
                }
                part(foreign.symbols.as_bytes())?;
                match &foreign.code {
                    ForeignCode::Native { thread, archives } => {
                        part(&[0])?;
                        part(&[*thread as u8])?;
                        part(&(archives.len() as u64).to_le_bytes())?;
                        for (target, row) in archives {
                            part(target.as_bytes())?;
                            part(&row.pin.0)?;
                            part(&(row.system.len() as u64).to_le_bytes())?;
                            for library in &row.system {
                                part(library.as_bytes())?;
                            }
                            part(&(row.bytes.len() as u64).to_le_bytes())?;
                            part(&archive_digest(&row.bytes))?;
                        }
                    }
                    ForeignCode::Wasm {
                        module: row,
                        imports,
                    } => {
                        part(&[1])?;
                        part(&row.pin.0)?;
                        part(&(row.bytes.len() as u64).to_le_bytes())?;
                        part(&archive_digest(&row.bytes))?;
                        part(&(imports.len() as u64).to_le_bytes())?;
                        for (namespace, target) in imports {
                            part(namespace.as_bytes())?;
                            part(&(target.len() as u64).to_le_bytes())?;
                            for component in target {
                                part(component.as_bytes())?;
                            }
                        }
                    }
                }
            }
            Ok(())
        })
        .unwrap()
    }
}
