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

//! Devices for the simulated controller: what each one says about itself, and what it does.

use std::collections::VecDeque;

use super::super::Speed;

/// What a device does with a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Data(Vec<u8>),
    Done,
    /// It says that it does not know how to do that.
    Stall,
    /// What comes makes no sense.
    Broken,
    Silence,
}

/// A device. What all of them do is in the controller, and here only what makes each one different.
#[derive(Clone, Debug)]
pub struct Gadget {
    pub speed: Speed,
    pub device: Vec<u8>,
    pub configuration: Vec<u8>,
    /// What it says about itself cannot be understood.
    pub lies: bool,
    /// How many ports it has, if it is a hub.
    pub ports: u8,
    /// What is waiting in its endpoints, with the address of each one. In those where data goes out, it is what it
    /// will do with it: if there is nothing, it takes it.
    pub data: VecDeque<(u8, Answer)>,
    /// What has gone out, once for each time.
    pub received: Vec<(u8, Vec<u8>)>,
    /// What it does instead of taking an address, and instead of answering a request with that number. Each
    /// one is used once.
    pub at_address: VecDeque<Answer>,
    pub faults: Vec<(u8, Answer)>,
    /// What it answers to a request that is of its kind.
    pub answers: Vec<([u8; 8], Answer)>,
    /// The requests of its kind that have come, with their data.
    pub asked: Vec<([u8; 8], Vec<u8>)>,
}

fn max_of(speed: Speed) -> u8 {
    match speed {
        Speed::Low => 8,
        Speed::Full => 16,
        Speed::High => 64,
        Speed::Super => 9,
    }
}

pub fn interface(number: u8, class: [u8; 3], endpoints: &[Vec<u8>]) -> Vec<u8> {
    let count = endpoints.len() as u8;
    [&[9, 4, number, 0, count, class[0], class[1], class[2], 0][..], &endpoints.concat()].concat()
}

pub fn endpoint(address: u8, kind: u8, max: u16, interval: u8, speed: Speed) -> Vec<u8> {
    let [low, high] = max.to_le_bytes();
    let mut bytes = vec![7, 5, address, kind, low, high, interval];
    if speed == Speed::Super {
        let [low, high] = if kind == 3 { max.to_le_bytes() } else { [0; 2] };
        bytes.extend([6, 48, 0, 0, low, high]);
    }
    bytes
}

impl Gadget {
    pub fn new(speed: Speed, class: u8, model: u16, interfaces: &[Vec<u8>]) -> Self {
        let [low, high] = model.to_le_bytes();
        let device = vec![18, 1, 0, 2, class, 0, 0, max_of(speed), 0x27, 0x06, low, high, 0, 1, 1, 2, 3, 1];
        let rest = interfaces.concat();
        let [size, more] = (9 + rest.len() as u16).to_le_bytes();
        let start = [9, 2, size, more, interfaces.len() as u8, 1, 0, 0x80, 50];
        Self {
            speed,
            device,
            configuration: [&start[..], &rest].concat(),
            lies: false,
            ports: 0,
            data: VecDeque::new(),
            received: Vec::new(),
            at_address: VecDeque::new(),
            faults: Vec::new(),
            answers: Vec::new(),
            asked: Vec::new(),
        }
    }

    pub fn keyboard(speed: Speed) -> Self {
        let interval = if speed == Speed::High { 7 } else { 10 };
        Self::new(speed, 0, 1, &[interface(0, [3, 1, 1], &[endpoint(0x81, 3, 8, interval, speed)])])
    }

    pub fn stick(speed: Speed) -> Self {
        let max = match speed {
            Speed::Super => 1024,
            Speed::High => 512,
            _ => 64,
        };
        let endpoints = [endpoint(0x81, 2, max, 0, speed), endpoint(0x02, 2, max, 0, speed)];
        Self::new(speed, 0, 2, &[interface(0, [8, 6, 0x50], &endpoints)])
    }

    /// A keyboard that also has other keys.
    pub fn double(speed: Speed) -> Self {
        let interval = if speed == Speed::High { 7 } else { 10 };
        let keys = interface(0, [3, 1, 1], &[endpoint(0x81, 3, 8, interval, speed)]);
        let other = interface(1, [3, 0, 0], &[endpoint(0x82, 3, 4, interval, speed)]);
        Self::new(speed, 0, 3, &[keys, other])
    }

    /// All that one can have.
    pub fn panel(speed: Speed) -> Self {
        let endpoints: Vec<_> = (0x81..0x88).map(|address| endpoint(address, 3, 64, 4, speed)).collect();
        Self::new(speed, 0, 5, &[interface(0, [0xff, 0, 0], &endpoints)])
    }

    pub fn hub(speed: Speed, ports: u8) -> Self {
        let (max, interval) = match speed {
            Speed::Super => (2, 8),
            Speed::High => ((u16::from(ports) + 8) / 8, 12),
            _ => ((u16::from(ports) + 8) / 8, 255),
        };
        let new =
            Self::new(speed, 9, 4, &[interface(0, [9, 0, 0], &[endpoint(0x81, 3, max, interval, speed)])]);
        Self { ports, ..new }
    }

    /// What it does when somebody uses that endpoint, with what comes there if data goes out. If there is nothing,
    /// it has nothing to say yet.
    pub fn move_data(&mut self, address: u8, sent: Option<Vec<u8>>) -> Option<Answer> {
        let place = self.data.iter().position(|(other, _)| *other == address);
        let answer = place.and_then(|place| self.data.remove(place)).map(|(_, answer)| answer);
        let Some(sent) = sent else { return answer };
        let answer = answer.unwrap_or(Answer::Done);
        if answer == Answer::Done {
            self.received.push((address, sent));
        }
        Some(answer)
    }

    /// What it says about its ports.
    pub fn hub_descriptor(&self) -> Vec<u8> {
        if self.speed == Speed::Super {
            return vec![12, 0x2a, self.ports, 0, 0, TIME_TO_POWER, 0, 0, 0, 0, 0, 0];
        }
        // The time to think only has a meaning in those of high speed, but a device can say anything.
        vec![9, 0x29, self.ports, THINK_TIME << 5, 0, TIME_TO_POWER, 0, 0, 0xff]
    }

    /// Where its endpoints are: address, kind, size and how often.
    pub fn endpoints(&self) -> Vec<(u8, u8, u16, u8)> {
        let mut rest = &self.configuration[..];
        let mut all = Vec::new();
        while let &[len, kind, ..] = rest
            && (2..=rest.len()).contains(&len.into())
        {
            if kind == 5 && len >= 7 {
                all.push((rest[2], rest[3] & 3, u16::from_le_bytes([rest[4], rest[5]]), rest[6]));
            }
            rest = &rest[len.into()..];
        }
        all
    }
}

/// In units of 2 ms.
pub const TIME_TO_POWER: u8 = 20;
pub const THINK_TIME: u8 = 2;
