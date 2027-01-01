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

//! Which partition can be written: that from which the computer started, and no other (docs/adr/0019).
//!
//! It is decided once, when all that was connected at the start is known. Whatever comes later cannot be the one
//! from which the computer started, even if it looks the same.

use core::fmt;

use alisio_abi::boot::BootPartition;

use crate::storage::gpt::Partition;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boot {
    /// Not all is known yet, or nobody wants to write.
    Unknown(BootPartition),
    /// This one, found by the program that has that place in the table.
    Known(Partition, usize),
    /// Nobody can write in any of them.
    Nobody(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The computer did not start from a USB disk, or the firmware did not say from which partition.
    Untold,
    Missing,
    /// There are several like that. If one was copied from the other, nobody can know which one it is.
    Several,
    /// Its disk has been disconnected.
    Gone,
}

impl Boot {
    /// `there` are all the partitions, each one with the place of who has found it.
    pub fn decide(&mut self, there: impl Iterator<Item = (Partition, usize)>) {
        let Self::Unknown(wanted) = *self else { return };
        let mut like_it = there.filter(|(partition, _)| is_like(&wanted, partition));
        *self = match (like_it.next(), like_it.next()) {
            _ if wanted == BootPartition::NONE => Self::Nobody(Reason::Untold),
            (None, _) => Self::Nobody(Reason::Missing),
            (Some((partition, finder)), None) => Self::Known(partition, finder),
            _ => Self::Nobody(Reason::Several),
        };
    }

    /// Whether what that program has found is that one. It can find it again, if it has failed.
    pub fn is(&self, partition: Partition, finder: usize) -> bool {
        *self == Self::Known(partition, finder)
    }

    /// That program has no disk any more. Another disk could have its place later. Returns whether it was the one.
    pub fn lose(&mut self, finder: usize) -> bool {
        let is_it = matches!(self, Self::Known(_, at) if *at == finder);
        if is_it {
            *self = Self::Nobody(Reason::Gone);
        }
        is_it
    }
}

fn is_like(wanted: &BootPartition, partition: &Partition) -> bool {
    let Partition { number, kind: _, id, start, count } = *partition;
    *wanted == BootPartition::new(number, id, start, count)
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Untold => "this did not start from a USB disk",
            Self::Missing => "the partition from which this started is not here",
            Self::Several => "there are several like the one from which this started",
            Self::Gone => "the disk from which this started is not there any more",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANTED: BootPartition = BootPartition::new(1, [7; 16], 2048, 1000);
    const IT: Partition = Partition { number: 1, kind: [1; 16], id: [7; 16], start: 2048, count: 1000 };

    fn decide(wanted: BootPartition, there: &[(Partition, usize)]) -> Boot {
        let mut boot = Boot::Unknown(wanted);
        boot.decide(there.iter().copied());
        boot
    }

    #[test]
    fn it_has_to_be_the_same_in_everything() {
        let others = [
            Partition { number: 2, ..IT },
            Partition { id: [8; 16], ..IT },
            Partition { start: 2049, ..IT },
            Partition { count: 1001, ..IT },
        ];
        let mut all = others.map(|other| (other, 3)).to_vec();
        assert_eq!(decide(WANTED, &all), Boot::Nobody(Reason::Missing));
        all.insert(2, (IT, 5));
        let boot = decide(WANTED, &all);
        assert_eq!(boot, Boot::Known(IT, 5));
        assert!(boot.is(IT, 5) && !boot.is(IT, 3), "the disk of another one");
        assert!(others.iter().all(|other| !boot.is(*other, 5)));
    }

    #[test]
    fn if_it_is_not_sure_nobody_can_write() {
        assert_eq!(decide(WANTED, &[(IT, 5), (IT, 6)]), Boot::Nobody(Reason::Several));
        assert_eq!(decide(WANTED, &[]), Boot::Nobody(Reason::Missing));
        // Even if there is something that looks like nothing.
        let nothing = Partition { number: 0, kind: [0; 16], id: [0; 16], start: 0, count: 0 };
        assert_eq!(decide(BootPartition::NONE, &[(nothing, 5)]), Boot::Nobody(Reason::Untold));
        for boot in [Boot::Unknown(WANTED), Boot::Nobody(Reason::Several)] {
            assert!(!boot.is(IT, 5));
        }
    }

    #[test]
    fn it_is_decided_only_once() {
        let mut boot = decide(WANTED, &[(IT, 5)]);
        boot.decide([(IT, 5), (IT, 6)].into_iter());
        assert!(boot.is(IT, 5) && !boot.is(IT, 6));
        assert!(!boot.lose(6) && boot.is(IT, 5));
        assert!(boot.lose(5) && !boot.lose(5));
        boot.decide([(IT, 5)].into_iter());
        assert_eq!(boot, Boot::Nobody(Reason::Gone), "it could be another disk");
    }
}
