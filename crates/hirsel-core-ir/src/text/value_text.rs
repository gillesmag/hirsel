use super::*;

pub(super) fn static_value(value: &StaticValue) -> String {
    match value {
        StaticValue::Bits(bits) => bits.to_string(),
        StaticValue::Bytes(_) => unreachable!("static bytes are bound as a bytes static"),
        StaticValue::Fields { case, fields } => {
            let fields = fields
                .iter()
                .map(static_value)
                .collect::<Vec<_>>()
                .join(", ");
            match case {
                Some(case) => format!("case {case} [{fields}]"),
                None => format!("[{fields}]"),
            }
        }
    }
}

pub(super) fn constant(t: Ty, bits: u64) -> String {
    match t {
        Ty::Scalar(Scalar::Bool) => (if bits == 0 { "false" } else { "true" }).into(),
        Ty::Scalar(Scalar::F32 | Scalar::F64) | Ty::Ptr(_) => format!("{bits:#x}"),
        t => match t.int() {
            Some((true, w)) => (((bits << (64 - w)) as i64) >> (64 - w)).to_string(),
            _ => bits.to_string(),
        },
    }
}

impl ReadMode {
    pub(super) fn keyword(self) -> &'static str {
        match self {
            Self::Bits => "read",
            Self::Take => "take",
            Self::DescriptorCode => "descriptor_code",
            Self::PackEntry => "pack_entry",
            Self::LocatorAt => "locator_at",
            Self::LocatorWidth => "locator_width",
        }
    }

    pub(super) fn parse_keyword(word: &str) -> Option<Self> {
        [
            Self::Bits,
            Self::Take,
            Self::DescriptorCode,
            Self::PackEntry,
            Self::LocatorAt,
            Self::LocatorWidth,
        ]
        .into_iter()
        .find(|mode| mode.keyword() == word)
    }
}

impl Line<'_> {
    pub(super) fn static_value(&mut self) -> R<StaticValue> {
        let case = if self.eat("case") {
            Some(self.num()?)
        } else {
            None
        };
        if case.is_some() || self.peek() == Some("[") {
            let fields = self.seq("[", "]", Self::static_value)?;
            Ok(StaticValue::Fields { case, fields })
        } else {
            Ok(StaticValue::Bits(self.num()?))
        }
    }
}
