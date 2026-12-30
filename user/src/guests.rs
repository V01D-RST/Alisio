//! Programs of other systems: see `alisio_abi::program::ENTER`.

use alisio_abi::program::*;

use crate::call;

/// Goes on with the program in `space`, until it needs something.
///
/// # Safety
/// From here on, this thread must not use anything of its own below [`UPPER_PART`].
pub unsafe fn enter(space: Handle, guest: &mut Guest) -> Result<Reason, Error> {
    // SAFETY: promised by the caller. The kernel only writes in the guest, and anything is valid there.
    unsafe { call(ENTER, [space.0.into(), &raw mut *guest as u64]) }.map(Reason)
}
