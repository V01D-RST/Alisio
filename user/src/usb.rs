//! USB: the driver of a controller, with all that is connected to it (docs/adr/0018).
//!
//! The controller is an xHCI. In all of this, "xHCI" is the "eXtensible Host Controller Interface for Universal
//! Serial Bus (xHCI) Requirements Specification", 1.2, May 2019; "USB 2.0", the "Universal Serial Bus
//! Specification", 2.0, April 2000, and "USB 3.2", the "Universal Serial Bus 3.2 Specification", 1.1, June 2022.

pub mod blocks;
pub mod contexts;
pub mod descriptors;
pub mod memory;
pub mod registers;
pub mod rings;
pub mod turns;

/// How fast a device talks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// 1.5 Mb/s.
    Low,
    /// 12 Mb/s.
    Full,
    /// 480 Mb/s.
    High,
    /// 5 Gb/s or more.
    Super,
}

impl Speed {
    /// The numbers that they have for a controller that does not say anything else (xHCI, table 7-13).
    const USUAL_OF_USB_2: [(u8, Self); 3] = [(1, Self::Full), (2, Self::Low), (3, Self::High)];

    pub fn usual_number(self) -> u8 {
        let is_it = |(_, speed): &&(u8, Self)| *speed == self;
        Self::USUAL_OF_USB_2.iter().find(is_it).map_or(4, |(number, _)| *number)
    }

    /// How often to look at an endpoint of a device of this speed, from what it says (xHCI, table 6-12).
    fn interval(self, wanted: u8) -> u8 {
        match self {
            // It is in ms, and the controller wants 125 µs, twice for each unit. The nearest one below.
            Self::Low | Self::Full => 3 + wanted.max(1).ilog2() as u8,
            // It already is as the controller wants, from 1.
            Self::High | Self::Super => wanted.clamp(1, 16) - 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_is_looked_at_as_often_as_it_wants() {
        let slow = [1, 2, 3, 4, 8, 10, 16, 127, 128, 255].map(|wanted| Speed::Low.interval(wanted));
        assert_eq!(slow, [3, 4, 4, 5, 6, 6, 7, 9, 10, 10]);
        assert_eq!([1, 4, 16, 17, 255].map(|wanted| Speed::High.interval(wanted)), [0, 3, 15, 15, 15]);
    }

    #[test]
    fn each_speed_has_its_number() {
        let all = [Speed::Full, Speed::Low, Speed::High, Speed::Super];
        assert_eq!(all.map(Speed::usual_number), [1, 2, 3, 4]);
    }
}
