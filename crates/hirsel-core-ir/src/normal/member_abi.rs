use super::*;

pub fn encode_identity(identity: &Identity) -> Vec<u8> {
    let empty = Module::default();
    let mut order = ModuleOrder::new(&empty);
    let mut out = Write::module(&mut order);
    identity.write(&mut out);
    out.bytes
}

#[derive(Clone)]
pub struct SlotContract {
    pub identity: Identity,
    pub signature: Option<ContentHash>,
    pub func: Option<FuncId>,
}

impl SlotContract {
    pub fn read_all(decoded: &mut DecodedBody, budget: &Debit<'_>) -> DecodeResult<Vec<Self>> {
        let mut slots = Vec::new();
        budget.reserve(&mut slots, decoded.slots.len())?;
        for index in 0..decoded.slots.len() {
            let identity = decoded.slot_identity(index, budget)?;
            let (signature, func) = match decoded.slots[index] {
                Slot::External(function) => {
                    (Some(decoded.signature(function, budget)?), Some(function))
                }
                Slot::Builtin(_) => (None, None),
            };
            slots.push(SlotContract {
                identity,
                signature,
                func,
            });
        }
        Ok(slots)
    }
}

pub struct MemberAbi {
    pub identity: Identity,
    pub signature: ContentHash,
    pub slots: Vec<SlotContract>,
    pub pack_export: bool,
    pub has_pack_exports: bool,
    pub function_count: usize,
    pub has_error_desc: bool,
    pub export_decl: Option<ExportDeclaration>,
}

impl MemberAbi {
    pub fn encode(&self) -> Vec<u8> {
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::module(&mut order);
        self.identity.write(&mut out);
        self.signature.write(&mut out);
        self.pack_export.write(&mut out);
        self.has_pack_exports.write(&mut out);
        self.has_error_desc.write(&mut out);
        self.export_decl.write(&mut out);
        out.count(self.function_count);
        out.count(self.slots.len());
        for slot in &self.slots {
            slot.identity.write(&mut out);
            slot.signature.write(&mut out);
            slot.func.map(|id| id.0).write(&mut out);
        }
        out.bytes
    }

    pub fn decode(bytes: &[u8], budget: &Debit<'_>) -> DecodeResult<Self> {
        let mut input = Read::raw(bytes, budget);
        let identity = Identity::read(&mut input)?;
        let signature = ContentHash::read(&mut input)?;
        let pack_export = bool::read(&mut input)?;
        let has_pack_exports = bool::read(&mut input)?;
        let has_error_desc = bool::read(&mut input)?;
        let export_decl = Option::<ExportDeclaration>::read(&mut input)?;
        let function_count = usize::try_from(input.unsigned()?)
            .map_err(|_| wire::invalid("prepared function count"))?;
        let count = input.count()?;
        let slots = input.read_vec(count, |input| {
            Ok(SlotContract {
                identity: Identity::read(input)?,
                signature: Option::<ContentHash>::read(input)?,
                func: Option::<u32>::read(input)?.map(FuncId),
            })
        })?;
        input.end()?;
        Ok(Self {
            identity,
            signature,
            slots,
            pack_export,
            has_pack_exports,
            function_count,
            has_error_desc,
            export_decl,
        })
    }
}
