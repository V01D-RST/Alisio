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

//! Contract between test kernels and the `xtask` runner, over QEMU's `isa-debug-exit` device.
//!
//! Writing `v` to the port ends QEMU with process status `(v << 1) | 1`, so a
//! kernel verdict can never be confused with status 0 (reset or normal quit).

pub const EXIT_PORT: u16 = 0xf4;
pub const EXIT_SUCCESS: u32 = 0x10;
pub const EXIT_FAILURE: u32 = 0x11;

/// Process status QEMU ends with after the kernel writes `value` to [`EXIT_PORT`].
pub const fn process_status(value: u32) -> i32 {
    ((value << 1) | 1) as i32
}
