//! Contract between the tests of the kernel and `user/src/bin/probe.rs`, the program that they
//! run instead of the first one: what it does depends on the number that it starts with.
//! There is another number, the detail, in `rsi`.

/// Says hello, and ends with the detail as its code.
pub const HELLO: u64 = 0;
/// Makes calls with mistakes, and checks what the kernel answers. Ends with 0 if all is right,
/// like those below.
pub const CALLS: u64 = 1;
/// Checks for a while that its registers do not change by themselves. The detail makes them
/// different from those of other programs.
pub const REGISTERS: u64 = 2;
/// Lets the kernel in while its stack pointer is not that of a stack.
pub const STACKS: u64 = 3;
/// Asks for something from outside the machine, and never ends.
pub const WAIT: u64 = 4;
