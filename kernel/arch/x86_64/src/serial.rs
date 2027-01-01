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

//! 16550-compatible serial port, polled.
//!
//! Register layout from the TI/National PC16550D datasheet, section 8 "Registers".
//! The target laptops have no such port: [`Uart::init`] must notice, and writing
//! must never hang the kernel.

use crate::port::PortIo;

/// Conventional address of the first PC serial port.
pub const COM1: u16 = 0x3f8;

const DATA: u16 = 0; // receive / transmit buffer; divisor low byte while DLAB is set
const INTERRUPT_ENABLE: u16 = 1; // divisor high byte while DLAB is set
const FIFO_CONTROL: u16 = 2;
const LINE_CONTROL: u16 = 3;
const MODEM_CONTROL: u16 = 4;
const LINE_STATUS: u16 = 5;
const SCRATCH: u16 = 7;

const LINE_STATUS_DATA_READY: u8 = 1 << 0;
const LINE_STATUS_TRANSMIT_EMPTY: u8 = 1 << 5;
const DIVISOR_LATCH: u8 = 1 << 7;
const EIGHT_BITS_NO_PARITY_ONE_STOP: u8 = 0b11;
const ENABLE_AND_CLEAR_FIFOS: u8 = 0b111;
const LOOPBACK: u8 = 1 << 4;
const READY_TO_SEND_AND_OUTPUTS: u8 = 0b1111;

/// Polls before giving up on the device. A port read takes about a microsecond and a
/// full FIFO drains in under 2 ms at 115200 baud, so a working device never gets here.
const PATIENCE: u32 = 100_000;

/// No working serial port at this address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Absent;

#[derive(Debug)]
pub struct Uart<P> {
    base: u16,
    ports: P,
}

impl<P: PortIo> Uart<P> {
    pub const fn new(base: u16, ports: P) -> Self {
        Self { base, ports }
    }

    /// Sets 115200 baud, 8N1, and proves the device exists with its loopback mode.
    pub fn init(&self) -> Result<(), Absent> {
        const PROBE: u8 = 0xa5;
        self.write(INTERRUPT_ENABLE, 0);
        self.write(LINE_CONTROL, DIVISOR_LATCH);
        self.write(DATA, 1); // divisor 1 = 115200 baud
        self.write(INTERRUPT_ENABLE, 0); // divisor, high byte
        self.write(LINE_CONTROL, EIGHT_BITS_NO_PARITY_ONE_STOP);
        self.write(FIFO_CONTROL, ENABLE_AND_CLEAR_FIFOS);
        self.write(MODEM_CONTROL, LOOPBACK);
        self.write(DATA, PROBE);
        // An empty port reads as 0xff: "ready" at once, but with the wrong byte.
        if !self.wait_for(LINE_STATUS_DATA_READY) || self.read(DATA) != PROBE {
            return Err(Absent);
        }
        self.write(MODEM_CONTROL, READY_TO_SEND_AND_OUTPUTS);
        Ok(())
    }

    /// Sends one byte, or drops it if the device stops responding.
    pub fn send(&self, byte: u8) {
        if self.wait_for(LINE_STATUS_TRANSMIT_EMPTY) {
            self.write(DATA, byte);
        }
    }

    /// What somebody has left in the register that the device does not use for anything.
    pub fn note(&self) -> u8 {
        self.read(SCRATCH)
    }

    fn wait_for(&self, status: u8) -> bool {
        (0..PATIENCE).any(|_| self.read(LINE_STATUS) & status != 0)
    }

    fn read(&self, register: u16) -> u8 {
        self.ports.read_u8(self.base + register)
    }

    fn write(&self, register: u16, value: u8) {
        self.ports.write_u8(self.base + register, value);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    /// Behaves like the chip for the registers we use.
    #[derive(Default)]
    struct FakeChip {
        registers: RefCell<[u8; 8]>,
        looped_back: RefCell<Option<u8>>,
        sent: RefCell<Vec<u8>>,
        stuck: bool,
    }

    impl PortIo for &FakeChip {
        fn read_u8(&self, port: u16) -> u8 {
            match port - COM1 {
                DATA => self.looped_back.borrow_mut().take().unwrap_or(0),
                LINE_STATUS => {
                    let ready = if self.looped_back.borrow().is_some() { LINE_STATUS_DATA_READY } else { 0 };
                    ready | if self.stuck { 0 } else { LINE_STATUS_TRANSMIT_EMPTY }
                }
                other => self.registers.borrow()[usize::from(other)],
            }
        }

        fn write_u8(&self, port: u16, value: u8) {
            let register = port - COM1;
            let divisor = self.registers.borrow()[usize::from(LINE_CONTROL)] & DIVISOR_LATCH != 0;
            let looping = self.registers.borrow()[usize::from(MODEM_CONTROL)] & LOOPBACK != 0;
            if register == DATA && !divisor {
                if looping {
                    *self.looped_back.borrow_mut() = Some(value);
                } else {
                    self.sent.borrow_mut().push(value);
                }
            } else {
                self.registers.borrow_mut()[usize::from(register)] = value;
            }
        }
    }

    /// What a laptop without the chip answers: all bits set, writes ignored.
    struct Nothing;
    impl PortIo for Nothing {
        fn read_u8(&self, _: u16) -> u8 {
            0xff
        }
        fn write_u8(&self, _: u16, _: u8) {}
    }

    #[test]
    fn a_working_port_is_configured_and_left_out_of_loopback() {
        let chip = FakeChip::default();
        let uart = Uart::new(COM1, &chip);
        assert_eq!(uart.init(), Ok(()));
        uart.send(b'A');
        assert_eq!(*chip.sent.borrow(), b"A");
        let registers = chip.registers.borrow();
        assert_eq!(registers[usize::from(LINE_CONTROL)], EIGHT_BITS_NO_PARITY_ONE_STOP);
        assert_eq!(registers[usize::from(INTERRUPT_ENABLE)], 0);
    }

    #[test]
    fn a_machine_without_serial_port_is_detected() {
        assert_eq!(Uart::new(COM1, Nothing).init(), Err(Absent));
    }

    #[test]
    fn a_stuck_port_drops_bytes_instead_of_hanging() {
        let chip = FakeChip { stuck: true, ..Default::default() };
        Uart::new(COM1, &chip).send(b'A');
        assert!(chip.sent.borrow().is_empty());
    }
}
