use super::{BorrowToken, RawSlot, Worker};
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
    assert!(
        catch_unwind(AssertUnwindSafe(
            || worker.end_dispatch(BorrowToken::Row(at))
        ))
        .is_err()
    );
    let mut token = BorrowToken::Row(at);
    assert!(catch_unwind(AssertUnwindSafe(|| worker.promote(&mut token))).is_err());
}

#[test]
fn a_row_release_requires_an_active_borrow() {
    let (loader, slot) = slot();
    let mut worker = loader.worker();
    let (_, token) = worker.begin_dispatch(&slot).unwrap();
    let BorrowToken::Row(at) = token else {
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
