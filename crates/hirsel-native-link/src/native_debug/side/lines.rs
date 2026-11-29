//! DWARF v5 line rows in their encoded form. The compilation unit keeps the
//! common file table and the first set-address instruction. Every following
//! instruction can be encoded as soon as its row is bound.
use super::Position;
use gimli::LittleEndian;
use gimli::write::{Address, DebugLine, EndianVec, FileId, LineProgram, Result, Writer};
use hirsel_core_ir::source::{LineSequence, NativeLocation};
use rustc_hash::FxHashMap;

pub(super) struct Rows {
    bytes: EndianVec<LittleEndian>,
    /// Insert each relocatable address between the bytes at this offset.
    symbols: Vec<(usize, Address)>,
    files: FxHashMap<FileId, u64>,
}

impl Rows {
    pub(super) fn new() -> Self {
        Self {
            bytes: EndianVec::new(LittleEndian),
            symbols: Vec::new(),
            files: FxHashMap::default(),
        }
    }

    pub(super) fn sequence(
        &mut self,
        lines: &mut LineProgram,
        begin: Address,
        sequence: &LineSequence,
        mut position: impl FnMut(Option<NativeLocation>, &mut LineProgram) -> Option<Position>,
    ) -> Result<()> {
        if lines.is_empty() {
            // This also makes gimli emit DW_AT_stmt_list for a rows-only CU.
            lines.set_address(begin);
        } else {
            self.bytes.write(&[0, 9, gimli::DW_LNE_set_address.0])?;
            match begin {
                Address::Constant(base) => self.bytes.write_u64(base)?,
                Address::Symbol { .. } => self.symbols.push((self.bytes.len(), begin)),
            }
        }
        let (mut offset, mut line, mut column, mut file, mut statement) = (0, 1, 0, 1, true);
        for row in &sequence.rows {
            let at = row.offset - sequence.range.begin;
            let position = position(row.source, lines);
            if statement != position.is_some() {
                self.bytes.write_u8(gimli::DW_LNS_negate_stmt.0)?;
                statement = position.is_some();
            }
            let mut next = (0, 0);
            if let Some(p) = position {
                if !self.files.contains_key(&p.file) {
                    self.files.extend(
                        lines
                            .files()
                            .enumerate()
                            .skip(self.files.len())
                            .map(|(i, (id, _, _))| (id, i as u64)),
                    );
                }
                let next_file = self.files[&p.file];
                if next_file != file {
                    self.bytes.write_u8(gimli::DW_LNS_set_file.0)?;
                    self.bytes.write_uleb128(next_file)?;
                    file = next_file;
                }
                next = (p.line, p.column);
            }
            if next.1 != column {
                self.bytes.write_u8(gimli::DW_LNS_set_column.0)?;
                self.bytes.write_uleb128(next.1)?;
                column = next.1;
            }
            self.row(at - offset, next.0 as i64 - line as i64)?;
            line = next.0;
            offset = at;
        }
        self.advance(sequence.range.end - sequence.range.begin - offset)?;
        self.bytes.write(&[0, 1, gimli::DW_LNE_end_sequence.0])
    }

    /// Match gimli's DWARF v5 opcode selection for byte instructions, including
    /// the one-byte constant PC advance when the remaining delta fits a special.
    fn row(&mut self, mut advance: u64, delta: i64) -> Result<()> {
        let encoding = gimli::LineEncoding::default();
        let base = 13; // The first special opcode after DW_LNS_set_isa.
        let range = u64::from(encoding.line_range);
        let zero = base + (-i64::from(encoding.line_base)) as u64;
        let relative = delta - i64::from(encoding.line_base);
        let mut opcode = if (0..range as i64).contains(&relative) {
            base + relative as u64
        } else {
            self.bytes.write_u8(gimli::DW_LNS_advance_line.0)?;
            self.bytes.write_sleb128(delta)?;
            zero
        };
        let limit = (255 - opcode) / range;
        if advance > limit {
            let constant = (255 - base) / range;
            if (constant..=constant + limit).contains(&advance) {
                self.bytes.write_u8(gimli::DW_LNS_const_add_pc.0)?;
                advance -= constant;
            } else {
                self.advance(advance)?;
                advance = 0;
            }
        }
        opcode += advance * range;
        self.bytes.write_u8(if opcode == zero {
            gimli::DW_LNS_copy.0
        } else {
            opcode as u8
        })
    }

    fn advance(&mut self, delta: u64) -> Result<()> {
        if delta != 0 {
            self.bytes.write_u8(gimli::DW_LNS_advance_pc.0)?;
            self.bytes.write_uleb128(delta)?;
        }
        Ok(())
    }

    pub(super) fn append(self, section: &mut DebugLine<impl Writer>) -> Result<()> {
        if self.bytes.len() == 0 {
            return Ok(());
        }
        let bytes = self.bytes.slice();
        let mut start = 0;
        for (offset, address) in self.symbols {
            section.write(&bytes[start..offset])?;
            section.write_address(address, 8)?;
            start = offset;
        }
        section.write(&bytes[start..])?;
        // One DWARF32 compilation unit starts at offset zero in this section.
        let length = (section.len() - 4) as u64;
        section.write_udata_at(0, length, 4)
    }
}
