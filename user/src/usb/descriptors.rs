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

//! What a device says about itself (USB 2.0, section 9.6; USB 3.2, section 9.6). Nothing of it is trusted.

use super::Speed;
use super::blocks::Setup;
use super::contexts::Kind;

/// Those that this looks at, of each device.
pub const MOST_INTERFACES: usize = 8;
pub const MOST_ENDPOINTS: usize = 7;

/// Kinds of descriptors (USB 2.0, table 9-5, and USB 3.2, table 9-6).
const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const COMPANION: u8 = 48;

const fn get(kind: u8, len: u16) -> Setup {
    Setup::new(0x80, 6, (kind as u16) << 8, 0, len)
}

/// What a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// Only useful for hubs: the others say it in each interface.
    pub class: u8,
    /// The most that its control endpoint takes, in bytes.
    pub max_packet: u16,
    pub vendor: u16,
    pub model: u16,
}

impl Device {
    pub const LEN: usize = 18;
    /// Its first part, which any device can send in one packet.
    pub const START: usize = 8;

    pub const ASK_START: Setup = get(DEVICE, Self::START as u16);
    pub const ASK: Setup = get(DEVICE, Self::LEN as u16);

    /// The size of the packets of its control endpoint, from its first part.
    pub fn read_max_packet(start: &[u8], speed: Speed) -> Option<u16> {
        let &[len, DEVICE, .., max] = start.first_chunk::<{ Self::START }>()? else { return None };
        let max = match (speed, max) {
            (Speed::Low, 8) | (Speed::Full, 8 | 16 | 32 | 64) | (Speed::High, 64) => max.into(),
            (Speed::Super, 9) => 512,
            _ => return None,
        };
        (usize::from(len) >= Self::LEN).then_some(max)
    }

    pub fn read(bytes: &[u8], speed: Speed) -> Option<Self> {
        let bytes = bytes.first_chunk::<{ Self::LEN }>()?;
        let max_packet = Self::read_max_packet(bytes, speed)?;
        let word = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        // Neither its serial number, nor where it is.
        Some(Self { class: bytes[4], max_packet, vendor: word(8), model: word(10) })
    }
}

/// One of the data channels of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// Where it is among those of its device.
    pub interface: usize,
    /// As the device knows it: its number, and in the upper bit whether the data comes from there.
    pub address: u8,
    pub kind: Kind,
    pub max_packet: u16,
    pub burst: u8,
    /// As the controller wants it.
    pub interval: u8,
    pub payload: u16,
}

impl Endpoint {
    /// The number of its context (xHCI, section 4.5.1).
    pub fn context(&self) -> u8 {
        2 * (self.address & 0xf) + (self.address >> 7)
    }

    fn read(bytes: &[u8], interface: usize, speed: Speed) -> Option<Self> {
        let &[_, _, address, attributes, low, high, interval] = bytes.first_chunk()?;
        let packet = u16::from_le_bytes([low, high]);
        let (max_packet, burst) = (packet & 0x7ff, (packet >> 11 & 3) as u8);
        let is_in = address & 0x80 != 0;
        let (kind, is_possible) = match attributes & 3 {
            2 => {
                let is_possible = match speed {
                    Speed::Low => false,
                    Speed::Full => [8, 16, 32, 64].contains(&max_packet),
                    Speed::High => max_packet == 512,
                    Speed::Super => max_packet == 1024,
                };
                (if is_in { Kind::BulkIn } else { Kind::BulkOut }, is_possible)
            }
            3 => {
                let most = match speed {
                    Speed::Low => 8,
                    Speed::Full => 64,
                    Speed::High | Speed::Super => 1024,
                };
                let is_possible = (1..=most).contains(&max_packet) && interval > 0;
                (if is_in { Kind::InterruptIn } else { Kind::InterruptOut }, is_possible)
            }
            // Sound and video, or another one of control.
            _ => return None,
        };
        let is_periodic = matches!(kind, Kind::InterruptIn | Kind::InterruptOut);
        // Only those have several packets each time, up to three.
        let burst = if speed == Speed::High && is_periodic { burst } else { 0 };
        if !is_possible || address & 0xf == 0 || address & 0x70 != 0 || burst > 2 {
            return None;
        }
        let interval = if is_periodic { speed.interval(interval) } else { 0 };
        let payload = if is_periodic { max_packet * u16::from(burst + 1) } else { 0 };
        Some(Self { interface, address, kind, max_packet, burst, interval, payload })
    }

    /// What comes after it in USB 3 (USB 3.2, section 9.6.7).
    fn add_companion(&mut self, bytes: &[u8]) {
        let Some(&[_, _, burst, _, low, high]) = bytes.first_chunk() else { return };
        self.burst = burst.min(15);
        if self.payload != 0 {
            // Without that, the controller would not keep any time for it.
            self.payload = u16::from_le_bytes([low, high]).max(self.max_packet);
        }
    }
}

/// Something that a device can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    /// As the device knows it.
    pub number: u8,
    /// What it is for: its class, its subclass and how to use it.
    pub class: u32,
}

/// All that a device can do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Configuration {
    /// What to say to the device to choose it.
    pub value: u8,
    pub interfaces: [Option<Interface>; MOST_INTERFACES],
    pub endpoints: [Option<Endpoint>; MOST_ENDPOINTS],
}

impl Configuration {
    /// Its first part, that says how long it is.
    pub const START: usize = 9;
    pub const ASK_START: Setup = get(CONFIGURATION, Self::START as u16);

    /// To get all of it, or as much as there is room for.
    pub fn ask(start: &[u8], room: usize) -> Option<Setup> {
        let &[_, CONFIGURATION, low, high, ..] = start.first_chunk::<{ Self::START }>()? else { return None };
        let len = usize::from(u16::from_le_bytes([low, high]));
        (len >= Self::START).then(|| get(CONFIGURATION, len.min(room) as u16))
    }

    /// Only the first way of each interface to work. What is not possible is not there.
    pub fn read(bytes: &[u8], speed: Speed) -> Option<Self> {
        let &[len, CONFIGURATION, _, _, _, value, ..] = bytes.first_chunk::<{ Self::START }>()? else {
            return None;
        };
        let mut new = Self { value, ..Self::default() };
        // Those that come now are of these.
        let (mut interface, mut endpoint) = (None, None);
        let mut rest = bytes.get(usize::from(len).max(Self::START)..)?;
        while let &[len, kind, ..] = rest {
            let len = usize::from(len);
            if len < 2 || len > rest.len() {
                break;
            }
            let one;
            (one, rest) = rest.split_at(len);
            match kind {
                INTERFACE => (interface, endpoint) = (new.add_interface(one), None),
                ENDPOINT => {
                    let new_one = interface.and_then(|interface| Endpoint::read(one, interface, speed));
                    endpoint = new_one.and_then(|endpoint| new.add_endpoint(endpoint));
                }
                COMPANION if speed == Speed::Super => {
                    // Only the first one after each endpoint.
                    let endpoint = endpoint.take().and_then(|index: usize| new.endpoints[index].as_mut());
                    endpoint.into_iter().for_each(|endpoint| endpoint.add_companion(one));
                }
                _ => (),
            }
        }
        // Without its companion, one of USB 3 is not right, but it can be used.
        Some(new)
    }

    fn add_interface(&mut self, bytes: &[u8]) -> Option<usize> {
        let &[_, _, number, alternate, _, class, subclass, protocol] = bytes.first_chunk()?;
        let is_there = self.interfaces.iter().flatten().any(|other| other.number == number);
        if alternate != 0 || is_there {
            return None;
        }
        let place = self.interfaces.iter().position(Option::is_none)?;
        let class = u32::from_be_bytes([0, class, subclass, protocol]);
        self.interfaces[place] = Some(Interface { number, class });
        Some(place)
    }

    fn add_endpoint(&mut self, endpoint: Endpoint) -> Option<usize> {
        if self.endpoints.iter().flatten().any(|other| other.address == endpoint.address) {
            return None;
        }
        let place = self.endpoints.iter().position(Option::is_none)?;
        self.endpoints[place] = Some(endpoint);
        Some(place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_BYTES: [u8; 18] = [18, 1, 0, 2, 0, 0, 0, 8, 0x27, 0x06, 1, 0, 0, 0, 1, 4, 11, 1];

    #[test]
    fn a_device_says_what_it_is() {
        let device = Device { class: 0, max_packet: 8, vendor: 0x0627, model: 1 };
        assert_eq!(Device::read(&DEVICE_BYTES, Speed::Full), Some(device));
        let with = |at: usize, value, speed| {
            let mut bytes = DEVICE_BYTES;
            bytes[at] = value;
            Device::read(&bytes, speed).map(|device| device.max_packet)
        };
        assert_eq!(with(7, 64, Speed::Full), Some(64));
        assert_eq!([with(7, 64, Speed::High), with(7, 9, Speed::Super)], [Some(64), Some(512)]);
        assert_eq!([with(7, 0, Speed::Full), with(7, 9, Speed::Full), with(7, 64, Speed::Low)], [None; 3]);
        assert_eq!([with(7, 8, Speed::High), with(7, 64, Speed::Super)], [None; 2]);
        assert_eq!([with(0, 17, Speed::Full), with(1, 2, Speed::Full)], [None; 2]);
        assert_eq!(Device::read(&DEVICE_BYTES[..17], Speed::Full), None);
        assert_eq!(Device::read_max_packet(&DEVICE_BYTES[..8], Speed::Full), Some(8));
        assert_eq!(Device::read_max_packet(&DEVICE_BYTES[..7], Speed::Full), None);
    }

    const START: [u8; 9] = [9, 2, 0, 0, 2, 7, 0, 0xa0, 50];
    const KEYBOARD: [u8; 9] = [9, 4, 0, 0, 1, 3, 1, 1, 0];
    /// That of HID, which this does not look at.
    const HID: [u8; 9] = [9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0];
    const KEYS: [u8; 7] = [7, 5, 0x81, 3, 8, 0, 10];
    const DISK: [u8; 9] = [9, 4, 1, 0, 2, 8, 6, 0x50, 0];
    const FROM_DISK: [u8; 7] = [7, 5, 0x82, 2, 64, 0, 0];
    const TO_DISK: [u8; 7] = [7, 5, 0x03, 2, 64, 0, 0];

    fn read(parts: &[&[u8]], speed: Speed) -> Configuration {
        Configuration::read(&parts.concat(), speed).expect("its start is right")
    }

    #[test]
    fn a_configuration_says_what_the_device_can_do() {
        // The shortest thing that there can be, and that nobody knows.
        let other = [2, 0x77];
        let new = read(&[&START, &KEYBOARD, &HID, &other, &KEYS, &DISK, &FROM_DISK, &TO_DISK], Speed::Full);
        assert_eq!(new.value, 7);
        let keyboard = Interface { number: 0, class: 0x03_0101 };
        let disk = Interface { number: 1, class: 0x08_0650 };
        assert_eq!(new.interfaces[..3], [Some(keyboard), Some(disk), None]);
        let keys = Endpoint {
            interface: 0,
            address: 0x81,
            kind: Kind::InterruptIn,
            max_packet: 8,
            burst: 0,
            // 10 ms are 80 units of 125 µs: 64 is the nearest one below.
            interval: 6,
            payload: 8,
        };
        assert_eq!(new.endpoints[0], Some(keys));
        let from = Endpoint {
            interface: 1,
            address: 0x82,
            kind: Kind::BulkIn,
            max_packet: 64,
            interval: 0,
            payload: 0,
            ..keys
        };
        assert_eq!(new.endpoints[1], Some(from));
        assert_eq!(new.endpoints[2], Some(Endpoint { address: 3, kind: Kind::BulkOut, ..from }));
        assert_eq!(new.endpoints[3], None);
        assert_eq!([0, 1, 2].map(|index| new.endpoints[index].expect("it is there").context()), [3, 5, 6]);
    }

    #[test]
    fn only_as_much_as_fits_is_asked_for() {
        let with = |low, high, room| {
            let mut start = START;
            [start[2], start[3]] = [low, high];
            Configuration::ask(&start, room).map(Setup::len)
        };
        assert_eq!(
            [with(9, 0, 4096), with(34, 1, 4096), with(0xff, 0xff, 4096)],
            [Some(9), Some(290), Some(4096)]
        );
        assert_eq!([with(8, 0, 4096), with(0, 0, 4096)], [None; 2]);
        assert_eq!(Configuration::ask(&KEYBOARD, 4096), None);
    }

    #[test]
    fn those_of_usb_3_say_more_in_another_place() {
        let data = [7, 5, 0x81, 2, 0, 4, 0];
        let new = read(&[&START, &DISK, &data, &[6, 48, 15, 0, 0, 0], &[6, 48, 3, 0, 0, 0]], Speed::Super);
        let endpoint = new.endpoints[0].expect("it is there");
        assert_eq!((endpoint.max_packet, endpoint.burst, endpoint.payload), (1024, 15, 0));
        let keys = [7, 5, 0x81, 3, 8, 0, 4];
        for (bytes, payload) in [(24, 24), (0, 8)] {
            let new = read(&[&START, &KEYBOARD, &keys, &[6, 48, 2, 0, bytes, 0]], Speed::Super);
            let endpoint = new.endpoints[0].expect("it is there");
            assert_eq!((endpoint.burst, endpoint.payload, endpoint.interval), (2, payload, 3));
        }
        let new = read(&[&START, &KEYBOARD, &[7, 5, 0x81, 3, 0, 0x14, 4]], Speed::High);
        let endpoint = new.endpoints[0].expect("it is there");
        assert_eq!((endpoint.max_packet, endpoint.burst, endpoint.payload), (1024, 2, 3072));
        // For the others those bits mean nothing.
        for (bytes, speed) in
            [([7, 5, 0x81, 3, 8, 0x10, 4], Speed::Full), ([7, 5, 0x81, 2, 0, 0x12, 4], Speed::High)]
        {
            let endpoint = read(&[&START, &DISK, &bytes], speed).endpoints[0].expect("it is there");
            assert_eq!(endpoint.burst, 0);
        }
    }

    #[test]
    fn what_is_not_possible_is_not_there() {
        let endpoints = |endpoint: &[u8], speed| {
            read(&[&START, &KEYBOARD, endpoint], speed).endpoints.iter().flatten().count()
        };
        assert_eq!(endpoints(&KEYS, Speed::Low), 1);
        for (wrong, speed) in [
            ([7, 5, 0x80, 3, 8, 0, 10], Speed::Full),
            ([7, 5, 0x91, 3, 8, 0, 10], Speed::Full),
            ([7, 5, 0x81, 3, 0, 0, 10], Speed::Full),
            ([7, 5, 0x81, 3, 8, 0, 0], Speed::Full),
            ([7, 5, 0x81, 3, 65, 0, 10], Speed::Full),
            ([7, 5, 0x81, 3, 9, 0, 10], Speed::Low),
            ([7, 5, 0x81, 2, 8, 0, 10], Speed::Low),
            ([7, 5, 0x81, 2, 9, 0, 10], Speed::Full),
            ([7, 5, 0x81, 2, 64, 0, 10], Speed::High),
            ([7, 5, 0x81, 2, 0, 2, 10], Speed::Super),
            ([7, 5, 0x81, 3, 0, 0x1c, 10], Speed::High),
            ([7, 5, 0x81, 1, 8, 0, 10], Speed::Full),
            ([7, 5, 0x81, 0, 8, 0, 10], Speed::Full),
        ] {
            assert_eq!(endpoints(&wrong, speed), 0, "{wrong:?}");
        }
        assert_eq!(endpoints(&KEYS[..6], Speed::Full), 0, "it is cut");
        let other = [9, 4, 0, 1, 1, 3, 1, 1, 0];
        let new = read(
            &[&START, &KEYS, &KEYBOARD, &KEYS, &KEYS, &other, &TO_DISK, &KEYBOARD, &TO_DISK],
            Speed::Full,
        );
        assert_eq!(new.interfaces.iter().flatten().count(), 1, "the others are ways of the same");
        assert_eq!(new.endpoints.iter().flatten().count(), 1);
        assert_eq!(new.endpoints[0].map(|endpoint| endpoint.interface), Some(0));
    }

    #[test]
    fn a_device_cannot_say_too_much() {
        let mut parts = vec![START.to_vec()];
        for number in 0..20 {
            parts.push(vec![9, 4, number, 0, 1, 3, 1, 1, 0]);
            parts.push(vec![7, 5, 0x81 + number % 15, 3, 8, 0, 10]);
        }
        let new = Configuration::read(&parts.concat(), Speed::Full).expect("its start is right");
        assert!(new.interfaces.iter().all(Option::is_some) && new.endpoints.iter().all(Option::is_some));
        // Something that has no size, or more than what there is.
        for wrong in [&[0, 5, 1][..], &[1, 5], &[200, 4], &[9]] {
            assert_eq!(
                read(&[&START, wrong, &KEYBOARD, &KEYS], Speed::Full).interfaces,
                [None; 8],
                "{wrong:?}"
            );
        }
        assert_eq!(Configuration::read(&START[..8], Speed::Full), None);
        assert_eq!(Configuration::read(&[200, 2, 9, 0, 1, 1, 0, 0, 0], Speed::Full), None);
    }

    #[test]
    fn any_bytes_can_come() {
        let good = [&START[..], &KEYBOARD, &HID, &KEYS, &DISK, &FROM_DISK, &TO_DISK].concat();
        let mut seed = 1u32;
        for _ in 0..20_000 {
            let mut bytes = good.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let at = seed as usize >> 8;
                let len = bytes.len();
                bytes[at % len] = (seed >> 24) as u8;
            }
            bytes.truncate(seed as usize >> 16 & 0x7f);
            for speed in [Speed::Low, Speed::Full, Speed::High, Speed::Super] {
                if let Some(new) = Configuration::read(&bytes, speed) {
                    for endpoint in new.endpoints.iter().flatten() {
                        assert!((2..32).contains(&endpoint.context()) && endpoint.max_packet > 0);
                        assert!(new.interfaces[endpoint.interface].is_some());
                    }
                }
            }
        }
    }
}
