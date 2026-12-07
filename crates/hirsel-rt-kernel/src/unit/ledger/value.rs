use super::*;

impl Value {
    /// A value with no charge (a helper's packed result, units_lang).
    pub fn empty() -> Value {
        Self::plain(Charges::Empty)
    }

    pub(super) fn plain(charges: Charges) -> Value {
        let data = match charges {
            Charges::Empty => ValueData::Empty,
            Charges::One(charge) => ValueData::One(charge),
            Charges::Many(charges) => ValueData::Many(charges),
        };
        Value {
            data,
            #[cfg(feature = "unit-check")]
            tag: 0,
        }
    }

    pub(super) fn charges(&self) -> &[Charge] {
        match &self.data {
            ValueData::Empty
            | ValueData::Scalar(_)
            | ValueData::Cross(_)
            | ValueData::CrossSockets(_) => &[],
            ValueData::One(charge) => std::slice::from_ref(charge),
            ValueData::Many(charges) => charges,
            ValueData::Extra(extra) => &extra.charges,
        }
    }

    pub(super) fn charges_mut(&mut self) -> &mut [Charge] {
        match &mut self.data {
            ValueData::Empty
            | ValueData::Scalar(_)
            | ValueData::Cross(_)
            | ValueData::CrossSockets(_) => &mut [],
            ValueData::One(charge) => std::slice::from_mut(charge),
            ValueData::Many(charges) => charges,
            ValueData::Extra(extra) => &mut extra.charges,
        }
    }

    pub(super) fn extra_mut(&mut self) -> &mut ValueExtra {
        if !matches!(self.data, ValueData::Extra(_)) {
            let old = std::mem::replace(&mut self.data, ValueData::Empty);
            self.data = ValueData::Extra(Box::new(old.into_parts()));
        }
        #[expect(clippy::unreachable, reason = "the data was made Extra above")]
        let ValueData::Extra(extra) = &mut self.data else {
            unreachable!();
        };
        extra
    }

    #[expect(clippy::unreachable, reason = "only charged values take charges")]
    pub(super) fn push_charge(&mut self, charge: Charge) {
        match &mut self.data {
            ValueData::Empty => self.data = ValueData::One(charge),
            ValueData::One(first) => self.data = ValueData::Many(vec![*first, charge]),
            ValueData::Many(charges) => charges.push(charge),
            ValueData::Extra(extra) => extra.charges.push(charge),
            ValueData::Scalar(_) | ValueData::Cross(_) | ValueData::CrossSockets(_) => {
                unreachable!()
            }
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.cross_room().map_or_else(
            || self.charges().iter().map(|c| c.size).sum(),
            Self::cross_bytes,
        )
    }

    pub(super) fn scalar(word: std::mem::MaybeUninit<u64>) -> Self {
        Self {
            data: ValueData::Scalar(word),
            #[cfg(feature = "unit-check")]
            tag: 0,
        }
    }

    pub(super) fn scalar_ptr(&self) -> *const u8 {
        #[expect(clippy::unreachable, reason = "callers pass a scalar item")]
        let ValueData::Scalar(word) = &self.data else {
            unreachable!("scalar channel item")
        };
        word.as_ptr().cast()
    }

    pub(super) fn cross(
        room: CrossRoom,
        sockets: Option<crate::unit::sockets::CrossingSockets>,
    ) -> Self {
        let data = match sockets {
            Some(sockets) => ValueData::CrossSockets(Box::new(SocketItem { room, sockets })),
            None => ValueData::Cross(room),
        };
        Self {
            data,
            #[cfg(feature = "unit-check")]
            tag: 0,
        }
    }

    pub(super) fn cross_bytes(room: &[std::mem::MaybeUninit<u64>]) -> u64 {
        // SAFETY: the room's first word, if present, is its logical charge.
        room.first()
            .map_or(0, |header| unsafe { header.assume_init() })
    }

    pub(super) fn cross_room(&self) -> Option<&[std::mem::MaybeUninit<u64>]> {
        match &self.data {
            ValueData::Scalar(_) => Some(&[]),
            ValueData::Cross(room) => Some(room),
            ValueData::CrossSockets(item) => Some(&item.room),
            _ => None,
        }
    }

    /// A taken item's nonempty room storage, for reuse.
    pub(super) fn into_room(self) -> Option<CrossRoom> {
        match self.data {
            ValueData::Cross(room) if !room.is_empty() => Some(room),
            _ => None,
        }
    }

    pub fn cross_parts(&self) -> (u64, *const u8) {
        #[expect(clippy::unwrap_used, reason = "callers pass a crossing value")]
        let room = self.cross_room().unwrap();
        let content = if room.is_empty() {
            room.as_ptr()
        } else {
            // SAFETY: the owner's native bytes follow the charge word.
            unsafe { room.as_ptr().add(1) }
        };
        (Self::cross_bytes(room), content.cast())
    }

    /// A language item's bytes (units_lang); empty for a ledger value.
    pub fn item(&self) -> &[u8] {
        match &self.data {
            ValueData::Extra(extra) => &extra.item,
            _ => &[],
        }
    }

    pub fn item_sockets(&self) -> Option<&crate::unit::sockets::CrossingSockets> {
        match &self.data {
            ValueData::Extra(extra) => extra.sockets.as_ref(),
            ValueData::CrossSockets(item) => Some(&item.sockets),
            _ => None,
        }
    }

    pub fn set_item(
        &mut self,
        item: Vec<u8>,
        sockets: Option<crate::unit::sockets::CrossingSockets>,
    ) {
        let extra = self.extra_mut();
        extra.item = item;
        extra.sockets = sockets;
    }
}

impl ValueData {
    pub(super) fn into_parts(self) -> ValueExtra {
        let charges = match self {
            Self::Empty => Charges::Empty,
            Self::One(charge) => Charges::One(charge),
            Self::Many(charges) => Charges::Many(charges),
            Self::Extra(extra) => return *extra,
            #[expect(clippy::unreachable, reason = "only charge-bearing values have parts")]
            Self::Scalar(_) | Self::Cross(_) | Self::CrossSockets(_) => unreachable!(),
        };
        ValueExtra {
            charges,
            ..ValueExtra::default()
        }
    }
}
