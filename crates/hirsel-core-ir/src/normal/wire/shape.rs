use super::*;

use hirsel_core_layout::show::{Hint, Presentation};
record!(Presentation { value, fields });
impl Wire for Hint {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        match self {
            Self::Layout => 0u8.write(out),
            Self::String => 1u8.write(out),
            Self::Fixed(text) => {
                2u8.write(out);
                text.write(out);
            }
            Self::Element(hint) => {
                3u8.write(out);
                hint.write(out);
            }
        }
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(match u8::read(input)? {
            0 => Self::Layout,
            1 => Self::String,
            2 => Self::Fixed(Wire::read(input)?),
            3 => Self::Element(Wire::read(input)?),
            _ => return Err(invalid("invalid value presentation")),
        })
    }
}
impl Wire for Shape {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            name,
            presentation,
            repr,
            carried,
            body,
            finalizer,
            clone,
            codec,
            key_codec,
            grant,
            send,
            held,
        } = self;
        name.write(out);
        repr.write(out);
        carried.write(out);
        body.write(out);
        if out.closure {
            finalizer.write(out);
            clone.write(out);
            write_codecs(codec, key_codec, out);
            grant.write(out);
            // Diagnostics belong to the checked body. Closure identity names
            // the underlying type and does not depend on its presentation.
            send.write(out);
            held.write(out);
            return;
        }
        held.write(out);
        if out.raw_ids {
            finalizer.write(out);
            clone.write(out);
            write_codecs(codec, key_codec, out);
            grant.write(out);
            write_shape_flags(*send, presentation, out);
            return;
        }
        let hooks = [finalizer, clone, codec, key_codec];
        let prior = std::mem::replace(&mut out.module.metadata, true);
        let module = out.module.module;
        for hook in hooks.into_iter().filter_map(|f| *f) {
            // Close the hook's generic arguments before any hook signature.
            out.module.row(
                GlobalRow::Instance,
                module.functions[hook.0 as usize].instance.index(),
            );
        }
        for hook in hooks.into_iter().filter_map(|f| *f) {
            out.module.row(
                GlobalRow::Signature,
                module.functions[hook.0 as usize].signature.index(),
            );
        }
        out.module.metadata = prior;
        if out.module.planning {
            for hook in hooks.into_iter().filter_map(|f| *f) {
                out.module
                    .declarations
                    .number_metered(hook.0 as usize, out.module.meter);
            }
            return;
        }
        finalizer.write(out);
        clone.write(out);
        write_codecs(codec, key_codec, out);
        grant.write(out);
        write_shape_flags(*send, presentation, out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let name = Wire::read(input)?;
        let repr = Wire::read(input)?;
        let carried = Wire::read(input)?;
        let body = Wire::read(input)?;
        let held = Wire::read(input)?;
        let finalizer = Wire::read(input)?;
        let clone = Wire::read(input)?;
        let flags = u8::read(input)?;
        if flags > 3 {
            return Err(invalid("invalid codec maker flags"));
        }
        let codec = (flags & 1 != 0).then(|| Wire::read(input)).transpose()?;
        let key_codec = (flags & 2 != 0).then(|| Wire::read(input)).transpose()?;
        let grant = Wire::read(input)?;
        let flags = u8::read(input)?;
        if flags > 3 {
            return Err(invalid("invalid shape flags"));
        }
        let presentation = if flags & 2 != 0 {
            Wire::read(input)?
        } else {
            Presentation::default()
        };
        Ok(Self {
            name,
            presentation,
            repr,
            carried,
            body,
            held,
            finalizer,
            clone,
            codec,
            key_codec,
            grant,
            send: flags & 1 != 0,
        })
    }
}

fn write_shape_flags(send: bool, presentation: &Presentation, out: &mut Write<'_, '_, '_>) {
    let present = presentation.value != Hint::Layout || !presentation.fields.is_empty();
    (u8::from(send) | (u8::from(present) << 1)).write(out);
    if present {
        presentation.write(out);
    }
}

pub(in crate::normal) fn write_raw_shape_remapped(
    shape: &Shape,
    hooks: [Option<hirsel_core_layout::FuncRef>; 4],
    remap: &mut impl FnMut(hirsel_core_layout::TypeRef) -> Option<hirsel_core_layout::TypeRef>,
    out: &mut Write<'_, '_, '_>,
) -> bool {
    let mut missing = false;
    let mut map = |r: hirsel_core_layout::TypeRef| match remap(r) {
        Some(local) => local,
        None => {
            missing = true;
            r
        }
    };
    let mut body = shape.body.clone();
    match &mut body {
        hirsel_core_layout::Body::Record(fields) => {
            fields.iter_mut().for_each(|f| f.ty.map_refs(&mut map));
        }
        hirsel_core_layout::Body::Variant(cases) => cases
            .iter_mut()
            .flat_map(|c| &mut c.fields)
            .for_each(|f| f.ty.map_refs(&mut map)),
    }
    let mut held = shape.held.clone();
    if let Some(held) = &mut held {
        held.map_refs(&mut map);
    }
    if missing {
        return false;
    }
    shape.name.write(out);
    shape.repr.write(out);
    shape.carried.write(out);
    body.write(out);
    held.write(out);
    hooks[0].write(out);
    hooks[1].write(out);
    write_codecs(&hooks[2], &hooks[3], out);
    shape.grant.write(out);
    write_shape_flags(shape.send, &shape.presentation, out);
    true
}

pub(in crate::normal) fn write_raw_instance(
    key: &InstanceKey,
    closures: &[ContentHash],
    out: &mut Write<'_, '_, '_>,
) {
    key.definition.write(out);
    key.dictionaries.write(out);
    out.count(closures.len());
    for hash in closures {
        hash.write(out);
    }
    key.arguments.write(out);
}

pub(in crate::normal) fn write_raw_instance_remapped(
    key: &InstanceKey,
    closures: &[ContentHash],
    remap: &mut impl FnMut(u32) -> Option<u32>,
    out: &mut Write<'_, '_, '_>,
) -> bool {
    key.definition.write(out);
    key.dictionaries.write(out);
    out.count(closures.len());
    for hash in closures {
        hash.write(out);
    }
    out.count(key.arguments.len());
    for &arg in &key.arguments {
        let Some(local) = remap(arg.0) else {
            return false;
        };
        TypeId(local).write(out);
    }
    true
}
