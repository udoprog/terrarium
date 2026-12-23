//! What locks are made from, which [`erase`] makes a [`Lock`] of.

use core::marker::PhantomData;
use core::ptr::NonNull;

use alloc::boxed::Box;

use terrarium_core::backend::LockVTable;

use crate::Lock;

/// The vtable of a `T`, of which there is only the one.
struct VTableOf<T> {
    _value: PhantomData<T>,
}

impl<T> VTableOf<T>
where
    T: Send + 'static,
{
    // SAFETY: The entry is only called with a pointer to the `T` that was
    // leaked in `erase`, once, and it can be sent to any thread.
    const VTABLE: &'static LockVTable =
        &unsafe { LockVTable::new(|pointer| drop(Box::from_raw(pointer.cast::<T>().as_ptr()))) };
}

/// The lock that is held for as long as `lock` is kept, which unlocks when it
/// is dropped.
pub(crate) fn erase<T>(lock: T) -> Lock
where
    T: Send + 'static,
{
    let pointer = NonNull::from(Box::leak(Box::new(lock))).cast();
    // SAFETY: The vtable is the one for what was just leaked, which only what
    // is returned has the pointer to.
    unsafe { Lock::from_raw(pointer, VTableOf::<T>::VTABLE) }
}
