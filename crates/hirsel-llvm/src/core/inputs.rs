use super::*;

/// A release emitter borrows stable rows and decodes each defined body at
/// the point of use. Other emitters can borrow their caller's own module.
#[derive(Clone, Copy)]
pub(super) enum Inputs<'a> {
    Inline(&'a Module),
    #[cfg(hirsel_lazy_core)]
    Frames(&'a Module, &'a partition::bodies::Bodies),
}

impl<'a> Inputs<'a> {
    fn module(self) -> &'a Module {
        match self {
            Self::Inline(module) => module,
            #[cfg(hirsel_lazy_core)]
            Self::Frames(module, _) => module,
        }
    }

    pub(super) fn read(
        self,
        index: usize,
        #[allow(unused_variables)] scratch: &mut Vec<u8>,
    ) -> Result<Cow<'a, Body>> {
        match self {
            #[cfg(hirsel_lazy_core)]
            Self::Frames(_, frames) if frames.has(index) => frames
                .read(FuncId(index as u32), scratch)
                .map(Cow::Owned)
                .map_err(|error| Error::Llvm(error.to_string())),
            _ => Ok(Cow::Borrowed(
                self.module().functions[index]
                    .body
                    .as_ref()
                    .expect("defined body"),
            )),
        }
    }

    pub(super) fn visit(
        self,
        members: Option<&[bool]>,
        mut each: impl FnMut(usize, &Body) -> Result<()>,
    ) -> Result<()> {
        let mut scratch = Vec::new();
        for (i, function) in self.module().functions.iter().enumerate() {
            if members.is_none_or(|members| members[i]) && function.body.is_some() {
                let body = self.read(i, &mut scratch)?;
                each(i, &body)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct SourceEmission<'s> {
    pub(super) batch_steps: bool,
    pub(super) test_hooks: bool,
    pub(super) relocatable_sites: bool,
    pub(super) debug_lines: bool,
    /// Without relocatable sites, each item's first site word
    /// (`SourceMap::item_sites`); empty means the module's own
    /// (`source::module_sites`), as the evaluator's.
    pub(super) fixed_sites: &'s [u64],
}
