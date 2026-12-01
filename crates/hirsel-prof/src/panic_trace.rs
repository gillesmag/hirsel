use std::fmt;

use object::{BinaryFormat, Object, ObjectKind};

use crate::capture::SymbolSource;
use crate::image::{Image, Symbolized};
use crate::profile::Result;

/// A physical return PC with its source locations, innermost inline first.
pub struct PanicFrame {
    index: u64,
    pc: u64,
    locations: Vec<Symbolized>,
}

impl fmt::Display for PanicFrame {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            index,
            pc,
            locations,
        } = self;
        if locations.is_empty() {
            return write!(out, "{index:4}: {pc:#018x} [outside executable]");
        }
        for (i, location) in locations.iter().enumerate() {
            if i != 0 {
                writeln!(out)?;
            }
            let inline = if location.inlined { " [inlined]" } else { "" };
            let function = location.function.as_ref().map_or("?", |f| &f.name);
            let file = location.file.as_deref().unwrap_or("?");
            write!(out, "{index:4}: {pc:#018x}{inline} {function} at {file}:")?;
            match location.line {
                Some(line) => write!(out, "{line}")?,
                None => out.write_str("?")?,
            }
        }
        Ok(())
    }
}

/// Read raw backtraces from a saved native panic log, without executing the
/// image. Resolve debug data only after checking the log's image identity.
/// `symbols` must supply DWARF verified against `bytes`.
pub fn symbolize_panic(
    trace: &str,
    bytes: &[u8],
    symbols: impl FnOnce() -> std::io::Result<SymbolSource>,
) -> Result<Vec<PanicFrame>> {
    let object = object::File::parse(bytes)?;
    if !matches!(object.format(), BinaryFormat::Elf | BinaryFormat::MachO)
        || !matches!(object.kind(), ObjectKind::Executable | ObjectKind::Dynamic)
        || !matches!(
            object.architecture(),
            object::Architecture::X86_64 | object::Architecture::Aarch64
        )
        || !object.is_little_endian()
    {
        return Err(
            "prof symbolize requires a little-endian x86-64 or AArch64 ELF or Mach-O executable"
                .into(),
        );
    }
    let macho = object.format() == BinaryFormat::MachO;
    let (prefix, tag, id) = if macho {
        (
            "executable uuid: ",
            "UUID",
            object
                .mach_uuid()?
                .map(|id| hirsel_core_ids::hex::encode(&id)),
        )
    } else {
        (
            "executable build-id: ",
            "build ID",
            object.build_id()?.map(hirsel_core_ids::hex::encode),
        )
    };
    let id = id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("executable has no {tag}"))?;
    let mut raw = Vec::new();
    let mut lines = trace.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line != "stack backtrace:" {
            continue;
        }
        let (actual, bias) = lines
            .next()
            .and_then(|line| line.strip_prefix(prefix))
            .and_then(|line| line.split_once(" load bias: "))
            .ok_or_else(|| format!("panic backtrace is missing executable {tag} or load bias"))?;
        if !actual.eq_ignore_ascii_case(&id) {
            return Err(format!("panic {tag} does not match the executable").into());
        }
        let bias = hex_address(bias).ok_or("invalid panic executable load bias")?;
        // dyld prints its signed slide as a pointer-sized hexadecimal value.
        let bias = if macho {
            i128::from(bias as i64)
        } else {
            i128::from(bias)
        };
        let start = raw.len();
        while let Some((index, pc)) = lines.peek().and_then(|line| trace_frame(line)) {
            lines.next();
            raw.push((index, pc?, bias));
        }
        if raw.len() == start {
            return Err("panic backtrace has no raw frames".into());
        }
    }
    if raw.is_empty() {
        return Err("log has no native panic backtrace; capture with RUST_BACKTRACE=full".into());
    }

    let image = Image::from_object(&object, bytes, symbols()?, true)?;
    raw.into_iter()
        .map(|(index, pc, bias)| {
            // The return PC names the instruction after the call. Probe the
            // final byte of the call, and never resolve PCs in other images.
            let address = u64::try_from(i128::from(pc) - bias - 1).ok();
            let locations = match address.filter(|&addr| image.contains_code(addr)) {
                Some(address) => image.frames(address)?,
                None => Vec::new(),
            };
            Ok(PanicFrame {
                index,
                pc,
                locations,
            })
        })
        .collect()
}

fn trace_frame(line: &str) -> Option<(u64, Result<u64>)> {
    let (index, pc) = line.split_once(':')?;
    let index = index.parse().ok()?;
    let pc = hex_address(pc.trim())
        .ok_or_else(|| format!("invalid return PC for panic frame {index}").into());
    Some((index, pc))
}

fn hex_address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}
