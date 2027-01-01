// Copyright 2027 V01D-RST
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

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
