//! Engine and authority requirements read from an exact canonical body.
use super::*;
use hirsel_core_ir::{Module, RtOp, Wait, normal};

#[derive(Clone, Copy)]
pub(crate) enum Requirement {
    Tag(EngineTag),
    CurrentByteGrant,
    FrontSession,
    NoReturnableSymbol,
}

pub(crate) fn visit(
    module: &Module,
    mut require: impl FnMut(Requirement) -> Result<(), AdmissionError>,
) -> Result<(), AdmissionError> {
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            require(Requirement::Tag(EngineTag::Instruction(
                normal::instruction_tag(inst),
            )))?;
        }
        for term in &body.terminators {
            require(Requirement::Tag(EngineTag::Terminator(
                normal::terminator_tag(term),
            )))?;
        }
        for call in &body.calls {
            let hirsel_core_ir::Callee::Runtime(operation) = &call.callee else {
                continue;
            };
            require(Requirement::Tag(EngineTag::Runtime(normal::runtime_tag(
                operation,
            ))))?;
            match operation {
                RtOp::ByteGrant { current: true } => require(Requirement::CurrentByteGrant)?,
                RtOp::FrontSession => require(Requirement::FrontSession)?,
                RtOp::Returnable(Wait::Host(host)) if host.returnable_symbol().is_none() => {
                    require(Requirement::NoReturnableSymbol)?
                }
                RtOp::Host(host) | RtOp::Returnable(Wait::Host(host)) => {
                    require(Requirement::Tag(EngineTag::Host(normal::host_tag(host))))?
                }
                RtOp::Flow(flow) => {
                    require(Requirement::Tag(EngineTag::Flow(normal::flow_tag(flow))))?
                }
                _ => {}
            }
        }
    }
    Ok(())
}

// Five one-byte tag families and the authority and returnability requirements.
// Pad the directory row to preserve alignment of the following u32 group table.
pub(crate) const ROW: usize = 164;

impl Requirement {
    fn code(self) -> u16 {
        use EngineTag::*;
        match self {
            Self::Tag(tag) => {
                let (family, n) = match tag {
                    Instruction(n) => (0, n),
                    Runtime(n) => (1, n),
                    Host(n) => (2, n),
                    Flow(n) => (3, n),
                    Terminator(n) => (4, n),
                };
                family * 256 + u16::from(n)
            }
            Self::CurrentByteGrant => 1280,
            Self::FrontSession => 1281,
            Self::NoReturnableSymbol => 1282,
        }
    }
    fn from_code(code: u16) -> Result<Self, AdmissionError> {
        use EngineTag::*;
        let n = code as u8;
        Ok(match code / 256 {
            0 => Self::Tag(Instruction(n)),
            1 => Self::Tag(Runtime(n)),
            2 => Self::Tag(Host(n)),
            3 => Self::Tag(Flow(n)),
            4 => Self::Tag(Terminator(n)),
            5 if n == 0 => Self::CurrentByteGrant,
            5 if n == 1 => Self::FrontSession,
            5 if n == 2 => Self::NoReturnableSymbol,
            _ => return Err(AdmissionError::Binding("prepared engine requirement")),
        })
    }

    pub(crate) fn insert(self, row: &mut [u8; ROW]) {
        let n = usize::from(self.code());
        row[n / 8] |= 1 << (n % 8);
    }

    pub(super) fn check(
        self,
        member: &Identity,
        recipe: &Recipe,
        semantics: &impl BackendSemantics,
    ) -> Result<(), AdmissionError> {
        match self {
            Self::Tag(tag) if !semantics.supports_tag(recipe.launch.backend, tag) => {
                Err(AdmissionError::Unsupported("engine operation tag"))
            }
            Self::CurrentByteGrant | Self::FrontSession => {
                let path = &member.definition.0;
                if path.modules == ["runner"]
                    && path
                        .package
                        .is_toolchain_runner(recipe.toolchain.binary_search(&path.package).is_ok())
                {
                    Ok(())
                } else if matches!(self, Self::CurrentByteGrant) {
                    Err(AdmissionError::Binding(
                        "current byte grant requires the toolchain Runner",
                    ))
                } else {
                    Err(AdmissionError::Binding(
                        "Front session requires the toolchain Runner",
                    ))
                }
            }
            Self::NoReturnableSymbol => {
                Err(AdmissionError::Unsupported("returnable host operation"))
            }
            Self::Tag(_) => Ok(()),
        }
    }
}

pub(super) fn visit_installed(
    row: &[u8],
    mut require: impl FnMut(Requirement) -> Result<(), AdmissionError>,
) -> Result<(), AdmissionError> {
    for (byte, &bits) in row.iter().enumerate() {
        let mut set = bits;
        while set != 0 {
            let n = byte as u16 * 8 + set.trailing_zeros() as u16;
            require(Requirement::from_code(n)?)?;
            set &= set - 1;
        }
    }
    Ok(())
}
