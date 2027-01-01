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

//! Arithmetic of clocks: converting between them, and measuring one with another.

/// `value` × `by` ÷ `over`, rounded down, or the largest number if it does not fit. To
/// convert ticks of a clock to those of another: `by` is the frequency of the second one,
/// and `over` that of the first, which cannot be 0.
pub fn scale(value: u64, by: u64, over: u64) -> u64 {
    let scaled = u128::from(value) * u128::from(by) / u128::from(over);
    scaled.try_into().unwrap_or(u64::MAX)
}

/// The first `value` of the other clock for which this one says at least that: [`scale`] backwards,
/// so `by` and `over` are the same as there. `None` if there is no such number.
pub fn first_reaching(scaled: u64, by: u64, over: u64) -> Option<u64> {
    let value = (u128::from(scaled) * u128::from(over)).div_ceil(u128::from(by));
    value.try_into().ok()
}

/// What another clock said, and the clock of the CPU right before and after asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub before: u64,
    pub value: u32,
    pub after: u64,
}

impl Reading {
    /// The one that took the least. The others were probably delayed: by the firmware, which
    /// can stop the CPU at any time, or by the host of a virtual machine.
    pub fn best(readings: impl IntoIterator<Item = Self>) -> Option<Self> {
        readings.into_iter().min_by_key(|reading| reading.after - reading.before)
    }

    /// Ticks of the CPU's clock from this reading to a later one.
    pub fn ticks_until(&self, later: &Self) -> u64 {
        later.before - self.before
    }
}

/// How far ahead the clock of another CPU is for certain, or behind if negative, when it said
/// `value` at some point between these two readings of this CPU's. 0 if it can be the same.
pub fn lead(before: u64, value: u64, after: u64) -> i64 {
    let closest = value.clamp(before, after);
    let lead = i128::from(value) - i128::from(closest);
    lead.clamp(i64::MIN.into(), i64::MAX.into()) as i64
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// The clock of another CPU was read at some point between two reads of this one's.
    #[test]
    fn two_clocks_only_differ_if_no_delay_can_explain_it() {
        for value in [100, 101, 150, 200] {
            assert_eq!(lead(100, value, 200), 0, "{value}");
        }
        assert_eq!((lead(100, 201, 200), lead(100, 99, 200)), (1, -1));
        assert_eq!((lead(100, 1_000_200, 200), lead(1_000_100, 100, 1_000_200)), (1_000_000, -1_000_000));
        // A clock that was never set, compared with one that has been running for years.
        assert_eq!(lead(u64::MAX - 1, 0, u64::MAX), i64::MIN);
        assert_eq!(lead(0, u64::MAX, 0), i64::MAX);
    }

    #[test]
    fn converts_between_clocks() {
        // One millisecond of a clock of 2.496 GHz.
        assert_eq!(scale(1_000_000, 2_496_000_000, 1_000_000_000), 2_496_000);
        assert_eq!(scale(7, 1, 2), 3);
        assert_eq!(scale(0, 5, 3), 0);
        // A century in nanoseconds: the product takes more than 64 bits.
        assert_eq!(scale(3_155_760_000_000_000_000, 3_000_000_000, 1_000_000_000), 9_467_280_000_000_000_000);
        assert_eq!(scale(u64::MAX, 3, 2), u64::MAX); // it does not fit
    }

    #[test]
    fn a_time_is_reached_as_soon_as_it_can_and_never_before() {
        const NANOSECONDS: u64 = 1_000_000_000;
        for hz in [1_900_000_000, 2_111_998_123, 2_496_000_000, 3_000_000_000, 999_999_937] {
            for limit in (1..10_000).chain((1 << 50)..(1 << 50) + 10_000) {
                let first = first_reaching(limit, NANOSECONDS, hz).unwrap();
                assert!(scale(first, NANOSECONDS, hz) >= limit, "{limit} at {hz} Hz is too early");
                assert!(scale(first - 1, NANOSECONDS, hz) < limit, "{limit} at {hz} Hz is too late");
            }
        }
        assert_eq!(first_reaching(0, 1, 3), Some(0));
        assert_eq!(first_reaching(u64::MAX, 2, 3), None);
        assert_eq!(first_reaching(u64::MAX, 3, 3), Some(u64::MAX));
    }

    /// The other clock advances once every `period` ticks, and something else may delay
    /// this CPU between the three reads.
    fn read(at: u64, delays: [u64; 2], period: u64) -> Reading {
        let value = (at + delays[0]) / period;
        Reading { before: at, value: value as u32, after: at + delays[0] + delays[1] }
    }

    #[test]
    fn the_reading_with_the_least_delay_is_the_best() {
        let readings = [read(0, [50, 9000], 10), read(10_000, [30, 40], 10), read(20_000, [700, 10], 10)];
        assert_eq!(Reading::best(readings), Some(readings[1]));
        assert_eq!(Reading::best([]), None);
    }

    #[test]
    fn delays_shorter_than_the_measurement_hardly_matter() {
        // 20 ms with clocks of 1.896 GHz and 3.579545 MHz.
        let period = 1_896_000_000 / 3_579_545;
        let window = 1_896_000_000 / 50;
        for (first, second) in [([500, 500], [500, 500]), ([0, 9000], [9000, 0]), ([9000, 0], [0, 9000])] {
            let (start, end) = (read(12_345, first, period), read(12_345 + window, second, period));
            let elapsed = u64::from(end.value - start.value);
            let measured = start.ticks_until(&end) as f64 / elapsed as f64;
            assert!((measured / period as f64 - 1.0).abs() < 0.0005, "{first:?} {second:?}: {measured}");
        }
    }
}
