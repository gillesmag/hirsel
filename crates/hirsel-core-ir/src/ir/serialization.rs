use super::*;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    ser::{Error as _, SerializeSeq},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ModuleFormat;

impl ModuleFormat {
    pub(super) const PREFIX: [u8; 5] = {
        let version = crate::normal::VERSION.to_le_bytes();
        [0xff, b'I', b'R', version[0], version[1]]
    };
}

impl Serialize for ModuleFormat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::PREFIX.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ModuleFormat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if <[u8; 5]>::deserialize(deserializer)? == Self::PREFIX {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom("unsupported CoreIR module format"))
        }
    }
}

#[derive(Serialize)]
#[serde(rename = "Function")]
struct FunctionFields<B> {
    instance: InstanceId,
    signature: SigId,
    body: B,
    versioned: bool,
    cold: bool,
    pack_export: bool,
}

impl Function {
    fn fields_with_body<B: Serialize>(&self, body: B) -> impl Serialize {
        FunctionFields {
            instance: self.instance,
            signature: self.signature,
            body,
            versioned: self.versioned,
            cold: self.cold,
            pack_export: self.pack_export,
        }
    }
}

impl Serialize for Function {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.fields_with_body(&self.body).serialize(serializer)
    }
}

#[derive(Serialize)]
#[serde(rename = "Module")]
struct ModuleFields<'a, F> {
    format: ModuleFormat,
    items: &'a [DefPath],
    types: &'a [Row],
    statics: &'a [Static],
    signatures: &'a [Signature],
    pointees: &'a [Pointee],
    instances: &'a [InstanceKey],
    functions: F,
    placement_targets: &'a std::collections::BTreeMap<FuncId, Vec<FuncId>>,
    code_variants: &'a std::collections::BTreeMap<FuncId, ContentHash>,
    step_free: &'a std::collections::BTreeMap<FuncId, StepFree>,
}

impl Module {
    pub fn fields_with_bodies(
        &self,
        read: impl Fn(FuncId, &mut Vec<u8>) -> std::io::Result<Option<Body>>,
    ) -> impl Serialize {
        self.fields_with_functions(BodyOverrides {
            functions: &self.functions,
            read,
        })
    }

    fn fields_with_functions<F: Serialize>(&self, functions: F) -> impl Serialize {
        ModuleFields {
            format: self.format,
            items: &self.items,
            types: &self.types,
            statics: &self.statics,
            signatures: &self.signatures,
            pointees: &self.pointees,
            instances: &self.instances,
            functions,
            placement_targets: &self.placement_targets,
            code_variants: &self.code_variants,
            step_free: &self.step_free,
        }
    }
}

impl Serialize for Module {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.fields_with_functions(&self.functions)
            .serialize(serializer)
    }
}

struct BodyOverrides<'a, F> {
    functions: &'a [Function],
    read: F,
}

impl<F> Serialize for BodyOverrides<'_, F>
where
    F: Fn(FuncId, &mut Vec<u8>) -> std::io::Result<Option<Body>>,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.functions.len()))?;
        let mut scratch = Vec::new();
        for (index, function) in self.functions.iter().enumerate() {
            let frame =
                (self.read)(FuncId(index as u32), &mut scratch).map_err(S::Error::custom)?;
            let body = frame.as_ref().or(function.body.as_ref());
            sequence.serialize_element(&function.fields_with_body(body))?;
        }
        sequence.end()
    }
}
