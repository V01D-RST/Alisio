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

//! Turns what the CPU says about an exception into something a person can act on.
//!
//! Section, table and figure numbers are from the Intel SDM vol. 3A, order number 253668-093.

use core::fmt;
use core::ops::Range;

#[derive(Clone, Debug)]
pub struct Exception {
    pub vector: u64,
    pub error_code: u64,
    /// CR2. Only meaningful for page faults and what follows from them.
    pub fault_address: u64,
    /// Unmapped page below the running kernel stack.
    pub stack_guard: Range<u64>,
}

/// Bits of the page-fault error code (figure 5-12).
const PRESENT: u64 = 1 << 0;
const WRITE: u64 = 1 << 1;
const RESERVED_BIT: u64 = 1 << 3;
const INSTRUCTION_FETCH: u64 = 1 << 4;

const DOUBLE_FAULT: u64 = 8;
pub const PAGE_FAULT: u64 = 14;

/// Whether a page fault with this error code was a write where there was a page that does not allow it.
pub fn is_write_to_protected(error_code: u64) -> bool {
    error_code & (PRESENT | WRITE | RESERVED_BIT) == PRESENT | WRITE
}

/// Shows the cause on one line.
impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let address = self.fault_address;
        match self.vector {
            // CR2 is updated even when the page fault cannot be delivered (7.15, "Interrupt 14").
            PAGE_FAULT | DOUBLE_FAULT if self.stack_guard.contains(&address) => {
                write!(f, "kernel stack overflow at {address:#x}")
            }
            PAGE_FAULT => self.describe_page_fault(f),
            DOUBLE_FAULT => write!(f, "double fault (#DF), last page fault at {address:#x}"),
            vector => {
                match name(vector) {
                    Some(name) => f.write_str(name)?,
                    None => write!(f, "unexpected exception {vector}")?,
                }
                if self.error_code != 0 { write!(f, ", error code {:#x}", self.error_code) } else { Ok(()) }
            }
        }
    }
}

impl Exception {
    fn describe_page_fault(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let is = |bit| self.error_code & bit != 0;
        let address = self.fault_address;
        let access = match () {
            () if is(INSTRUCTION_FETCH) => "execution",
            () if is(WRITE) => "write",
            () => "read",
        };
        if is(RESERVED_BIT) {
            return write!(f, "corrupt page tables for the {access} of {address:#x}");
        }
        let preposition = if access == "write" { "to" } else { "of" };
        let target = match access {
            _ if !is(PRESENT) => "unmapped",
            "execution" => "non-executable",
            "write" => "read-only",
            _ => "protected",
        };
        if address < 4096 && !is(PRESENT) {
            f.write_str("null pointer: ")?;
        }
        write!(f, "{access} {preposition} {target} memory at {address:#x}")
    }
}

/// Table 7-1.
fn name(vector: u64) -> Option<&'static str> {
    Some(match vector {
        0 => "division error (#DE)",
        1 => "debug exception (#DB)",
        2 => "non-maskable interrupt (NMI)",
        3 => "breakpoint (#BP)",
        4 => "overflow (#OF)",
        5 => "bound range exceeded (#BR)",
        6 => "invalid instruction (#UD)",
        7 => "floating-point unit not available (#NM)",
        10 => "invalid TSS (#TS)",
        11 => "segment not present (#NP)",
        12 => "stack segment fault (#SS)",
        13 => "general protection fault (#GP)",
        16 => "x87 floating-point error (#MF)",
        17 => "alignment check (#AC)",
        18 => "machine check (#MC)",
        19 => "SIMD floating-point error (#XM)",
        20 => "virtualization exception (#VE)",
        21 => "control protection exception (#CP)",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    fn cause(vector: u64, error_code: u64, fault_address: u64) -> std::string::String {
        Exception { vector, error_code, fault_address, stack_guard: 0x7000..0x8000 }.to_string()
    }

    #[test]
    fn page_faults_say_what_was_attempted_and_where() {
        assert_eq!(cause(14, 0b0_0000, 0xdead_b000), "read of unmapped memory at 0xdeadb000");
        assert_eq!(cause(14, 0b0_0010, 0xdead_b000), "write to unmapped memory at 0xdeadb000");
        assert_eq!(cause(14, 0b1_0000, 0xdead_b000), "execution of unmapped memory at 0xdeadb000");
        assert_eq!(cause(14, 0b0_0011, 0xdead_b000), "write to read-only memory at 0xdeadb000");
        assert_eq!(cause(14, 0b1_0001, 0xdead_b000), "execution of non-executable memory at 0xdeadb000");
        assert_eq!(cause(14, 0b0_0001, 0xdead_b000), "read of protected memory at 0xdeadb000");
        assert_eq!(cause(14, 0b0_1001, 0xdead_b000), "corrupt page tables for the read of 0xdeadb000");
    }

    #[test]
    fn a_write_to_a_page_that_is_there_is_not_like_the_others() {
        assert!(is_write_to_protected(0b0_0111) && is_write_to_protected(0b0_0011));
        // Nothing there, a read, code that is not, and tables that are wrong.
        assert!([0b0_0110, 0b0_0101, 0b1_0101, 0b0_1111].iter().all(|code| !is_write_to_protected(*code)));
    }

    #[test]
    fn the_first_page_is_reported_as_a_null_pointer() {
        assert_eq!(cause(14, 0b10, 0), "null pointer: write to unmapped memory at 0x0");
        assert_eq!(cause(14, 0b00, 0xfff), "null pointer: read of unmapped memory at 0xfff");
        assert_eq!(cause(14, 0b00, 0x1000), "read of unmapped memory at 0x1000");
    }

    #[test]
    fn running_out_of_stack_is_recognised_in_both_forms_it_takes() {
        assert_eq!(cause(14, 0b10, 0x7ff8), "kernel stack overflow at 0x7ff8");
        // The CPU could not push the page fault either.
        assert_eq!(cause(8, 0, 0x7000), "kernel stack overflow at 0x7000");
        assert_eq!(cause(14, 0b10, 0x8000), "write to unmapped memory at 0x8000");
        assert_eq!(cause(8, 0, 0x8000), "double fault (#DF), last page fault at 0x8000");
    }

    #[test]
    fn other_exceptions_are_named_and_unknown_ones_numbered() {
        assert_eq!(cause(6, 0, 0x7000), "invalid instruction (#UD)");
        assert_eq!(cause(13, 0, 0x7000), "general protection fault (#GP)");
        assert_eq!(cause(13, 0x18, 0), "general protection fault (#GP), error code 0x18");
        assert_eq!(cause(2, 0, 0), "non-maskable interrupt (NMI)");
        assert_eq!(cause(15, 0, 0), "unexpected exception 15");
        assert_eq!(cause(400, 0, 0), "unexpected exception 400");
    }
}
