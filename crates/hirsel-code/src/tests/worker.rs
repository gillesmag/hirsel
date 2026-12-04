use super::{BorrowKind, RawSlot, Worker};
use crate::{Config, Loader, RawCode};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn slot() -> (Loader, RawSlot) {
    let loader = Loader::new(Config {
        band_bytes: 0,
        ..crate::tests::config()
    })
    .unwrap();
    let slot = loader.raw_slot();
    // The test borrows the row without calling its entry.
    let code = RawCode {
        image: None,
        entry: 1,
        descriptor: 0,
    };
    assert_eq!(slot.activate(0, &code), Ok(1));
    (loader, slot)
}

fn rejects_invalid_release(worker: &mut Worker, at: usize) {
    let token = worker.token(BorrowKind::Row(at));
    assert!(catch_unwind(AssertUnwindSafe(|| worker.end_dispatch(token))).is_err());
    let mut token = worker.token(BorrowKind::Row(at));
    assert!(catch_unwind(AssertUnwindSafe(|| worker.promote(&mut token))).is_err());
}

#[test]
fn a_row_release_requires_an_active_borrow() {
    let (loader, slot) = slot();
    let mut worker = loader.worker();
    let (_, token) = worker.begin_dispatch(&slot).unwrap();
    let BorrowKind::Row(at) = token.kind else {
        panic!("the first dispatch uses a row");
    };
    worker.end_dispatch(token);

    rejects_invalid_release(&mut worker, at);
    assert_eq!(worker.active_borrows(), 0);
    worker.park();
    rejects_invalid_release(&mut worker, at);
    let (_, mut token) = worker.begin_dispatch(&slot).unwrap();
    worker.promote(&mut token);
    worker.end_dispatch(token);
    assert_eq!(worker.active_borrows(), 0);
}

#[test]
fn a_foreign_token_cannot_release_or_promote_a_local_borrow() {
    let (loader, slot) = slot();
    let mut owner = loader.worker();
    let mut other = loader.worker();
    let (_, for_end) = owner.begin_dispatch(&slot).unwrap();
    let (_, mut for_promote) = owner.begin_dispatch(&slot).unwrap();
    let (_, local) = other.begin_dispatch(&slot).unwrap();

    assert!(catch_unwind(AssertUnwindSafe(|| other.end_dispatch(for_end))).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| other.promote(&mut for_promote))).is_err());
    assert_eq!((owner.active_borrows(), other.active_borrows()), (2, 1));

    let mut moved = Box::new(owner);
    moved.promote(&mut for_promote);
    other.end_dispatch(for_promote);
    other.end_dispatch(local);
    assert_eq!((moved.active_borrows(), other.active_borrows()), (1, 0));
}
