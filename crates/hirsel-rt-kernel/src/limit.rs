/// MEM-22. Also used for the error portion of C allocation results.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capacity {
    pub requested: u64,
    pub available: u64,
}

/// Frozen local record prefix. Emitters compare/subtract available and add the
/// admitted bytes to outstanding. Neither operation is atomic.
#[repr(C)]
pub struct LimitRecord {
    pub available: u64,
    pub outstanding: u64,
}

impl LimitRecord {
    /// A block leaves its charged bytes outstanding on its payer. A frame
    /// or a nested scope only borrows room from the current record.
    #[inline(always)]
    pub fn debit<const PINS: bool>(
        &mut self,
        bytes: Option<u64>,
        injected: bool,
    ) -> Result<(), Capacity> {
        match bytes {
            Some(n) if !injected && n <= self.available => {
                self.available = self.available.wrapping_sub(n);
                if PINS {
                    self.outstanding = self.outstanding.wrapping_add(n);
                }
                Ok(())
            }
            n => Err(Capacity {
                requested: n.unwrap_or(u64::MAX),
                available: self.available,
            }),
        }
    }

    /// Credit a block whose original payer still leads the live limit.
    #[inline(always)]
    pub fn refund_block(&mut self, bytes: u64) {
        self.available = self.available.wrapping_add(bytes);
        self.outstanding = self.outstanding.wrapping_sub(bytes);
    }
}

const PAGE_LEN: usize = 64;

/// One-based slots with stable addresses. Small tables grow geometrically,
/// then in fixed pages. The owner's slot zero is kept inline.
pub struct SlotPages<T> {
    length: usize,
    pages: Vec<Box<[T; PAGE_LEN]>>,
    one: Option<Box<[T; 1]>>,
    two: Option<Box<[T; 2]>>,
    four: Option<Box<[T; 4]>>,
    eight: Option<Box<[T; 8]>>,
    sixteen: Option<Box<[T; 16]>>,
    thirty_two: Option<Box<[T; 32]>>,
}
impl<T> Default for SlotPages<T> {
    fn default() -> Self {
        Self {
            length: 0,
            pages: Vec::new(),
            one: None,
            two: None,
            four: None,
            eight: None,
            sixteen: None,
            thirty_two: None,
        }
    }
}

impl<T> SlotPages<T> {
    fn get_or_allocate(&mut self, start: usize, init: impl FnMut(usize) -> T) -> &[T] {
        match start {
            1 => self
                .one
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            2 => self
                .two
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            4 => self
                .four
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            8 => self
                .eight
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            16 => self
                .sixteen
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            32 => self
                .thirty_two
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            _ => unreachable!(),
        }
    }

    fn slices(&self) -> [&[T]; 6] {
        [
            self.one.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            self.two.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            self.four.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            self.eight.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            self.sixteen
                .as_deref()
                .map_or(&[], |chunk| chunk.as_slice()),
            self.thirty_two
                .as_deref()
                .map_or(&[], |chunk| chunk.as_slice()),
        ]
    }
    #[cold]
    pub fn fresh(&mut self, init: impl FnMut(usize) -> T) -> std::ptr::NonNull<T> {
        let id = self.length + 1;
        let slot = if id >= PAGE_LEN {
            if id.is_multiple_of(PAGE_LEN) {
                self.pages.push(Self::allocate_slots(id, init));
            }
            &self.pages.last().unwrap()[id % PAGE_LEN]
        } else {
            let start = 1 << id.ilog2();
            &self.get_or_allocate(start, init)[id - start]
        };
        let slot = std::ptr::NonNull::from(slot);
        self.length += 1;
        slot
    }

    fn allocate_slots<const N: usize>(
        start: usize,
        mut init: impl FnMut(usize) -> T,
    ) -> Box<[T; N]> {
        (start..start + N)
            .map(&mut init)
            .collect::<Box<[_]>>()
            .try_into()
            .unwrap_or_else(|_| unreachable!())
    }
    pub fn get(&self, id: usize) -> Option<&T> {
        if id == 0 || id > self.length {
            return None;
        }
        if id >= PAGE_LEN {
            return Some(&self.pages[id / PAGE_LEN - 1][id % PAGE_LEN]);
        }
        let group = id.ilog2() as usize;
        Some(&self.slices()[group][id - (1 << group)])
    }

    pub fn len(&self) -> usize {
        self.length
    }
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.slices()
            .into_iter()
            .flatten()
            .chain(self.pages.iter().flat_map(|page| page.iter()))
            .take(self.length)
    }
}
