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

//! How long to wait before a service that has failed starts again, and when to give it up.

const MS: u64 = 1_000_000;
const MINUTE: u64 = 60_000 * MS;

/// By how many times it has failed in the last minute. After as many as these and one more, it is given
/// up.
const PAUSES: [u64; 4] = [0, 100 * MS, 1000 * MS, 10_000 * MS];

/// Those of one service, in nanoseconds of the clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct Failures {
    /// The last ones. The first `count` places are in order.
    last: [u64; PAUSES.len()],
    count: usize,
}

impl Failures {
    /// It has just failed. Gives how long to wait, or nothing if it is better not to try again.
    pub fn add(&mut self, now: u64) -> Option<u64> {
        let is_old = |failure: &&u64| now.saturating_sub(**failure) >= MINUTE;
        let old = self.last[..self.count].iter().take_while(is_old).count();
        self.last.copy_within(old.., 0);
        self.count -= old;
        let pause = *PAUSES.get(self.count)?;
        self.last[self.count] = now;
        self.count += 1;
        Some(pause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1000 * MS;

    #[test]
    fn each_failure_waits_longer_than_the_one_before() {
        let mut failures = Failures::default();
        assert_eq!(failures.add(0), Some(0));
        assert_eq!(failures.add(1), Some(SECOND / 10));
        assert_eq!(failures.add(SECOND), Some(SECOND));
        assert_eq!(failures.add(3 * SECOND), Some(10 * SECOND));
        assert_eq!(failures.add(14 * SECOND), None, "five in less than a minute");
    }

    #[test]
    fn what_happened_long_ago_does_not_count() {
        let mut failures = Failures::default();
        // One each 15 s: there never are more than four in a minute.
        let pauses = [0, SECOND / 10, SECOND].into_iter().chain([10 * SECOND; 50]);
        for (index, pause) in pauses.enumerate() {
            assert_eq!(failures.add(index as u64 * 15 * SECOND), Some(pause), "failure {index}");
        }
        assert_eq!(failures.add(3600 * SECOND), Some(0));
        assert_eq!(failures.add(3601 * SECOND), Some(SECOND / 10));
    }

    #[test]
    fn only_the_last_minute_counts() {
        let mut failures = Failures::default();
        assert_eq!(failures.add(0), Some(0));
        assert_eq!(failures.add(59 * SECOND), Some(SECOND / 10));
        assert_eq!(failures.add(60 * SECOND), Some(SECOND / 10), "the first one is a minute old");
    }
}
