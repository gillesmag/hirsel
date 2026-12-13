use super::{OwnerKind, host_budget};
use std::{
    alloc::Layout,
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
};

static INSTALLED: AtomicBool = AtomicBool::new(false);
pub(crate) fn allocator_installed() {
    INSTALLED.store(true, Ordering::Relaxed);
}
static ORACLE: AtomicBool = AtomicBool::new(false);
pub(crate) fn oracle(on: bool) {
    ORACLE.store(on, Ordering::Relaxed);
}
pub(crate) fn oracle_on() -> bool {
    ORACLE.load(Ordering::Relaxed)
}
struct Account {
    kind: OwnerKind,
    bytes: AtomicU64,
}
#[derive(Clone)]
pub struct Owner(Arc<Account>);
impl Owner {
    pub fn new(kind: OwnerKind) -> Self {
        host_budget();
        assert!(
            INSTALLED.load(Ordering::Relaxed),
            "canonical owner admission requires the guarded allocator"
        );
        let _scope = Scope::enter(State::Ledger);
        Self(Arc::new(Account {
            kind,
            bytes: AtomicU64::new(0),
        }))
    }
    pub fn enter(&self) -> OwnerScope {
        OwnerScope {
            _scope: Scope::enter(State::Owner(self.0.clone())),
        }
    }
    pub fn bytes(&self) -> u64 {
        self.0.bytes.load(Ordering::Relaxed)
    }
    pub fn owns(&self, address: usize, bytes: usize) -> bool {
        if bytes == 0 {
            return true;
        }
        let _scope = Scope::enter(State::Metadata);
        blocks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&address)
            .is_some_and(|record| {
                record.bytes == bytes
                    && matches!(&record.owner, Tag::Owner(owner) if Arc::ptr_eq(owner, &self.0))
            })
    }
    pub fn adopt(&self, address: usize, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let _scope = Scope::enter(State::Metadata);
        let mut blocks = blocks().lock().unwrap_or_else(|e| e.into_inner());
        if blocks.contains_key(&address) {
            return;
        }
        let record = Record {
            owner: Tag::Owner(self.0.clone()),
            bytes,
        };
        record.owner.reserve(bytes);
        raise(address);
        blocks.insert(address, record);
    }
    pub fn adopt_arc<T: ?Sized>(&self, value: &T) {
        let (layout, offset) = Layout::new::<[usize; 2]>()
            .extend(Layout::for_value(value))
            .expect("existing Arc layout");
        self.adopt(
            value as *const T as *const () as usize - offset,
            layout.pad_to_align().size(),
        );
    }
}
pub struct OwnerScope {
    _scope: Scope,
}
#[derive(Clone)]
enum State {
    None,
    Owner(Arc<Account>),
    Ledger,
    Metadata,
}
thread_local! { static ACTIVE: RefCell<State> = const { RefCell::new(State::None) }; }
// `ACTIVE`'s variant, kept by [`Scope`] in the thread word, which every
// allocation and free reads with one load and no borrow flag or reference count.
const UNSCOPED: u32 = 0;
const CHARGED: u32 = 1;
const METADATA: u32 = 2;
impl State {
    fn mode(&self) -> u32 {
        match self {
            Self::None => UNSCOPED,
            Self::Owner(_) | Self::Ledger => CHARGED,
            Self::Metadata => METADATA,
        }
    }
}
#[inline(always)]
fn mode() -> u32 {
    crate::thread::word() & crate::thread::MODE
}
fn active() -> State {
    ACTIVE
        .try_with(|slot| slot.borrow().clone())
        .unwrap_or(State::None)
}
struct Scope {
    previous: Option<State>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Scope {
    fn enter(state: State) -> Self {
        let mode = state.mode();
        match ACTIVE.try_with(|slot| slot.replace(state)) {
            Ok(previous) => {
                crate::thread::set_mode(mode);
                Self {
                    previous: Some(previous),
                    _thread: std::marker::PhantomData,
                }
            }
            Err(_) => crate::owner_exhausted(OwnerKind::Ledger, 0),
        }
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            crate::thread::set_mode(previous.mode());
            if let Ok(current) = ACTIVE.try_with(|slot| slot.replace(previous)) {
                drop(current);
            }
        }
    }
}
#[derive(Clone)]
enum Tag {
    Owner(Arc<Account>),
    Ledger,
}
impl Tag {
    fn kind(&self) -> OwnerKind {
        match self {
            Self::Owner(owner) => owner.kind,
            Self::Ledger => OwnerKind::Ledger,
        }
    }
    fn reserve(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let admitted = {
            let _uncharged = Uncharged::enter();
            host_budget().0.retain_owner(self.kind(), bytes as u64)
        };
        if !admitted {
            crate::owner_exhausted(self.kind(), bytes);
        }
        if let Self::Owner(owner) = self {
            owner.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }
    fn release(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        if let Self::Owner(owner) = self {
            let before = owner.bytes.fetch_sub(bytes as u64, Ordering::Relaxed);
            assert!(before >= bytes as u64, "live allocation owns its charge");
        }
        let _uncharged = Uncharged::enter();
        host_budget().0.release_owner(self.kind(), bytes as u64);
    }
}
/// The ledger's own locks run unscoped. On Apple hosts a std `Mutex` or
/// `Condvar` is a pthread object that allocates its state on first use; under
/// a charged scope that allocation would reserve through the very lock it is
/// creating, and recurse until the stack overflows.
struct Uncharged(u32);
impl Uncharged {
    fn enter() -> Self {
        let previous = mode();
        crate::thread::set_mode(UNSCOPED);
        Self(previous)
    }
}
impl Drop for Uncharged {
    fn drop(&mut self) {
        crate::thread::set_mode(self.0);
    }
}
pub(crate) struct Record {
    owner: Tag,
    bytes: usize,
}
/// Which addresses may hold a record: a saturating count per address bucket,
/// raised before a record is inserted and lowered after it is removed, so a
/// recorded block's bucket is never zero. A free or reallocation of a block
/// whose bucket is zero was never recorded and skips the table and its lock.
/// A block reaches another thread's free only through a synchronizing
/// hand-off after its record was inserted, so a relaxed load sees its raise.
const BUCKETS: usize = 1 << 20;
static MAYBE: [AtomicU8; BUCKETS] = [const { AtomicU8::new(0) }; BUCKETS];
#[inline(always)]
fn bucket(address: usize) -> &'static AtomicU8 {
    let hash = (address as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    &MAYBE[(hash >> (64 - BUCKETS.trailing_zeros())) as usize]
}
/// A saturated bucket stays saturated: it then always answers "maybe".
fn raise(address: usize) {
    let _ = bucket(address).try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n < u8::MAX).then_some(n + 1)
    });
}
fn lower(address: usize) {
    let _ = bucket(address).try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n < u8::MAX).then(|| n - 1)
    });
}
#[inline(always)]
pub(crate) fn listed(address: usize) -> bool {
    bucket(address).load(Ordering::Relaxed) != 0
}
fn may_hold(address: usize) -> bool {
    if listed(address) {
        return true;
    }
    if ORACLE.load(Ordering::Relaxed) && oracle_holds(address) {
        crate::oracle_failed(address);
    }
    false
}
#[cold]
#[inline(never)]
fn oracle_holds(address: usize) -> bool {
    BLOCKS.get().is_some_and(|blocks| {
        blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&address)
    })
}
static BLOCKS: OnceLock<Mutex<HashMap<usize, Record>>> = OnceLock::new();
fn blocks() -> &'static Mutex<HashMap<usize, Record>> {
    BLOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) enum Allocation {
    None,
    Recorded(Record),
    Metadata,
}
pub(crate) fn before_alloc(bytes: usize) -> Allocation {
    if mode() == UNSCOPED {
        return Allocation::None;
    }
    let owner = match active() {
        State::None => return Allocation::None,
        State::Metadata => {
            Tag::Ledger.reserve(bytes);
            return Allocation::Metadata;
        }
        State::Ledger => Tag::Ledger,
        State::Owner(owner) => Tag::Owner(owner),
    };
    owner.reserve(bytes);
    Allocation::Recorded(Record { owner, bytes })
}
pub(crate) fn allocated(address: usize, allocation: Allocation) {
    if let Allocation::Recorded(record) = allocation {
        let _scope = Scope::enter(State::Metadata);
        raise(address);
        let previous = blocks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address, record);
        assert!(previous.is_none(), "live allocation addresses are unique");
    }
}
fn remove(address: usize) -> Option<Record> {
    if !may_hold(address) {
        return None;
    }
    // Removal neither allocates nor frees table backing. Avoid touching a
    // destructible TLS scope here: other TLS destructors may still free blocks.
    let record = BLOCKS
        .get()?
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&address);
    if record.is_some() {
        lower(address);
    }
    record
}
pub(crate) fn deallocated(address: usize, bytes: usize) {
    if mode() == METADATA {
        Tag::Ledger.release(bytes);
        return;
    }
    if let Some(record) = remove(address) {
        assert_eq!(
            record.bytes, bytes,
            "deallocation uses its original requested layout"
        );
        record.owner.release(bytes);
    }
}
pub(crate) fn reallocated(address: usize, old_bytes: usize, new_bytes: usize) -> Allocation {
    if mode() == METADATA {
        if new_bytes > old_bytes {
            Tag::Ledger.reserve(new_bytes - old_bytes);
        } else {
            Tag::Ledger.release(old_bytes - new_bytes);
        }
        return Allocation::Metadata;
    }
    match remove(address) {
        Some(mut record) => {
            assert_eq!(record.bytes, old_bytes);
            if new_bytes > old_bytes {
                record.owner.reserve(new_bytes - old_bytes);
            } else {
                record.owner.release(old_bytes - new_bytes);
            }
            record.bytes = new_bytes;
            Allocation::Recorded(record)
        }
        None => before_alloc(new_bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_allocation_releases_its_original_owner_on_another_thread() {
        let owner = Owner::new(OwnerKind::SessionTypes);
        let block = {
            let _scope = owner.enter();
            std::hint::black_box(Box::new([7u8; 4096]))
        };
        assert_eq!(owner.bytes(), 4096);
        std::thread::spawn(move || drop(block)).join().unwrap();
        assert_eq!(owner.bytes(), 0);
    }
    #[test]
    fn adoption_and_reallocation_preserve_one_charge_until_the_last_alias() {
        let owner = Owner::new(OwnerKind::SessionTypes);
        let mut bytes = Vec::<u64>::with_capacity(16);
        owner.adopt(bytes.as_ptr() as usize, bytes.capacity() * size_of::<u64>());
        owner.adopt(bytes.as_ptr() as usize, bytes.capacity() * size_of::<u64>());
        assert_eq!(owner.bytes(), 16 * size_of::<u64>() as u64);
        bytes.resize(128, 9);
        assert_eq!(owner.bytes(), (bytes.capacity() * size_of::<u64>()) as u64);
        drop(bytes);
        assert_eq!(owner.bytes(), 0);
        let shared = Arc::new([1u64; 64]);
        owner.adopt_arc(&*shared);
        let charged = owner.bytes();
        assert!(charged >= size_of_val(&*shared) as u64);
        let alias = shared.clone();
        owner.adopt_arc(&*alias);
        assert_eq!(owner.bytes(), charged);
        drop(shared);
        assert_eq!(owner.bytes(), charged);
        drop(alias);
        assert_eq!(owner.bytes(), 0);
    }
}
