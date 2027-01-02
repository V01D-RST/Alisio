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

//! With a controller and a keyboard that only do what the manual says, and complain about what it forbids.

use std::collections::VecDeque;

use super::*;

/// How this one is, besides what the manual says.
#[derive(Clone, Copy, Default)]
struct Manners {
    /// Looks at the status until it has done something.
    delay: u32,
    /// The settings cannot have the bit to translate.
    cannot_translate: bool,
    /// The keyboard does not answer to these.
    ignores: &'static [u8],
    /// How many times the keyboard asks to repeat what comes.
    misunderstands: usize,
    /// Keys that somebody presses before each answer.
    is_typing: &'static [u8],
}

struct Pc {
    manners: Manners,
    settings: u8,
    /// What there is to read, and the bits of the status that come with it. The first one is in the buffer.
    output: VecDeque<(u8, u8)>,
    busy: u32,
    /// The next byte is for this command.
    command: Option<u8>,
    /// The next byte is for this order to the keyboard.
    order: Option<u8>,
    lights: u8,
    sends_keys: bool,
    time: u64,
}

impl Pc {
    /// As the firmware could leave it: with a mouse, and with things that nobody has read.
    fn new(manners: Manners) -> Self {
        Self {
            manners,
            settings: 0x07 | KEYBOARD_IS_OFF,
            output: [(0x1e, 0), (0x08, IS_OF_MOUSE), (0x9e, 0)].into(),
            busy: 0,
            command: None,
            order: None,
            lights: 0xff,
            sends_keys: false,
            time: 0,
        }
    }

    fn press(&mut self, codes: &[u8]) {
        self.output.extend(codes.iter().map(|code| (*code, 0)));
    }

    /// The keyboard receives something.
    fn receive(&mut self, byte: u8) {
        assert_eq!(self.settings & KEYBOARD_IS_OFF, 0, "nobody hears it");
        self.press(self.manners.is_typing);
        if self.manners.misunderstands > 0 {
            self.manners.misunderstands -= 1;
            self.press(&[REPEAT]);
            return;
        }
        if self.manners.ignores.contains(&byte) {
            return;
        }
        match (self.order.take(), byte) {
            (Some(SET_LIGHTS), lights) if lights < 0x80 => {
                assert_eq!(lights & !0x07, 0, "those are reserved");
                self.lights = lights;
            }
            (_, SET_LIGHTS) => self.order = Some(SET_LIGHTS),
            (_, SEND_KEYS) => self.sends_keys = true,
            _ => panic!("nobody asks for {byte:#x}"),
        }
        self.press(&[UNDERSTOOD]);
    }

    fn listen(&mut self) {
        assert_eq!(self.busy, 0, "it has not read what came before");
        self.busy = self.manners.delay;
    }
}

impl Ports for &mut Pc {
    fn status(&mut self) -> Result<u8, Error> {
        let is_busy = self.busy > 0;
        self.busy = self.busy.saturating_sub(1);
        // What it has to say comes after it has read what it was told.
        let output = self.output.front().filter(|_| !is_busy).map_or(0, |(_, bits)| HAS_SOMETHING | bits);
        Ok(if is_busy { IS_BUSY } else { 0 } | output)
    }

    fn read(&mut self) -> Result<u8, Error> {
        Ok(self.output.pop_front().expect("there must be something").0)
    }

    fn write(&mut self, byte: u8) -> Result<(), Error> {
        self.listen();
        match self.command.take() {
            Some(WRITE_SETTINGS) => {
                assert_eq!(byte & 0x8c, self.settings & 0x8c, "they are reserved, or of the firmware");
                self.settings = if self.manners.cannot_translate { byte & !TRANSLATES } else { byte };
            }
            Some(_) => unreachable!("no other command waits for something"),
            None => self.receive(byte),
        }
        Ok(())
    }

    fn order(&mut self, command: u8) -> Result<(), Error> {
        self.listen();
        assert_eq!(self.command, None, "it waits for a byte");
        match command {
            READ_SETTINGS => {
                const OFF: u8 = KEYBOARD_IS_OFF | MOUSE_IS_OFF;
                assert_eq!(self.settings & OFF, OFF, "something else could come first");
                assert!(self.output.is_empty(), "it would be lost");
                self.output.push_back((self.settings, 0));
            }
            WRITE_SETTINGS => self.command = Some(command),
            DISABLE_KEYBOARD => self.settings |= KEYBOARD_IS_OFF,
            ENABLE_KEYBOARD => self.settings &= !KEYBOARD_IS_OFF,
            DISABLE_MOUSE => self.settings |= MOUSE_IS_OFF,
            _ => panic!("nobody asks for {command:#x}"),
        }
        Ok(())
    }

    fn rest(&mut self) {
        self.time += REST;
    }
}

const CAPS: Lights = Lights { caps: true, num: false };

fn read_all(controller: &mut Controller<&mut Pc>) -> Vec<u8> {
    std::iter::from_fn(|| controller.read().unwrap()).collect()
}

#[test]
fn it_sends_keys_with_an_interrupt_whatever_there_was() {
    for (delay, before, after) in [(0, 0x17, 0x65), (1, 0x17, 0x65), (7, 0x17, 0x65), (0, 0x00, 0x61)] {
        let mut pc = Pc::new(Manners { delay, ..Manners::default() });
        pc.settings = before;
        let mut controller = Controller::start(&mut pc).unwrap();
        assert_eq!(controller.start_keyboard(CAPS), Ok(true));
        assert_eq!(read_all(&mut controller), [], "that was from before");
        controller.ports.press(&[0x1e, 0x9e]);
        assert_eq!(read_all(&mut controller), [0x1e, 0x9e]);
        assert_eq!(controller.set_lights(Lights { caps: true, num: true }), Ok(true));
        assert_eq!((pc.settings, pc.lights, pc.sends_keys), (after, 0x06, true));
    }
}

#[test]
fn a_keyboard_that_does_not_answer_can_be_used() {
    for ignores in [&[SEND_KEYS][..], &[SET_LIGHTS], &[0x04], &[SEND_KEYS, SET_LIGHTS]] {
        let mut pc = Pc::new(Manners { ignores, ..Manners::default() });
        let mut controller = Controller::start(&mut pc).unwrap();
        assert_eq!(controller.start_keyboard(CAPS), Ok(false));
        controller.ports.press(&[0x1e]);
        assert_eq!(read_all(&mut controller), [0x1e]);
        // It has time to answer, but nobody notices.
        assert!((PATIENCE..1_000_000_000).contains(&pc.time), "{} ns", pc.time);
        assert_eq!(pc.lights, 0xff);
    }
}

#[test]
fn what_the_keyboard_does_not_understand_is_repeated_a_few_times() {
    for (misunderstands, expected) in [(1, true), (2, true), (3, false), (usize::MAX, false)] {
        let mut pc = Pc::new(Manners { misunderstands, ..Manners::default() });
        let mut controller = Controller::start(&mut pc).unwrap();
        assert_eq!(controller.set_lights(CAPS), Ok(expected), "{misunderstands} times");
        assert_eq!(pc.lights, if expected { 0x04 } else { 0xff });
    }
}

#[test]
fn nothing_that_is_typed_meanwhile_is_lost() {
    let mut pc = Pc::new(Manners { is_typing: &[0x1e, 0x9e], ..Manners::default() });
    let mut controller = Controller::start(&mut pc).unwrap();
    assert_eq!(controller.start_keyboard(CAPS), Ok(true));
    controller.ports.press(&[0x30]);
    assert_eq!(read_all(&mut controller), [0x1e, 0x9e, 0x1e, 0x9e, 0x1e, 0x9e, 0x30]);
    // If nobody reads it, there is a limit.
    for _ in 0..100 {
        assert_eq!(controller.set_lights(CAPS), Ok(true));
    }
    assert_eq!(read_all(&mut controller).len(), controller.waiting.len());
}

#[test]
fn what_is_of_the_mouse_or_damaged_is_not_a_key() {
    let mut pc = Pc::new(Manners::default());
    let mut controller = Controller::start(&mut pc).unwrap();
    let all = [(0x1e, 0), (0x1f, IS_OF_MOUSE), (0x20, WAS_DAMAGED), (0x21, WAS_LATE), (0x22, 0)];
    controller.ports.output.extend(all);
    assert_eq!(read_all(&mut controller), [0x1e, LOST, LOST, 0x22]);
    // If there is always something of the mouse, it does not wait for ever for a key.
    controller.ports.output.extend([(0x1f, IS_OF_MOUSE); 16]);
    controller.ports.press(&[0x1e]);
    assert_eq!([(); 3].map(|()| controller.read()), [Ok(None), Ok(Some(0x1e)), Ok(None)]);
}

#[test]
fn without_a_controller_there_is_no_keyboard() {
    /// Nobody answers, or it always is the same.
    struct Nothing(u8, u64);
    impl Ports for &mut Nothing {
        fn status(&mut self) -> Result<u8, Error> {
            Ok(self.0)
        }
        fn read(&mut self) -> Result<u8, Error> {
            Ok(0)
        }
        fn write(&mut self, _: u8) -> Result<(), Error> {
            Ok(())
        }
        fn order(&mut self, _: u8) -> Result<(), Error> {
            Ok(())
        }
        fn rest(&mut self) {
            self.1 += REST;
        }
    }
    for status in [0x00, 0x01, 0x02, 0x03, 0x21, 0xff] {
        let mut nothing = Nothing(status, 0);
        assert_eq!(Controller::start(&mut nothing).err(), Some(Problem::NoController), "{status:#x}");
        assert!(nothing.1 < 1_000_000_000);
    }
    let mut pc = Pc::new(Manners { cannot_translate: true, ..Manners::default() });
    assert_eq!(Controller::start(&mut pc).err(), Some(Problem::CannotTranslate));
}
