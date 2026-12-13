use super::GrantKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotBinding {
    pub kind: GrantKind,
    pub slot: u32,
    pub param: String,
    pub values: Vec<String>,
    pub policy: Option<Vec<u8>>,
    pub hub: Option<(Vec<u8>, Vec<u8>)>,
}

impl SlotBinding {
    pub fn slot_kind(kind: GrantKind) -> bool {
        matches!(
            kind,
            GrantKind::Places | GrantKind::Hub | GrantKind::ChildCall
        )
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut c = Cursor(bytes);
        let kind = GrantKind::from_tag(u8::try_from(c.u32()?).ok()?)?;
        if !Self::slot_kind(kind) {
            return None;
        }
        let slot = c.u32()?;
        let param = c.text()?;
        let values = (0..c.u32()?)
            .map(|_| c.text())
            .collect::<Option<Vec<_>>>()?;
        let policy = c.option(|c| Some(c.field()?.to_vec()))?;
        let hub = c.option(|c| Some((c.field()?.to_vec(), c.field()?.to_vec())))?;
        c.0.is_empty().then_some(Self {
            kind,
            slot,
            param,
            values,
            policy,
            hub,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        fn field(out: &mut Vec<u8>, data: &[u8]) {
            out.extend_from_slice(
                &u32::try_from(data.len())
                    .expect("a binding field fits the value codec")
                    .to_le_bytes(),
            );
            out.extend_from_slice(data);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&u32::from(self.kind as u8).to_le_bytes());
        out.extend_from_slice(&self.slot.to_le_bytes());
        field(&mut out, self.param.as_bytes());
        out.extend_from_slice(
            &u32::try_from(self.values.len())
                .expect("binding values fit the value codec")
                .to_le_bytes(),
        );
        for value in &self.values {
            field(&mut out, value.as_bytes());
        }
        out.extend_from_slice(&u32::from(self.policy.is_some()).to_le_bytes());
        if let Some(policy) = &self.policy {
            field(&mut out, policy);
        }
        out.extend_from_slice(&u32::from(self.hub.is_some()).to_le_bytes());
        if let Some((a, b)) = &self.hub {
            field(&mut out, a);
            field(&mut out, b);
        }
        out
    }
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn u32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_le_bytes(*head))
    }

    fn field(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.field()?.to_vec()).ok()
    }

    fn option<T>(&mut self, some: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        match self.u32()? {
            0 => Some(None),
            1 => some(self).map(Some),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    const HUB: &str = "1500000003000000060000007665\
        6e646f720100000008000000636f6d706c657465000000000100000001000000410200000052 52";
    const CLOCK: &str =
        "02000000030000000500000063 6c6f636b0100000005000000436c6f636b0000000000000000";

    #[test]
    fn decodes_the_platform_bytes_and_refuses_every_non_canonical_neighbour() {
        let hub = hex(&HUB.replace(' ', ""));
        let binding = SlotBinding::decode(&hub).expect("the platform's Hub binding");
        assert_eq!(
            binding,
            SlotBinding {
                kind: GrantKind::Hub,
                slot: 3,
                param: "vendor".into(),
                values: vec!["complete".into()],
                policy: None,
                hub: Some((b"A".to_vec(), b"RR".to_vec())),
            }
        );
        assert_eq!(binding.encode(), hub);
        assert_eq!(SlotBinding::decode(&hex(&CLOCK.replace(' ', ""))), None);
        for n in 0..hub.len() {
            assert_eq!(SlotBinding::decode(&hub[..n]), None, "{n}");
        }
        let mut longer = hub.clone();
        longer.push(0);
        assert_eq!(SlotBinding::decode(&longer), None);
        let policy_at = hub.len() - 4 - 4 - 1 - 4 - 2 - 4;
        let mut tag = hub.clone();
        tag[policy_at] = 2;
        assert_eq!(SlotBinding::decode(&tag), None);
        let mut text = hub.clone();
        text[12] = 0xff;
        assert_eq!(SlotBinding::decode(&text), None);
    }
}
