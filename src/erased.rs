//! Shared ownership of a value whose type is forgotten, which is what each of
//! the filesystems that are passed around as one type holds, along with a
//! vtable for that type.

use core::ptr::NonNull;

use alloc::sync::Arc;

/// Give up a strong reference to `value`, for a pointer to it.
///
/// The pointer comes from [`Arc::into_raw`], so that it may reach the
/// reference counts as well as the value.
pub(crate) fn into_raw<T>(value: T) -> NonNull<()> {
    let pointer = Arc::into_raw(Arc::new(value)).cast_mut();
    // SAFETY: `Arc::into_raw` never returns null.
    unsafe { NonNull::new_unchecked(pointer) }.cast()
}

/// Give back the strong reference of `pointer`.
///
/// # Safety
///
/// `pointer` must have come from [`into_raw`] or [`clone`] for a `T`, and is
/// not to be used again after this.
pub(crate) unsafe fn drop<T>(pointer: NonNull<()>) {
    // SAFETY: Upheld by the caller.
    core::mem::drop(unsafe { Arc::from_raw(pointer.cast::<T>().as_ptr().cast_const()) });
}

/// Take another strong reference to what `pointer` is to.
///
/// # Safety
///
/// `pointer` must have come from [`into_raw`] or [`clone`] for a `T`, and the
/// strong reference that it is must not have been given back.
pub(crate) unsafe fn clone<T>(pointer: NonNull<()>) -> NonNull<()> {
    // SAFETY: Upheld by the caller.
    unsafe { Arc::increment_strong_count(pointer.cast::<T>().as_ptr().cast_const()) };
    pointer
}

/// The value behind `pointer`.
///
/// # Safety
///
/// `pointer` must have come from [`into_raw`] or [`clone`] for a `T`, and the
/// strong reference that it is must be kept for as long as `'a`.
pub(crate) unsafe fn get<'a, T>(pointer: NonNull<()>) -> &'a T {
    // SAFETY: Upheld by the caller.
    unsafe { pointer.cast::<T>().as_ref() }
}
