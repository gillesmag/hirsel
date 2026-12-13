use crate::{Corrupt, Cursor, put_bytes, put_varint};
use hirsel_core_ids::launch::{Metadata, exchange::valid_birth};

const DESCRIBE: u8 = 1;
const MANAGED: u8 = 2;
const WAKE: u8 = 4;
const EXPLICIT: u8 = 8;
const WITNESS: u8 = 16;
const BIRTH: u8 = 32;
const CORES: u8 = 64;

pub fn write_launch(
    out: &mut Vec<u8>,
    launch: &Metadata,
    managed: bool,
    build: &[u8; 32],
) -> Result<(), &'static str> {
    let birth = match launch.caller_birth() {
        None => None,
        Some(_) if !managed => return Err("a caller birth outside a managed launch has no tape"),
        Some(name) => Some(
            <[u8; 41]>::try_from(name.as_bytes())
                .ok()
                .filter(valid_birth)
                .ok_or("the launch's caller birth is not a PlaceKey")?,
        ),
    };
    out.push(
        u8::from(launch.is_describe())
            | (u8::from(managed) * MANAGED)
            | (u8::from(launch.is_wake()) * WAKE)
            | (u8::from(launch.n_place_explicit()) * EXPLICIT)
            | (u8::from(launch.witness().is_some()) * WITNESS)
            | (u8::from(birth.is_some()) * BIRTH)
            | (u8::from(launch.cores() != 0) * CORES),
    );
    if managed {
        put_bytes(out, &launch.serving_fields());
    } else {
        for bytes in [launch.digest(), launch.target().as_bytes()] {
            put_varint(out, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
        out.extend_from_slice(&launch.n_place().to_le_bytes());
        if launch.is_wake() {
            out.extend_from_slice(&launch.idle_ms().to_le_bytes());
        }
        if let Some(version) = launch.witness() {
            out.extend_from_slice(&version.to_le_bytes());
        }
    }
    if let Some(birth) = birth {
        out.extend_from_slice(&birth);
    }
    out.extend_from_slice(&launch.foreign.wasm_stack.to_le_bytes());
    if launch.cores() != 0 {
        put_varint(out, u64::from(launch.cores()));
    }
    out.extend_from_slice(build);
    Ok(())
}

pub fn read_launch(arg: &[u8], revision: [u8; 32]) -> Result<(Metadata, bool, [u8; 32]), Corrupt> {
    let mut c = Cursor::new(arg);
    for _ in 0..c.varint()? {
        c.bytes()?;
    }
    let flags = c.u8()?;
    let has = |bit: u8| flags & bit != 0;
    if !matches!(
        flags & !(EXPLICIT | WITNESS | BIRTH | CORES),
        0 | 1 | 2 | 4 | 6
    ) || has(WITNESS) && !has(WAKE)
        || has(BIRTH) && !has(MANAGED)
    {
        return Err(Corrupt);
    }
    let mut launch = if has(MANAGED) {
        let launch = Metadata::from_serving_fields(c.bytes()?).ok_or(Corrupt)?;
        if launch.is_wake() != has(WAKE)
            || launch.n_place_explicit() != has(EXPLICIT)
            || launch.witness().is_some() != has(WITNESS)
        {
            return Err(Corrupt);
        }
        launch
    } else {
        let digest = match c.bytes()? {
            [] => None,
            bytes => Some(bytes.try_into().map_err(|_| Corrupt)?),
        };
        let target = std::str::from_utf8(c.bytes()?).map_err(|_| Corrupt)?;
        let n_place = u64::from_le_bytes(c.fixed()?);
        let mut launch = Metadata::embedded(digest, target, n_place, has(DESCRIBE))
            .with_launch_identity(Some(revision), has(EXPLICIT));
        if has(WAKE) {
            launch = launch.with_wake(u64::from_le_bytes(c.fixed()?));
        }
        if has(WITNESS) {
            launch = launch.with_witness(Some(u64::from_le_bytes(c.fixed()?)));
        }
        launch
    };
    if has(BIRTH) {
        let birth: [u8; 41] = c.fixed()?;
        if !valid_birth(&birth) {
            return Err(Corrupt);
        }
        let name = String::from_utf8(birth.to_vec()).map_err(|_| Corrupt)?;
        launch = launch.with_caller_birth(Some(name));
    }
    launch.foreign.wasm_stack = hirsel_core_ids::foreign_settings::WASM_STACK
        .check(u64::from_le_bytes(c.fixed()?))
        .map_err(|_| Corrupt)?;
    if has(CORES) {
        let cores = u32::try_from(c.varint()?).map_err(|_| Corrupt)?;
        if cores == 0 {
            return Err(Corrupt);
        }
        launch = launch.with_cores(cores);
    }
    let build = c.fixed()?;
    if !c.done() {
        return Err(Corrupt);
    }
    Ok((launch, has(MANAGED), build))
}
