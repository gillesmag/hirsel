// Fixed recipes expand at link time. A user finalizer suspends and resumes
// through the ordinary dispatcher, even when cleanup is already unwinding.
use super::*;
use hirsel_core_layout::{Encoding, Handle, TypeRef};

impl Code<'_> {
    pub(super) fn drop_value(
        &mut self,
        ty: TypeId,
        address: AddressId,
        fail: Option<BlockId>,
    ) -> Result<()> {
        if self.module.types[ty.index()].repr != Repr::Resource
            && self.recipes[ty.index()].drop.is_none()
        {
            return Ok(());
        }
        writeln!(self.out, "f->drop_failed = 0;").unwrap();
        self.drop_field(
            &FieldTy::Inline(TypeRef(ty.0)),
            &self.registers.address(address),
            &mut Vec::new(),
            0,
        )?;
        writeln!(self.out, "if (f->drop_failed) {{ {} }}", failure(fail)).unwrap();
        Ok(())
    }

    fn drop_field(
        &mut self,
        field: &FieldTy,
        p: &str,
        active: &mut Vec<TypeRef>,
        loop_depth: usize,
    ) -> Result<()> {
        match field {
            FieldTy::Scalar(_) => {}
            FieldTy::Handle(Handle::Causes) => {
                writeln!(self.out, "drop_chain((Cell *)(uintptr_t)load({p},4));").unwrap()
            }
            FieldTy::Seq(_) | FieldTy::Map(..)
                if hirsel_core_layout::terminal(&self.module.types, self.recipes, field) =>
            {
                writeln!(self.out, "drop_sequence({p});").unwrap()
            }
            FieldTy::Map(key, value) => {
                let layout = PHYSICAL.map_entry(&self.module.types, self.recipes, key, value);
                self.drop_loop_depth = self.drop_loop_depth.max(loop_depth + 1);
                let index = format!("f->drop_index[{loop_depth}]");
                let entry = format!("(load({p},4) + {index} * {}ull)", layout.stride);
                writeln!(
                    self.out,
                    "for ({index}=0; {index}<load(({p}) + 8,8); ++{index}) {{ if (load({entry} + {},8)) {{",
                    layout.meta
                )
                .unwrap();
                for (field, offset) in [(key, layout.key), (value, layout.value)] {
                    self.drop_field(
                        field,
                        &format!("{entry} + {offset}"),
                        active,
                        loop_depth + 1,
                    )?;
                }
                writeln!(self.out, "}} }} drop_sequence({p});").unwrap();
            }
            FieldTy::Array(element, _) | FieldTy::Seq(element) => {
                let stride = PHYSICAL
                    .held_size(&self.module.types, self.recipes, Repr::Own, element)
                    .0;
                let (base, count) = if let FieldTy::Array(_, count) = field {
                    (p.to_owned(), format!("{count}ull"))
                } else {
                    // A zero-capacity sequence borrows static storage.
                    writeln!(self.out, "if (load(({p}) + 16, 8)) {{").unwrap();
                    (format!("load({p},4)"), format!("load(({p}) + 8,8)"))
                };
                // The dispatcher may suspend inside a user finalizer.
                self.drop_loop_depth = self.drop_loop_depth.max(loop_depth + 1);
                let index = format!("f->drop_index[{loop_depth}]");
                writeln!(self.out, "for ({index}=0; {index} < {count}; ++{index}) {{").unwrap();
                self.drop_field(
                    element,
                    &format!("(({base}) + {index} * {stride}ull)"),
                    active,
                    loop_depth + 1,
                )?;
                writeln!(self.out, "}}").unwrap();
                if matches!(field, FieldTy::Seq(_)) {
                    writeln!(self.out, "drop_sequence({p}); }}").unwrap();
                }
            }
            FieldTy::Inline(t) => {
                let row = &self.module.types[t.index()];
                let resource = row.repr == Repr::Resource;
                if !resource && self.recipes[t.index()].drop.is_none() {
                    return Ok(());
                }
                if active.contains(t) {
                    return Err(io::Error::other(
                        "unavailable recursive compute drop recipe",
                    ));
                }
                active.push(*t);
                let base = if resource {
                    format!("(addr)load({p},4)")
                } else {
                    p.into()
                };
                if let Some(hook) = row.finalizer {
                    let label = self.body.insts.len() + self.drop_resumes.len() + 1;
                    self.drop_resumes.push(label);
                    if resource {
                        writeln!(self.out, "finalizer_begin({base});").unwrap();
                    }
                    writeln!(self.out,"exchange[0] = {base}; frame->pc = {label}; enter{}(0); return;\ndrop{label}: f->drop_failed |= invocation.failed;",hook.0).unwrap();
                    if resource {
                        writeln!(self.out, "finalizer_end({base});").unwrap();
                    }
                }
                if let Some(drop) = &self.recipes[t.index()].drop {
                    let Layout::Fixed(layout) = &self.recipes[t.index()].layout else {
                        return Err(io::Error::other("compact drop recipe"));
                    };
                    if drop.fields.len() > 1 {
                        let tag = layout.tag.unwrap();
                        writeln!(
                            self.out,
                            "{{ word tag = load(({base}) + {}, {});",
                            tag.offset, tag.width
                        )
                        .unwrap();
                        if let Encoding::Niche {
                            dataful,
                            first,
                            last,
                            start,
                        } = tag.encoding
                        {
                            writeln!(self.out,"word relative = (uint{}_t)(tag - {start}ull); tag = relative <= {}u ? relative + {first}u : {dataful}u;",tag.width*8,last-first).unwrap();
                        }
                        writeln!(self.out, "switch(tag) {{").unwrap();
                    }
                    for (case, fields) in drop.fields.iter().enumerate() {
                        if drop.fields.len() > 1 {
                            writeln!(self.out, "case {case}: ;").unwrap();
                        }
                        for field in fields {
                            self.drop_field(
                                &field.ty,
                                &format!("(({base}) + {})", field.offset),
                                active,
                                loop_depth,
                            )?;
                        }
                        if drop.fields.len() > 1 {
                            writeln!(self.out, "break;").unwrap();
                        }
                    }
                    if drop.fields.len() > 1 {
                        writeln!(self.out, "}} }}").unwrap();
                    }
                }
                if resource {
                    writeln!(self.out, "free_value({base},0);").unwrap();
                }
                active.pop();
            }
            _ => {
                return Err(io::Error::other(format!(
                    "unavailable compute drop field {field:?}"
                )));
            }
        }
        Ok(())
    }
}
