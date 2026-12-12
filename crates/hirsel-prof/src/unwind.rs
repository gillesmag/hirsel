use std::sync::Arc;

use gimli::{
    BaseAddresses, CfaRule, CieOrFde, DebugFrame, EhFrame, EndianArcSlice, FrameDescriptionEntry,
    LittleEndian, Register, RegisterRule, UnwindContext, UnwindSection,
};

use crate::compact::CompactUnwind;

type Reader = EndianArcSlice<LittleEndian>;

#[derive(Default)]
pub(crate) struct UnwindInfo {
    eh: Vec<Indexed<EhFrame<Reader>>>,
    debug: Option<Indexed<DebugFrame<Reader>>>,
    compact: Option<CompactUnwind>,
    malformed: bool,
}

struct Indexed<S> {
    section: S,
    bases: BaseAddresses,
    fdes: Vec<FrameDescriptionEntry<Reader>>,
}

impl<S: UnwindSection<Reader>> Indexed<S> {
    fn new(section: S, bases: BaseAddresses) -> gimli::Result<Self> {
        let mut entries = section.entries(&bases);
        let mut fdes = Vec::new();
        while let Some(entry) = entries.next()? {
            if let CieOrFde::Fde(partial) = entry {
                let fde = partial.parse(S::cie_from_offset)?;
                if fde.len() != 0 {
                    fdes.push(fde);
                }
            }
        }
        fdes.sort_by_key(FrameDescriptionEntry::initial_address);
        Ok(Self {
            section,
            bases,
            fdes,
        })
    }

    fn step(
        &self,
        pc: u64,
        context: &mut UnwindContext<usize>,
        snapshot: Option<(&Registers, &Stack<'_>)>,
        popped_fp: bool,
    ) -> Option<Step> {
        let count = self
            .fdes
            .partition_point(|entry| entry.initial_address() <= pc);
        let entry = self.fdes[..count]
            .iter()
            .rev()
            .find(|fde| fde.contains(pc))?;
        let row = match entry.unwind_info_for_address(&self.section, &self.bases, context, pc) {
            Ok(row) => row,
            Err(_) => return Some(Step::EvalError),
        };
        let ra_register = entry.cie().return_address_register();
        // The walk recovers only the return address and frame pointer, so an
        // expression rule elsewhere cannot change it. AArch64's RA_SIGN_STATE
        // must say the return address is unsigned (`DW_OP_lit0`, as Cranelift
        // states in every FDE).
        if row.registers().any(|(register, rule)| match rule {
            RegisterRule::Expression(_) | RegisterRule::ValExpression(_)
                if *register == ra_register || *register == FP =>
            {
                true
            }
            RegisterRule::ValExpression(expression) if RA_SIGN_STATE == Some(*register) => {
                !expression
                    .get(&self.section)
                    .is_ok_and(|e| *e.0 == [gimli::constants::DW_OP_lit0.0])
            }
            RegisterRule::Expression(_) if RA_SIGN_STATE == Some(*register) => true,
            _ => false,
        }) {
            return Some(Step::EvalError);
        }
        let ra_rule = row.register(ra_register).unwrap_or(DEFAULT_RA);
        let bp_rule = row.register(FP).unwrap_or(RegisterRule::SameValue);
        let CfaRule::RegisterAndOffset { register, offset } = *row.cfa() else {
            return Some(Step::EvalError);
        };
        let Some((registers, stack)) = snapshot else {
            // With no more copied words, only a physical FP record can supply
            // both saved registers. An explicit CFI root consumes no words.
            return Some(if matches!(ra_rule, RegisterRule::Undefined) {
                Step::Root
            } else if register == FP
                && matches!(ra_rule, RegisterRule::Offset(n) if offset.checked_add(n) == Some(8))
                && matches!(bp_rule, RegisterRule::Offset(n) if offset.checked_add(n) == Some(0))
            {
                Step::FrameRecord
            } else {
                Step::Truncated
            });
        };
        let Some(cfa) = registers
            .get(register)
            .and_then(|value| value.checked_add_signed(offset))
        else {
            return Some(Step::EvalError);
        };
        if matches!(ra_rule, RegisterRule::Undefined) {
            return Some(Step::Root);
        }
        let bp_rule = if popped_fp
            && row.start_address() == pc
            && register == SP
            && offset == 8
            && ra_register == RA
            && matches!(ra_rule, RegisterRule::Offset(-8))
            && matches!(bp_rule, RegisterRule::Offset(-16))
            && pc.checked_sub(1).is_some_and(|pop| {
                entry
                    .unwind_info_for_address(&self.section, &self.bases, context, pop)
                    .is_ok_and(|previous| {
                        matches!(
                            previous.cfa(),
                            CfaRule::RegisterAndOffset {
                                register: FP | SP,
                                offset: 16,
                            }
                        ) && matches!(previous.register(FP), Some(RegisterRule::Offset(-16)))
                    })
            }) {
            // LLVM moved the CFA past the saved RBP slot without changing
            // its rule. At this sampled PC the pop has restored the register.
            RegisterRule::SameValue
        } else {
            bp_rule
        };
        let caller_pc = match evaluate(ra_register, ra_rule, registers, stack, cfa) {
            Ok(Some(pc)) if pc != 0 => pc,
            Ok(_) => return Some(Step::EvalError),
            Err(error) => return Some(error),
        };
        let fp = match evaluate(FP, bp_rule, registers, stack, cfa) {
            Ok(fp) => fp,
            Err(error) => return Some(error),
        };
        if cfa < registers.sp || (cfa == registers.sp && caller_pc == registers.pc) {
            return Some(Step::EvalError);
        }
        Some(Step::Caller(Registers {
            pc: caller_pc,
            sp: cfa,
            fp,
            link: Some(caller_pc),
            probe: None,
        }))
    }
}

impl UnwindInfo {
    pub(crate) fn new<'a>(
        eh: impl IntoIterator<Item = (u64, &'a [u8])>,
        debug: Option<&[u8]>,
        compact: Option<CompactUnwind>,
        text: u64,
        got: u64,
    ) -> Self {
        let bases = BaseAddresses::default().set_text(text).set_got(got);
        let reader = |bytes: &[u8]| EndianArcSlice::new(Arc::from(bytes), LittleEndian);
        let mut malformed = false;
        let mut frames = Vec::new();
        for (address, bytes) in eh {
            match Indexed::new(
                EhFrame::from(reader(bytes)),
                bases.clone().set_eh_frame(address),
            ) {
                Ok(index) => frames.push(index),
                Err(_) => malformed = true,
            }
        }
        let debug = debug.map(|bytes| Indexed::new(DebugFrame::from(reader(bytes)), bases));
        Self {
            eh: frames,
            malformed: malformed || debug.as_ref().is_some_and(Result::is_err),
            debug: debug.and_then(Result::ok),
            compact,
        }
    }

    pub(crate) fn step(
        &self,
        pc: u64,
        context: &mut UnwindContext<usize>,
        registers: &Registers,
        stack: &Stack<'_>,
        popped_fp: bool,
    ) -> Step {
        let step = self
            .dwarf_step(pc, context, Some((registers, stack)), popped_fp)
            .or_else(|| {
                self.compact
                    .as_ref()
                    .and_then(|compact| compact.step(pc, registers, stack))
            });
        match step {
            Some(step) => step,
            None if self.malformed => Step::EvalError,
            None => {
                frame_pointer(registers, stack).map_or(Step::MissingCfi, Step::FramePointerFallback)
            }
        }
    }

    pub(crate) fn frame_record_step(&self, pc: u64, context: &mut UnwindContext<usize>) -> Step {
        self.dwarf_step(pc, context, None, false)
            .unwrap_or(Step::Truncated)
    }

    fn dwarf_step(
        &self,
        pc: u64,
        context: &mut UnwindContext<usize>,
        snapshot: Option<(&Registers, &Stack<'_>)>,
        popped_fp: bool,
    ) -> Option<Step> {
        self.eh
            .iter()
            .find_map(|eh| eh.step(pc, context, snapshot, popped_fp))
            .or_else(|| {
                self.debug
                    .as_ref()
                    .and_then(|debug| debug.step(pc, context, snapshot, popped_fp))
            })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Registers {
    pub(crate) pc: u64,
    pub(crate) sp: u64,
    pub(crate) fp: Option<u64>,
    pub(crate) link: Option<u64>,
    /// The caller-saved stack-probe register from the sampled frame.
    pub(crate) probe: Option<u64>,
}

#[cfg(target_arch = "x86_64")]
const FP: Register = gimli::X86_64::RBP;
#[cfg(target_arch = "x86_64")]
const SP: Register = gimli::X86_64::RSP;
#[cfg(target_arch = "x86_64")]
const RA: Register = gimli::X86_64::RA;
#[cfg(target_arch = "x86_64")]
const PROBE: Register = gimli::X86_64::R11;
#[cfg(target_arch = "x86_64")]
const DEFAULT_RA: RegisterRule<usize> = RegisterRule::Undefined;
#[cfg(target_arch = "x86_64")]
const RA_SIGN_STATE: Option<Register> = None;

#[cfg(target_arch = "aarch64")]
const FP: Register = gimli::AArch64::X29;
#[cfg(target_arch = "aarch64")]
const SP: Register = gimli::AArch64::SP;
#[cfg(target_arch = "aarch64")]
const RA: Register = gimli::AArch64::X30;
#[cfg(target_arch = "aarch64")]
const PROBE: Register = gimli::AArch64::X9;
#[cfg(target_arch = "aarch64")]
const DEFAULT_RA: RegisterRule<usize> = RegisterRule::SameValue;
#[cfg(target_arch = "aarch64")]
const RA_SIGN_STATE: Option<Register> = Some(gimli::AArch64::RA_SIGN_STATE);

impl Registers {
    pub(crate) fn new(pc: u64, sp: u64, fp: u64, link: u64) -> Self {
        Self {
            pc,
            sp,
            fp: Some(fp),
            link: Some(link),
            probe: None,
        }
    }

    fn get(&self, register: Register) -> Option<u64> {
        match register {
            SP => Some(self.sp),
            FP => self.fp,
            RA => self.link,
            PROBE => self.probe,
            _ => None,
        }
    }
}

pub(crate) struct Stack<'a> {
    pub(crate) base: u64,
    pub(crate) bytes: &'a [u8],
}

impl Stack<'_> {
    pub(crate) fn word(&self, addr: u64) -> Option<u64> {
        let offset = usize::try_from(addr.checked_sub(self.base)?).ok()?;
        let (word, _) = self.bytes.get(offset..)?.split_first_chunk::<8>()?;
        Some(u64::from_le_bytes(*word))
    }

    /// Keep the kernel and DWARF walks at the same physical frame. A callee
    /// that used FP as a general register can restore it from an unrelated slot.
    pub(crate) fn after_frame_record<'a>(
        &self,
        regs: &Registers,
        caller: &Registers,
        ips: &'a [u64],
    ) -> &'a [u64] {
        let (Some(fp), Some(previous), Some((&ip, rest))) = (regs.fp, caller.fp, ips.split_first())
        else {
            return &[];
        };
        if fp >= regs.sp
            && self.word(fp) == Some(previous)
            && ip == caller.pc
            && fp.checked_add(8).and_then(|ra| self.word(ra)) == Some(ip)
        {
            rest
        } else {
            &[]
        }
    }
}

pub(crate) enum Step {
    FrameRecord,
    Caller(Registers),
    Root,
    Truncated,
    MissingCfi,
    FramePointerFallback(Registers),
    EvalError,
}

fn evaluate(
    target: Register,
    rule: RegisterRule<usize>,
    registers: &Registers,
    stack: &Stack<'_>,
    cfa: u64,
) -> Result<Option<u64>, Step> {
    let value = match rule {
        RegisterRule::Undefined => return Ok(None),
        RegisterRule::SameValue => return Ok(registers.get(target)),
        RegisterRule::Register(source) => registers.get(source),
        RegisterRule::ValOffset(offset) => cfa.checked_add_signed(offset),
        RegisterRule::Offset(offset) => {
            let address = cfa.checked_add_signed(offset).ok_or(Step::EvalError)?;
            return stack.word(address).map(Some).ok_or(Step::Truncated);
        }
        _ => return Err(Step::EvalError),
    };
    value.map(Some).ok_or(Step::EvalError)
}

fn frame_pointer(registers: &Registers, stack: &Stack<'_>) -> Option<Registers> {
    let fp = registers.fp?;
    if fp < registers.sp || fp == 0 || !fp.is_multiple_of(8) {
        return None;
    }
    let previous = stack.word(fp)?;
    let pc = stack.word(fp.checked_add(8)?)?;
    if (previous != 0 && previous <= fp) || pc == 0 {
        return None;
    }
    Some(Registers {
        pc,
        sp: fp.checked_add(16)?,
        fp: Some(previous),
        link: Some(pc),
        probe: None,
    })
}

#[cfg(test)]
mod tests {
    use gimli::write::{
        Address, CallFrameInstruction, CommonInformationEntry, EhFrame as OutputFrame, EndianVec,
        Expression, FrameDescriptionEntry, FrameTable,
    };

    use super::*;

    #[test]
    fn matching_return_addresses_do_not_establish_a_shared_frame_record() {
        let regs = Registers::new(0x1000, 0x2000, 0x2000, 0);
        let caller = Registers::new(0x3000, 0x2010, 0x4000, 0);
        let ips = [caller.pc, 0x5000];
        for (saved_fp, saved_ra, matches) in [
            (0x4000u64, 0x3000u64, true),
            (0x4008, 0x3000, false),
            (0x4000, 0x3008, false),
        ] {
            let bytes = [saved_fp.to_le_bytes(), saved_ra.to_le_bytes()].concat();
            let stack = Stack {
                base: regs.sp,
                bytes: &bytes,
            };
            assert_eq!(
                stack.after_frame_record(&regs, &caller, &ips),
                if matches { &ips[1..] } else { &[] }
            );
        }
    }

    #[test]
    fn a_short_copy_can_lose_the_saved_frame_pointer_after_the_return_address() {
        let mut table = FrameTable::default();
        let mut cie = CommonInformationEntry::new(
            gimli::Encoding {
                format: gimli::Format::Dwarf32,
                version: 1,
                address_size: 8,
            },
            1,
            -8,
            RA,
        );
        cie.add_instruction(CallFrameInstruction::Cfa(SP, 16));
        cie.add_instruction(CallFrameInstruction::Offset(RA, -16));
        cie.add_instruction(CallFrameInstruction::Offset(FP, -8));
        let cie = table.add_cie(cie);
        table.add_fde(
            cie,
            FrameDescriptionEntry::new(Address::Constant(0x1000), 16),
        );
        let mut section = OutputFrame::from(EndianVec::new(LittleEndian));
        table.write_eh_frame(&mut section).unwrap();
        let info = UnwindInfo::new(Some((0, section.0.slice())), None, None, 0, 0);
        let mut context = UnwindContext::new();
        let regs = Registers::new(0x1000, 0x2000, 0, 0);
        let bytes = [0x3000u64.to_le_bytes(), 0x4000u64.to_le_bytes()].concat();
        let mut stack = Stack {
            base: regs.sp,
            bytes: &bytes[..8],
        };
        assert!(matches!(
            info.step(regs.pc, &mut context, &regs, &stack, false),
            Step::Truncated
        ));
        stack.bytes = &bytes;
        let Step::Caller(caller) = info.step(regs.pc, &mut context, &regs, &stack, false) else {
            panic!("the complete stack copy must unwind");
        };
        assert_eq!((caller.pc, caller.fp), (0x3000, Some(0x4000)));
    }

    #[test]
    fn cfi_failures_cannot_become_successful_frame_pointer_unwinds() {
        let mut code = Expression::new();
        code.op_constu(0x3000);
        let mut table = FrameTable::default();
        let mut cie = CommonInformationEntry::new(
            gimli::Encoding {
                format: gimli::Format::Dwarf32,
                version: 1,
                address_size: 8,
            },
            1,
            -8,
            RA,
        );
        cie.add_instruction(CallFrameInstruction::CfaExpression(code));
        cie.add_instruction(CallFrameInstruction::Offset(RA, -8));
        let cie = table.add_cie(cie);
        let fde = FrameDescriptionEntry::new(Address::Constant(0x1000), 16);
        table.add_fde(cie, fde);
        #[cfg(target_arch = "x86_64")]
        let (scratch, first, last, offset) = (gimli::X86_64::R11, 0xa, 0x25, 61_488);
        #[cfg(target_arch = "aarch64")]
        let (scratch, first, last, offset) = (gimli::AArch64::X9, 0x8, 0x18, 65_552);
        let mut probe = FrameDescriptionEntry::new(Address::Constant(0x3000), 64);
        probe.add_instruction(0, CallFrameInstruction::Cfa(SP, 8));
        probe.add_instruction(first, CallFrameInstruction::Cfa(scratch, offset));
        probe.add_instruction(last, CallFrameInstruction::Cfa(SP, 8));
        table.add_fde(cie, probe);
        let mut root = FrameDescriptionEntry::new(Address::Constant(0x4000), 8);
        root.add_instruction(0, CallFrameInstruction::Cfa(SP, 0));
        root.add_instruction(0, CallFrameInstruction::Undefined(RA));
        table.add_fde(cie, root);
        let mut section = OutputFrame::from(EndianVec::new(LittleEndian));
        table.write_eh_frame(&mut section).unwrap();
        let info = UnwindInfo::new(Some((0, section.0.slice())), None, None, 0, 0);
        let mut context = UnwindContext::new();
        let rs = Registers::new(0x1000, 0x2000, 0x2000, 0x1000);
        let stack_bytes = [0u64.to_le_bytes(), 0x1010u64.to_le_bytes()].concat();
        let stack = Stack {
            base: 0x2000,
            bytes: &stack_bytes,
        };
        assert!(matches!(
            info.step(0x1000, &mut context, &rs, &stack, false),
            Step::EvalError
        ));
        let Step::FramePointerFallback(caller) =
            info.step(0x1010, &mut context, &rs, &stack, false)
        else {
            panic!("frame pointer recovery must retain its own outcome");
        };
        assert_eq!((caller.pc, caller.sp), (0x1010, 0x2010));
        for pc in [0x3000 + first as u64, 0x3000 + last as u64 - 1] {
            assert!(matches!(
                info.step(pc, &mut context, &rs, &stack, false),
                Step::EvalError
            ));

            let sp = 0x8000u64;
            let probe = sp - 0x1000;
            let cfa = probe + u64::try_from(offset).unwrap();
            let mut bytes = vec![0; usize::try_from(cfa - sp).unwrap()];
            let saved = bytes.last_chunk_mut::<8>().unwrap();
            *saved = 0x4001u64.to_le_bytes();
            let sampled = Registers {
                probe: Some(probe),
                ..Registers::new(pc, sp, 0x9000, pc)
            };
            let probe_stack = Stack {
                base: sp,
                bytes: &bytes,
            };
            let Step::Caller(caller) = info.step(pc, &mut context, &sampled, &probe_stack, false)
            else {
                panic!("the sampled stack-probe register supplies the CFA");
            };
            assert_eq!(
                (caller.pc, caller.sp, caller.fp, caller.probe),
                (0x4001, cfa, Some(0x9000), None)
            );
        }
        assert!(matches!(
            info.step(0x4000, &mut context, &rs, &stack, false),
            Step::Root
        ));
        let empty = Stack {
            base: 0x2000,
            bytes: &[],
        };
        assert!(matches!(
            info.step(0x1010, &mut context, &rs, &empty, false),
            Step::MissingCfi
        ));
    }
}
