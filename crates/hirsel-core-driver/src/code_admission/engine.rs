//! Engine and authority requirements read from an exact canonical body.
use super::*;
use hirsel_core_ir::{Module, RtOp, Wait, normal};

#[derive(Clone, Copy)]
pub(crate) enum Requirement {
    Tag(EngineTag),
    CurrentByteGrant,
    StartupGetter,
    InstalledBinding,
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
                RtOp::FrontSession
                | RtOp::IngressRight
                | RtOp::SeatRight
                | RtOp::LifecycleSession
                | RtOp::StartupScratch
                | RtOp::PrepareFields { .. }
                | RtOp::ClassInstallFields { .. }
                | RtOp::ClassInstallReply
                | RtOp::ServingFields { .. }
                | RtOp::InstalledBindings { .. } => require(Requirement::StartupGetter)?,
                RtOp::AdoptBindings { .. } | RtOp::ReleaseBindings => {
                    require(Requirement::InstalledBinding)?
                }
                op if op.binding_operation().is_some() => require(Requirement::InstalledBinding)?,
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
            Self::StartupGetter => 1281,
            Self::NoReturnableSymbol => 1282,
            Self::InstalledBinding => 1283,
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
            5 if n == 1 => Self::StartupGetter,
            5 if n == 2 => Self::NoReturnableSymbol,
            5 if n == 3 => Self::InstalledBinding,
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
        supports_tag: &mut impl FnMut(EngineTag) -> bool,
    ) -> Result<(), AdmissionError> {
        match self {
            Self::Tag(tag) if !supports_tag(tag) => {
                Err(AdmissionError::Unsupported("engine operation tag"))
            }
            Self::CurrentByteGrant | Self::StartupGetter | Self::InstalledBinding => {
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
                } else if matches!(self, Self::InstalledBinding) {
                    Err(AdmissionError::Binding(
                        "installed binding call requires the toolchain Runner",
                    ))
                } else {
                    Err(AdmissionError::Binding(
                        "startup getter requires the toolchain Runner",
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

pub(super) fn insert_tag(row: &mut [u8; ROW], req: Requirement) -> bool {
    let n = usize::from(req.code());
    let mask = 1 << (n % 8);
    let was = row[n / 8] & mask != 0;
    row[n / 8] |= mask;
    !was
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
