use hirsel_rt_kernel::tasks::layout::{TaskLayout, ValueLayout};

pub(crate) fn value<T>(logical: u64) -> ValueLayout {
    ValueLayout {
        bytes: size_of::<T>(),
        align: align_of::<T>(),
        logical,
        clean: None,
    }
}
pub(crate) fn layout<X, R>(result: u64) -> TaskLayout {
    TaskLayout {
        input: value::<X>(0),
        result: value::<R>(result),
    }
}
