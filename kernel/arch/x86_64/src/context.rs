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

//! Changing from one stack to another, which is what changing threads is.

use core::arch::naked_asm;

/// What [`switch`] leaves on a stack: the registers that a function must preserve, in the
/// order that it takes them back, and where to continue. The rest are lost, as in any other
/// call, and the kernel does not use vector registers.
#[repr(C)]
struct Saved {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    rbx: u64,
    rbp: u64,
    continue_at: u64,
}

/// Prepares a new stack that ends at `top`, so that the first [`switch`] to it calls
/// `entry(argument)`. Returns the stack pointer to give it.
///
/// # Safety
/// There must be writable memory below `top`, a multiple of 16, for this use only.
pub unsafe fn prepare<T>(top: *mut u8, entry: extern "sysv64" fn(*mut T) -> !, argument: *mut T) -> u64 {
    let saved = Saved {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: argument as u64,
        rbx: entry as *const () as u64,
        rbp: 0, // ends the frame-pointer chain
        continue_at: begin as *const () as u64,
    };
    // SAFETY: promised by the caller.
    unsafe {
        let place = top.cast::<Saved>().sub(1);
        place.write(saved);
        place as u64
    }
}

/// The stack is empty here, and so as aligned as its end: that is what a call needs.
#[unsafe(naked)]
extern "sysv64" fn begin() -> ! {
    naked_asm!("mov rdi, r12", "call rbx", "ud2")
}

/// Continues on another stack, where [`prepare`] or an earlier `switch` left it. This call
/// returns when something switches back to the stack pointer that it leaves in `from`.
///
/// # Safety
/// `to` must come from one of those, and be used only once. Whoever switches back must do it
/// after `from` is written, and nothing may touch this stack in the meantime. Interrupts must
/// be off, unless their handlers never switch.
#[unsafe(naked)]
pub unsafe extern "sysv64" fn switch(from: *mut u64, to: u64) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        // The CPU guesses where a `ret` goes from the last 32 calls or fewer, which are of
        // another stack. These replace them, so that neither the kernel nor the next program
        // follow what the previous one left (docs.kernel.org, "Spectre variant 2").
        "mov eax, 32",
        "2:",
        "call 4f",
        "3:",
        "pause", // where the wrong guesses stay
        "lfence",
        "jmp 3b",
        "4:",
        "add rsp, 8",
        "dec eax",
        "jnz 2b",
        "lfence",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    /// Two stacks that take turns, and what they did.
    struct Conversation {
        main: u64,
        other: u64,
        said: Vec<u64>,
    }

    extern "sysv64" fn answer(conversation: *mut Conversation) -> ! {
        let local = 0u128; // needs a stack that is aligned
        assert_eq!((&raw const local as u64) % 16, 0);
        let mut number = 0;
        loop {
            // SAFETY: only one of the stacks runs at a time, and the test keeps both.
            unsafe {
                (*conversation).said.push(number * 10);
                switch(&raw mut (*conversation).other, (*conversation).main);
            }
            number += 1;
        }
    }

    #[test]
    fn two_stacks_take_turns_without_disturbing_each_other() {
        let mut stack = vec![0u128; 64 * 1024 / 16];
        let mut conversation = Conversation { main: 0, other: 0, said: vec![] };
        let shared = &raw mut conversation;
        // SAFETY: the stack is large enough for `answer`, and lives longer than its use. The
        // operating system does not mind which stack a thread uses.
        unsafe {
            (*shared).other = prepare(stack.as_mut_ptr_range().end.cast(), answer, shared);
            for number in 1..=3 {
                (*shared).said.push(number);
                switch(&raw mut (*shared).main, (*shared).other);
            }
            assert_eq!((*shared).said, [1, 0, 2, 10, 3, 20]);
        }
    }
}
