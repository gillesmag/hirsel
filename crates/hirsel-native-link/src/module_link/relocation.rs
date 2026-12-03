use super::*;

/// How a relocation type uses its target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Use {
    /// A call or branch to code in the image.
    Branch,
    /// A load of the target's address from a pointer slot.
    Pointer,
    /// The second instruction of an aarch64 pointer load.
    PointerLow,
    /// Direct AArch64 page or low-12 reference to a local symbol.
    Direct(Kind),
    /// A 64-bit address word.
    Word,
    /// A 64-bit distance from a data field to its target (a PROG-9
    /// descriptor's code and revision words).
    Distance,
}

const R_X86_64_PLT32: u32 = elf::R_X86_64_PLT32.0;
const R_X86_64_PC32: u32 = elf::R_X86_64_PC32.0;
const R_X86_64_GOTPCREL: u32 = elf::R_X86_64_GOTPCREL.0;
const R_X86_64_GOTPCRELX: u32 = elf::R_X86_64_GOTPCRELX.0;
const R_X86_64_REX_GOTPCRELX: u32 = elf::R_X86_64_REX_GOTPCRELX.0;
const R_X86_64_64: u32 = elf::R_X86_64_64.0;
const R_AARCH64_CALL26: u32 = elf::R_AARCH64_CALL26.0;
const R_AARCH64_JUMP26: u32 = elf::R_AARCH64_JUMP26.0;
const R_AARCH64_ADR_GOT_PAGE: u32 = elf::R_AARCH64_ADR_GOT_PAGE.0;
const R_AARCH64_LD64_GOT_LO12_NC: u32 = elf::R_AARCH64_LD64_GOT_LO12_NC.0;
const R_AARCH64_ABS64: u32 = elf::R_AARCH64_ABS64.0;

fn elf_use(arch: Arch, r_type: u32) -> Result<Use, String> {
    Ok(match arch {
        Arch::X86_64 => match r_type {
            R_X86_64_PLT32 | R_X86_64_PC32 => Use::Branch,
            R_X86_64_GOTPCREL | R_X86_64_GOTPCRELX | R_X86_64_REX_GOTPCRELX => Use::Pointer,
            R_X86_64_64 => Use::Word,
            r if r == elf::R_X86_64_PC64.0 => Use::Distance,
            other => return refuse(format_args!("x86-64 relocation type {other}")),
        },
        Arch::Aarch64 => match r_type {
            R_AARCH64_CALL26 | R_AARCH64_JUMP26 => Use::Branch,
            R_AARCH64_ADR_GOT_PAGE => Use::Pointer,
            R_AARCH64_LD64_GOT_LO12_NC => Use::PointerLow,
            r if r == elf::R_AARCH64_ADR_PREL_PG_HI21.0 => Use::Direct(Kind::PageData),
            r if r == elf::R_AARCH64_ADD_ABS_LO12_NC.0 => Use::Direct(Kind::Low12AddData),
            r if [
                elf::R_AARCH64_LDST8_ABS_LO12_NC,
                elf::R_AARCH64_LDST16_ABS_LO12_NC,
                elf::R_AARCH64_LDST32_ABS_LO12_NC,
                elf::R_AARCH64_LDST64_ABS_LO12_NC,
                elf::R_AARCH64_LDST128_ABS_LO12_NC,
            ]
            .iter()
            .any(|kind| kind.0 == r) =>
            {
                Use::Direct(Kind::Low12LoadData)
            }
            R_AARCH64_ABS64 => Use::Word,
            r if r == elf::R_AARCH64_PREL64.0 => Use::Distance,
            other => return refuse(format_args!("aarch64 relocation type {other}")),
        },
    })
}

impl member::Reloc {
    pub(super) fn decode(&self, arch: Arch, section: &Section) -> Result<(Use, i64), String> {
        use object::macho::*;
        match self.flags() {
            RelocationFlags::Elf { r_type } => Ok((elf_use(arch, r_type.0)?, self.addend)),
            RelocationFlags::MachO {
                r_type,
                r_pcrel,
                r_length,
            } => {
                let bytes = section
                    .bytes()?
                    .get(self.site as usize..)
                    .ok_or("relocation outside section")?;
                if (r_type, r_pcrel, r_length) == (ARM64_RELOC_UNSIGNED, false, 3) {
                    let field = bytes.first_chunk().ok_or("short Mach-O address word")?;
                    return Ok((
                        Use::Word,
                        i64::from_le_bytes(*field).wrapping_add(self.addend),
                    ));
                }
                let field = bytes.first_chunk().ok_or("short Mach-O instruction")?;
                let word = u32::from_le_bytes(*field);
                let (kind, implicit) = match (r_type, r_pcrel, r_length) {
                    (ARM64_RELOC_BRANCH26, true, 2) => {
                        (Use::Branch, i64::from(((word << 6) as i32) >> 4))
                    }
                    (ARM64_RELOC_GOT_LOAD_PAGE21, true, 2) => (Use::Pointer, 0),
                    (ARM64_RELOC_GOT_LOAD_PAGEOFF12, false, 2) => (Use::PointerLow, 0),
                    (ARM64_RELOC_PAGE21, true, 2) => {
                        let imm = ((word >> 5) & 0x7ffff) << 2 | ((word >> 29) & 3);
                        (
                            Use::Direct(Kind::PageData),
                            (i64::from(imm) << 43 >> 43) << 12,
                        )
                    }
                    (ARM64_RELOC_PAGEOFF12, false, 2) if word & 0x7fc0_0000 == 0x1100_0000 => (
                        Use::Direct(Kind::Low12AddData),
                        i64::from((word >> 10) & 0xfff),
                    ),
                    (ARM64_RELOC_PAGEOFF12, false, 2) if word & 0x3b00_0000 == 0x3900_0000 => {
                        let scale = if word & 0xc480_0000 == 0x0480_0000 {
                            4
                        } else {
                            word >> 30
                        };
                        (
                            Use::Direct(Kind::Low12LoadData),
                            i64::from((word >> 10) & 0xfff) << scale,
                        )
                    }
                    _ => {
                        return refuse(format_args!(
                            "unsupported Mach-O relocation {:?} at {:#x}",
                            self.flags(),
                            self.site
                        ));
                    }
                };
                Ok((kind, self.addend + implicit))
            }
            flags => refuse(format_args!("relocation {flags:?}")),
        }
    }
}

/// For a data word S - B + A, bases in the same band cancel. A text
/// address measured from data needs the loader's T - D at publication.
pub(super) fn write_word(
    at: &Placement,
    target: Target,
    base: Option<Target>,
    addend: i64,
    site: u64,
    field: &mut [u8],
    fixups: &mut Vec<Fixup>,
) -> Result<(), String> {
    let coordinate = |target| -> Result<(Option<Band>, u64), String> {
        match target {
            Target::Absolute(n) => Ok((None, n)),
            Target::Place(..) => at.place(target).map(|(band, n)| (Some(band), n)),
            Target::Import(_) => refuse("an import address in a data word"),
        }
    };
    let (to, value) = coordinate(target)?;
    let (from, origin) = coordinate(base.unwrap_or(Target::Absolute(0)))?;
    let distance = value.wrapping_sub(origin).wrapping_add_signed(addend);
    let (kind, offset) = match (to, from) {
        (Some(Band::Text), None) => (Kind::Abs64Text, distance),
        (Some(Band::Data), None) => (Kind::Abs64Data, distance),
        (Some(Band::Text), Some(Band::Data)) => (Kind::Rel64Text, distance.wrapping_add(site)),
        _ if to == from => {
            field.copy_from_slice(&distance.to_le_bytes());
            return Ok(());
        }
        _ => return refuse("an unrepresentable module address difference"),
    };
    fixups.push(Fixup {
        site: offset32(site, "data")?,
        kind,
        bias: 0,
        addend: offset as i64,
    });
    Ok(())
}

impl Link<'_> {
    pub(super) fn resolve_relocation(
        &self,
        arch: Arch,
        part: Part,
        section: &Section,
        relocation: &member::Reloc,
    ) -> Result<Reference, String> {
        let site = relocation.site;
        let (kind, mut addend) = relocation.decode(arch, section)?;
        let subtract = relocation
            .subtractor()
            .map(|index| self.resolve(part.0, index, 0))
            .transpose()?;
        let target = match relocation.target() {
            RelocationTarget::Symbol(symbol) => {
                // Absolute words and ELF S+A-P include A in the symbol's offset.
                let offset = if matches!(kind, Use::Word | Use::Distance) && subtract.is_none() {
                    std::mem::take(&mut addend)
                } else {
                    0
                };
                self.resolve(part.0, symbol, offset)?
            }
            RelocationTarget::Section(index) if matches!(kind, Use::Word) && subtract.is_none() => {
                // A non-external Mach-O pointer contains the input address of its target.
                let home = self.objects[part.0].section(index.0)?;
                let offset = (addend as u64)
                    .checked_sub(home.address)
                    .ok_or("pointer before its input section")?;
                addend = 0;
                Target::Place((part.0, index.0), offset)
            }
            _ => return refuse("unsupported section-relative relocation"),
        };
        let takes_address = match arch {
            Arch::X86_64 => relocation.rip_load() && matches!(target, Target::Place(..)),
            Arch::Aarch64 => false,
        };
        Ok(Reference {
            part,
            site,
            kind,
            target,
            addend,
            subtract,
            takes_address,
        })
    }
}

impl Placement {
    /// Write one resolved relocation into the bands.
    pub(super) fn apply(
        &self,
        arch: Arch,
        objects: &[Arc<LinkMember>],
        slots: u64,
        reference: &Reference,
        out: &mut Bands<'_>,
    ) -> Result<(), String> {
        let Reference {
            part,
            site,
            kind,
            target,
            addend,
            subtract,
            takes_address,
        } = *reference;
        let band = self.bands[&part];
        let at = self.starts[&part] + site;
        let field = match band {
            Band::Text => at as usize,
            Band::Data => (at - slots) as usize,
        };
        match (kind, target) {
            (Use::Word, Target::Import(import)) if subtract.is_none() => {
                // Only a slab link keeps such a word (`link_core` refuses it for a pack).
                out.words.push(hirsel_mod::slab::Word {
                    site: offset32(at, "data")?,
                    import: self.rows[&import],
                    addend,
                });
            }
            (Use::Word | Use::Distance, _) => {
                let base = if kind == Use::Distance {
                    Some(Target::Place(part, site))
                } else {
                    subtract
                };
                write_word(
                    self,
                    target,
                    base,
                    addend,
                    at,
                    &mut out.data[field..field + 8],
                    out.data_fixups,
                )?;
            }
            (Use::Direct(kind), _) => {
                let (to, offset) = self.place(target)?;
                match to {
                    Band::Data => out.text_fixups.push(Fixup {
                        site: offset32(at, "text")?,
                        kind,
                        bias: 0,
                        addend: data_target(
                            offset,
                            addend,
                            0,
                            slots + out.data.len() as u64,
                            "AArch64 local-data",
                        )?,
                    }),
                    Band::Text => {
                        // With T on a 4 KiB boundary, ADRP page differences and
                        // low-12 fields inside text are independent of T.
                        *out.text_align = (*out.text_align).max(4096);
                        let target = offset
                            .checked_add_signed(addend)
                            .filter(|&n| n <= out.text.len() as u64)
                            .ok_or("AArch64 local address outside text")?;
                        let word: &mut [u8; 4] =
                            (&mut out.text[field..field + 4]).try_into().unwrap();
                        *word = kind
                            .patch_aarch64(u32::from_le_bytes(*word), at, target)
                            .ok_or("invalid AArch64 local-text instruction or address")?
                            .to_le_bytes();
                    }
                }
            }
            (Use::Branch, _) => {
                let (to, offset) = match target {
                    Target::Import(row) => (Band::Text, self.row_stubs[&row]),
                    other => self.place(other)?,
                };
                match (to, arch) {
                    (Band::Data, Arch::X86_64) => {
                        // x86-64 PIC `R_X86_64_PC32` addressing local data (`[rip + disp32]`).
                        // `S + A - P = (D + offset + addend + bias) - (T + at + bias)`.
                        let section = objects[part.0].section(part.1)?;
                        let fields: &[(u64, u8)] = match out.cold_rip_fields.as_deref_mut() {
                            Some(slot) => match slot {
                                Some(fields) => fields,
                                None => slot.insert(section.compute_rip_fields()?),
                            },
                            None => section.rip_fields()?,
                        };
                        let bias = fields
                            .binary_search_by_key(&site, |&(field, _)| field)
                            .ok()
                            .map(|pos| fields[pos].1)
                            .ok_or("PC32 is not a RIP-relative displacement")?;
                        out.text_fixups.push(Fixup {
                            site: offset32(at, "text")?,
                            kind: Kind::Rel32Data,
                            bias,
                            addend: data_target(
                                offset,
                                addend,
                                bias,
                                slots + out.data.len() as u64,
                                "PC32",
                            )?,
                        });
                        return Ok(());
                    }
                    (Band::Data, Arch::Aarch64) => return refuse("a branch into data"),
                    (Band::Text, Arch::X86_64) => {
                        let distance = i128::from(offset) + i128::from(addend) - i128::from(at);
                        let Ok(value) = i32::try_from(distance) else {
                            return refuse("a branch farther than 2 GiB");
                        };
                        out.text[field..field + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    (Band::Text, Arch::Aarch64) => {
                        let distance = i128::from(offset) + i128::from(addend) - i128::from(at);
                        if distance % 4 != 0 || !(-(1 << 27)..1 << 27).contains(&distance) {
                            return refuse("a branch farther than 128 MiB");
                        }
                        let word =
                            u32::from_le_bytes(out.text[field..field + 4].try_into().unwrap());
                        let word = word & 0xfc00_0000 | (distance >> 2) as u32 & 0x03ff_ffff;
                        out.text[field..field + 4].copy_from_slice(&word.to_le_bytes());
                    }
                }
            }
            (Use::Pointer | Use::PointerLow, _) => {
                let fixed = offset32(at, "text")?;
                let x86 = match arch {
                    Arch::X86_64 => true,
                    Arch::Aarch64 => false,
                };
                let bias = match u8::try_from(-i128::from(addend)) {
                    Ok(bias) if x86 && (4..=8).contains(&bias) => bias,
                    Ok(0) if !x86 => 0,
                    _ => return refuse("a pointer load's addend"),
                };
                if takes_address {
                    let (to, offset) = self.place(target)?;
                    out.text[field - 2] = 0x8d;
                    match to {
                        Band::Text => {
                            let distance = offset as i64 - (at as i64 + i64::from(bias));
                            let Ok(value) = i32::try_from(distance) else {
                                return refuse("code farther than 2 GiB");
                            };
                            out.text[field..field + 4].copy_from_slice(&value.to_le_bytes());
                        }
                        Band::Data => out.text_fixups.push(Fixup {
                            site: fixed,
                            kind: Kind::Rel32Data,
                            bias,
                            addend: offset as i64,
                        }),
                    }
                } else {
                    out.text_fixups.push(Fixup {
                        site: fixed,
                        kind: match (x86, kind) {
                            (true, _) => Kind::Rel32Data,
                            (false, Use::Pointer) => Kind::PageData,
                            (false, _) => Kind::Low12LoadData,
                        },
                        bias,
                        addend: self.slot(target) as i64,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Decode the original executable section. ELF function symbols can omit private
/// helpers. Restart at known function boundaries so padding before a symbol
/// cannot change the decoding of that function.
pub(super) fn x86_rip_fields(code: &[u8], boundaries: BTreeSet<usize>) -> Box<[(u64, u8)]> {
    use iced_x86::{Decoder, DecoderOptions, Register};
    let mut fields = Vec::new();
    let mut start = 0;
    for end in boundaries.iter().copied().chain([code.len()]) {
        let mut decoder =
            Decoder::with_ip(64, &code[start..end], start as u64, DecoderOptions::NONE);
        while decoder.can_decode() {
            let instruction = decoder.decode();
            if instruction.memory_base() == Register::RIP {
                let offsets = decoder.get_constant_offsets(&instruction);
                if offsets.displacement_size() == 4 {
                    let field = instruction.ip() + offsets.displacement_offset() as u64;
                    let bias = instruction.next_ip() - field;
                    if (4..=8).contains(&bias) {
                        fields.push((field, bias as u8));
                    }
                }
            }
        }
        start = end;
    }
    debug_assert!(fields.windows(2).all(|w| w[0].0 < w[1].0));
    fields.into_boxed_slice()
}

/// A closed fixup names a data byte or the one-past address. Use wide
/// arithmetic so even the extreme ELF addends receive a module diagnostic.
fn data_target(
    offset: u64,
    addend: i64,
    bias: u8,
    length: u64,
    reloc: &str,
) -> Result<i64, String> {
    let target = i128::from(offset) + i128::from(addend) + i128::from(bias);
    if !(0..=i128::from(length)).contains(&target) {
        return refuse(format_args!(
            "{reloc} target {target} outside data of length {length}"
        ));
    }
    i64::try_from(target).map_err(|_| format!("{reloc} target exceeds a signed module addend"))
}
