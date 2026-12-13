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
        if out.closure {
            write_closure_shape(self, [*finalizer, *clone, *codec, *key_codec], out);
            return;
        }
        name.write(out);
        repr.write(out);
        carried.write(out);
        body.write(out);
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

pub(in crate::normal) fn write_closure_shape(
    shape: &Shape,
    hooks: [Option<FuncRef>; 4],
    out: &mut Write<'_, '_, '_>,
) {
    shape.name.write(out);
    shape.repr.write(out);
    shape.carried.write(out);
    shape.body.write(out);
    hooks[0].write(out);
    hooks[1].write(out);
    write_codecs(&hooks[2], &hooks[3], out);
    shape.grant.write(out);
    shape.send.write(out);
    shape.held.write(out);
}

pub(in crate::normal) fn write_raw_shape(
    shape: &Shape,
    hooks: [Option<FuncRef>; 4],
    out: &mut Write<'_, '_, '_>,
) {
    shape.name.write(out);
    shape.repr.write(out);
    shape.carried.write(out);
    shape.body.write(out);
    shape.held.write(out);
    hooks[0].write(out);
    hooks[1].write(out);
    write_codecs(&hooks[2], &hooks[3], out);
    shape.grant.write(out);
    write_shape_flags(shape.send, &shape.presentation, out);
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

pub(in crate::normal) fn write_closure_hooks(
    module: &Module,
    hooks: [Option<FuncRef>; 4],
    out: &mut Write<'_, '_, '_>,
) {
    fn hook(module: &Module, f: FuncRef, out: &mut Write<'_, '_, '_>) {
        let f = &module.functions[f.0 as usize];
        let key = &module.instances[f.instance.index()];
        key.definition.write(out);
        key.dictionaries.write(out);
        key.arguments.write(out);
        module.signatures[f.signature.index()].write(out);
    }
    for f in &hooks[..2] {
        f.is_some().write(out);
        if let Some(f) = f {
            hook(module, *f, out);
        }
    }
    let flags = u8::from(hooks[2].is_some()) | (u8::from(hooks[3].is_some()) << 1);
    flags.write(out);
    for f in hooks[2..].iter().flatten() {
        hook(module, *f, out);
    }
}

pub(super) fn write_codecs<T: Wire>(
    codec: &Option<T>,
    key: &Option<T>,
    out: &mut Write<'_, '_, '_>,
) {
    let flags = u8::from(codec.is_some()) | (u8::from(key.is_some()) << 1);
    flags.write(out);
    for maker in codec.iter().chain(key) {
        maker.write(out);
    }
}

pub(in crate::normal) fn encode_closure(
    rows: &[ClosureRow],
    signatures: &[Signature],
    pointees: &[Pointee],
    out: &mut Write<'_, '_, '_>,
) {
    out.closure = true;
    out.count(rows.len());
    for row in rows {
        row.shape.write(out);
        let [finalizer, clone, codec, key_codec] = &row.hooks;
        finalizer.write(out);
        clone.write(out);
        write_codecs(codec, key_codec, out);
    }
    out.count(signatures.len());
    for sig in signatures {
        sig.write(out);
    }
    out.count(pointees.len());
    for pt in pointees {
        pt.write(out);
    }
}

record!(ClosureHook {
    definition,
    dictionaries,
    arguments,
    signature
});
record!(PackageId { name, version });
record!(ItemPath {
    package,
    modules,
    name
});
impl Wire for Signature {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            params,
            results,
            dest,
            anchors,
            never,
        } = self;
        params.write(out);
        results.write(out);
        dest.write(out);
        anchors.write(out);
        never.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            params: Wire::read(input)?,
            results: Wire::read(input)?,
            dest: Wire::read(input)?,
            anchors: Wire::read(input)?,
            never: Wire::read(input)?,
        })
    }
}
record!(Kept { into, from, fields });
record!(Field { name, ty });
record!(SpawnTypes { x, r });
record!(Case { name, fields });
record!(AddressInfo { base, steps, ty });

impl Wire for CallSite {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            callee,
            signature,
            args,
            results,
            fail,
            cold: _,
        } = self;
        callee.write(out);
        signature.write(out);
        args.write(out);
        results.write(out);
        fail.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            callee: Wire::read(input)?,
            signature: Wire::read(input)?,
            args: Wire::read(input)?,
            results: Wire::read(input)?,
            fail: Wire::read(input)?,
            cold: false,
        })
    }
}

impl Wire for Edge {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            target,
            args,
            cold: _,
        } = self;
        target.write(out);
        args.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            target: Wire::read(input)?,
            args: Wire::read(input)?,
            cold: false,
        })
    }
}

record!(SwitchArm { value, edge });

impl Wire for CompactRoot {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.ty.write(out);
        self.width.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            ty: Wire::read(input)?,
            width: Wire::read(input)?,
        })
    }
}

impl Wire for Site {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.count(out.site_files[&self.file]);
        self.line.write(out);
        self.column.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let index = input.count()?;
        let file = input
            .site_files
            .get(index)
            .cloned()
            .ok_or_else(|| invalid("invalid annex file index"))?;
        Ok(Self {
            file,
            line: Wire::read(input)?,
            column: Wire::read(input)?,
        })
    }
}
