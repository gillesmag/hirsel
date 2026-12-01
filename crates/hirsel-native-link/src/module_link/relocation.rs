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
        match self.flags {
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
                            self.flags, self.site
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
