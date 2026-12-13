//! Stripping a linked executable's symbol table and optional non-allocatable debug sections.
use super::NativeStop;
use crate::native_debug::detached::ImageBytes;
use std::path::Path;

/// Strip `.symtab` (and its linked non-allocatable `.strtab` / `SHT_SYMTAB_SHNDX`)
/// from a linked ELF64 little-endian executable while preserving every program
/// header and allocatable section. Keep non-allocatable debug only on request.
/// The stripped image goes to an unnamed file in `scratch` and is mapped back,
/// so stripping never copies the image into the heap
/// (docs/implementation/release-memory.md). An image with nothing to strip is
/// returned as it is.
pub(crate) fn strip_elf_metadata(
    image: ImageBytes,
    keep_embedded_debug: bool,
    scratch: &Path,
) -> Result<ImageBytes, NativeStop> {
    let bytes: &[u8] = &image;
    const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const EHDR_SIZE: usize = 64;
    const SHDR_SIZE: usize = 64;
    const SHT_SYMTAB: u32 = 2;
    const SHT_STRTAB: u32 = 3;
    const SHT_NOBITS: u32 = 8;
    const SHT_SYMTAB_SHNDX: u32 = 18;
    const SHF_ALLOC: u64 = 0x2;
    const SHF_INFO_LINK: u64 = 0x40;
    const SHN_LORESERVE: usize = 0xff00;
    const SHN_XINDEX: u16 = 0xffff;
    const PN_XNUM: u16 = 0xffff;

    let fail = |msg: &str| NativeStop::Link(format!("strip ELF symtab: {msg}"));
    let u16_at = |buf: &[u8], at: usize| -> Result<u16, NativeStop> {
        let slice: [u8; 2] = buf
            .get(at..at + 2)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u16::from_le_bytes(slice))
    };
    let u32_at = |buf: &[u8], at: usize| -> Result<u32, NativeStop> {
        let slice: [u8; 4] = buf
            .get(at..at + 4)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u32::from_le_bytes(slice))
    };
    let u64_at = |buf: &[u8], at: usize| -> Result<u64, NativeStop> {
        let slice: [u8; 8] = buf
            .get(at..at + 8)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u64::from_le_bytes(slice))
    };

    if bytes.len() < EHDR_SIZE
        || &bytes[..4] != ELF_MAGIC
        || bytes[4] != ELFCLASS64
        || bytes[5] != ELFDATA2LSB
    {
        return Err(fail("expected 64-bit little-endian ELF"));
    }

    let phoff = usize::try_from(u64_at(bytes, 32)?).map_err(|_| fail("phoff overflow"))?;
    let shoff = usize::try_from(u64_at(bytes, 40)?).map_err(|_| fail("shoff overflow"))?;
    let phentsize = usize::from(u16_at(bytes, 54)?);
    let raw_phnum = u16_at(bytes, 56)?;
    let shentsize = usize::from(u16_at(bytes, 58)?);
    let raw_shnum = u16_at(bytes, 60)?;
    let raw_shstrndx = u16_at(bytes, 62)?;

    if shoff == 0 || (raw_shnum == 0 && bytes.len() < shoff.saturating_add(SHDR_SIZE)) {
        return Ok(image);
    }
    if shentsize != SHDR_SIZE {
        return Err(fail("unexpected section header size"));
    }
    let shdr0 = bytes
        .get(shoff..shoff + SHDR_SIZE)
        .ok_or_else(|| fail("truncated section header 0"))?;
    let shnum = if raw_shnum == 0 {
        usize::try_from(u64_at(shdr0, 32)?).map_err(|_| fail("shnum overflow"))?
    } else {
        usize::from(raw_shnum)
    };
    if shnum == 0 {
        return Ok(image);
    }
    let shstrndx = if raw_shstrndx == SHN_XINDEX {
        usize::try_from(u32_at(shdr0, 40)?).map_err(|_| fail("shstrndx overflow"))?
    } else {
        usize::from(raw_shstrndx)
    };
    let phnum = if raw_phnum == PN_XNUM {
        usize::try_from(u32_at(shdr0, 44)?).map_err(|_| fail("phnum overflow"))?
    } else {
        usize::from(raw_phnum)
    };

    let sh_table_end = shoff
        .checked_add(
            shnum
                .checked_mul(SHDR_SIZE)
                .ok_or_else(|| fail("section header table overflow"))?,
        )
        .ok_or_else(|| fail("section header table overflow"))?;
    if sh_table_end > bytes.len() {
        return Err(fail("section header table out of bounds"));
    }

    struct Section {
        raw: [u8; SHDR_SIZE],
        sh_type: u32,
        sh_flags: u64,
        sh_offset: usize,
        sh_size: usize,
        sh_link: u32,
        sh_info: u32,
        sh_addralign: usize,
    }

    let mut sections = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let start = shoff + i * SHDR_SIZE;
        let raw: [u8; SHDR_SIZE] = bytes[start..start + SHDR_SIZE].try_into().unwrap();
        sections.push(Section {
            sh_type: u32_at(&raw, 4)?,
            sh_flags: u64_at(&raw, 8)?,
            sh_offset: usize::try_from(u64_at(&raw, 24)?)
                .map_err(|_| fail("sh_offset overflow"))?,
            sh_size: usize::try_from(u64_at(&raw, 32)?).map_err(|_| fail("sh_size overflow"))?,
            sh_link: u32_at(&raw, 40)?,
            sh_info: u32_at(&raw, 44)?,
            sh_addralign: usize::try_from(u64_at(&raw, 48)?)
                .map_err(|_| fail("sh_addralign overflow"))?,
            raw,
        });
    }

    let section_names = if !keep_embedded_debug && shstrndx != 0 {
        let names = sections
            .get(shstrndx)
            .ok_or_else(|| fail("shstrndx out of bounds"))?;
        let end = names
            .sh_offset
            .checked_add(names.sh_size)
            .ok_or_else(|| fail("section name table overflow"))?;
        bytes
            .get(names.sh_offset..end)
            .ok_or_else(|| fail("section name table out of bounds"))?
    } else {
        &[]
    };
    let mut remove = vec![false; shnum];
    for i in 1..shnum {
        let sec = &sections[i];
        if (sec.sh_flags & SHF_ALLOC) != 0 {
            continue;
        }
        let name_offset = u32_at(&sec.raw, 0)? as usize;
        if section_names
            .get(name_offset..)
            .is_some_and(|name| name.starts_with(b".debug_") || name.starts_with(b".zdebug_"))
        {
            remove[i] = true;
        }
        if sec.sh_type == SHT_SYMTAB || sec.sh_type == SHT_SYMTAB_SHNDX {
            remove[i] = true;
            if sec.sh_type == SHT_SYMTAB {
                let link = sec.sh_link as usize;
                if link > 0
                    && link < shnum
                    && link != shstrndx
                    && sections[link].sh_type == SHT_STRTAB
                    && (sections[link].sh_flags & SHF_ALLOC) == 0
                {
                    remove[link] = true;
                }
            }
        }
    }
    if !remove.iter().any(|&drop| drop) {
        return Ok(image);
    }

    let mut alloc_end = EHDR_SIZE;
    if phnum > 0 {
        if phentsize < 40 {
            return Err(fail("unexpected program header size"));
        }
        let ph_table_end = phoff
            .checked_add(
                phnum
                    .checked_mul(phentsize)
                    .ok_or_else(|| fail("program header table overflow"))?,
            )
            .ok_or_else(|| fail("program header table overflow"))?;
        if ph_table_end > bytes.len() {
            return Err(fail("program header table out of bounds"));
        }
        alloc_end = alloc_end.max(ph_table_end);
        for i in 0..phnum {
            let at = phoff + i * phentsize;
            let p_offset =
                usize::try_from(u64_at(bytes, at + 8)?).map_err(|_| fail("p_offset overflow"))?;
            let p_filesz =
                usize::try_from(u64_at(bytes, at + 32)?).map_err(|_| fail("p_filesz overflow"))?;
            let end = p_offset
                .checked_add(p_filesz)
                .ok_or_else(|| fail("segment end overflow"))?;
            if end > bytes.len() {
                return Err(fail("segment out of bounds"));
            }
            alloc_end = alloc_end.max(end);
        }
    }
    for (i, sec) in sections.iter().enumerate().skip(1) {
        if (sec.sh_flags & SHF_ALLOC) != 0 && sec.sh_type != SHT_NOBITS {
            let end = sec
                .sh_offset
                .checked_add(sec.sh_size)
                .ok_or_else(|| fail("section end overflow"))?;
            if end > bytes.len() {
                return Err(fail("allocatable section out of bounds"));
            }
            alloc_end = alloc_end.max(end);
        } else if remove[i] && sec.sh_offset < alloc_end {
            return Err(fail("symbol table overlaps mapped segments"));
        }
    }

    let mut remap = vec![None; shnum];
    let mut kept_indices = Vec::with_capacity(shnum);
    for (old, &drop) in remove.iter().enumerate() {
        if !drop {
            remap[old] = Some(kept_indices.len());
            kept_indices.push(old);
        }
    }
    let new_shstrndx = if shstrndx == 0 {
        0
    } else {
        remap
            .get(shstrndx)
            .and_then(|&idx| idx)
            .ok_or_else(|| fail("missing section header string table"))?
    };

    let mut out = Stripped::new(scratch)?;
    out.write(&bytes[..alloc_end])?;

    let mut new_shdrs: Vec<[u8; SHDR_SIZE]> = Vec::with_capacity(kept_indices.len());
    for &old in &kept_indices {
        let sec = &sections[old];
        let mut raw = sec.raw;
        if old > 0 {
            if sec.sh_link != 0 {
                let target = sec.sh_link as usize;
                let mapped = remap
                    .get(target)
                    .and_then(|&idx| idx)
                    .ok_or_else(|| fail("kept section links to stripped symtab"))?;
                raw[40..44].copy_from_slice(&(mapped as u32).to_le_bytes());
            }
            if (sec.sh_flags & SHF_INFO_LINK) != 0 && sec.sh_info != 0 {
                let target = sec.sh_info as usize;
                let mapped = remap
                    .get(target)
                    .and_then(|&idx| idx)
                    .ok_or_else(|| fail("kept section sh_info links to stripped symtab"))?;
                raw[44..48].copy_from_slice(&(mapped as u32).to_le_bytes());
            }
            if sec.sh_type != SHT_NOBITS && (sec.sh_flags & SHF_ALLOC) == 0 {
                let end = sec
                    .sh_offset
                    .checked_add(sec.sh_size)
                    .ok_or_else(|| fail("non-alloc section end overflow"))?;
                if end > bytes.len() {
                    return Err(fail("non-alloc section out of bounds"));
                }
                if sec.sh_offset >= alloc_end {
                    let align = sec.sh_addralign.max(1);
                    if align.is_power_of_two() {
                        let rem = out.len() % align;
                        if rem != 0 {
                            out.zeros(align - rem)?;
                        }
                    }
                    let new_offset = out.len() as u64;
                    out.write(&bytes[sec.sh_offset..end])?;
                    raw[24..32].copy_from_slice(&new_offset.to_le_bytes());
                } else if end > alloc_end {
                    return Err(fail("non-alloc section straddles mapped segments"));
                }
            }
        }
        new_shdrs.push(raw);
    }

    let rem = out.len() % 8;
    if rem != 0 {
        out.zeros(8 - rem)?;
    }
    let mut header = [0; EHDR_SIZE];
    header.copy_from_slice(&bytes[..EHDR_SIZE]);
    let new_shoff = out.len() as u64;
    let new_shnum = new_shdrs.len();
    if new_shnum >= SHN_LORESERVE {
        header[60..62].copy_from_slice(&0u16.to_le_bytes());
        new_shdrs[0][32..40].copy_from_slice(&(new_shnum as u64).to_le_bytes());
    } else {
        header[60..62].copy_from_slice(&(new_shnum as u16).to_le_bytes());
        new_shdrs[0][32..40].copy_from_slice(&0u64.to_le_bytes());
    }
    if new_shstrndx >= SHN_LORESERVE {
        header[62..64].copy_from_slice(&SHN_XINDEX.to_le_bytes());
        new_shdrs[0][40..44].copy_from_slice(&(new_shstrndx as u32).to_le_bytes());
    } else {
        header[62..64].copy_from_slice(&(new_shstrndx as u16).to_le_bytes());
        new_shdrs[0][40..44].copy_from_slice(&0u32.to_le_bytes());
    }
    header[40..48].copy_from_slice(&new_shoff.to_le_bytes());
    for shdr in &new_shdrs {
        out.write(shdr)?;
    }
    Ok(out.finish(&header)?)
}

struct Stripped {
    file: std::io::BufWriter<std::fs::File>,
    len: usize,
}

impl Stripped {
    fn new(scratch: &Path) -> std::io::Result<Self> {
        Ok(Self {
            file: std::io::BufWriter::new(tempfile::tempfile_in(scratch)?),
            len: 0,
        })
    }

    fn len(&self) -> usize {
        self.len
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;
        self.file.write_all(bytes)?;
        self.len += bytes.len();
        Ok(())
    }

    fn zeros(&mut self, len: usize) -> std::io::Result<()> {
        use std::io::Read as _;
        let copied = std::io::copy(&mut std::io::repeat(0).take(len as u64), &mut self.file)?;
        self.len += len;
        debug_assert_eq!(copied, len as u64);
        Ok(())
    }

    fn finish(self, header: &[u8]) -> std::io::Result<ImageBytes> {
        use std::io::{Seek as _, Write as _};
        let mut file = self.file.into_inner().map_err(|error| error.into_error())?;
        file.seek(std::io::SeekFrom::Start(0))?;
        file.write_all(header)?;
        ImageBytes::map_file(&file)
    }
}
