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

//! How a program talks to a service (docs/adr/0013).
//!
//! What it has got is a door: one side of a channel, through which it can only ask for a connection. If
//! the service fails, the door is still there, and another one will be behind it. The connections are not.

use alisio_abi::program::*;

use crate::messages::{self, create_channel, send};
use crate::objects::Owned;
use crate::waits::wait_for;

/// Asks for a connection, which is a channel. It can be used at once, even if the service has not started
/// yet: what is sent there waits. [`Error::CLOSED`] is that there is no service, and that there will not be
/// one.
pub fn connect(door: Handle, limit: u64) -> Result<Owned, Error> {
    let [own, its] = create_channel()?.map(Owned::new);
    let mut letter = Letter::EMPTY;
    letter.write(&[], &[its.get()]);
    loop {
        match send(door, &letter) {
            Ok(()) => {
                its.release();
                return Ok(own);
            }
            // Until the service attends to some of those that are already there.
            Err(Error::FULL) => wait_for(ConditionKind::ROOM, door, limit)?,
            Err(error) => return Err(error),
        }
    }
}

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The service has failed, and nobody knows whether it did what this asked for. Whoever wants can ask
    /// again.
    Lost,
    /// There is no service any more.
    Gone,
    /// The service does not do that, or not for this program.
    Refused,
    /// It is something else. If that is the limit, nobody knows either.
    Kernel(Error),
}

/// A service that this program uses, with a connection when there is one.
#[derive(Debug)]
pub struct Service {
    door: Handle,
    connection: Option<Owned>,
}

impl Service {
    pub fn new(door: Handle) -> Self {
        Self { door, connection: None }
    }

    /// Whatever this was waiting for is not wanted any more.
    pub fn disconnect(&mut self) {
        self.connection = None;
    }

    /// Sends the letter and waits for the answer, which takes its place.
    pub fn ask(&mut self, letter: &mut Letter, limit: u64) -> Result<(), Failure> {
        let connection = match self.connection.take() {
            Some(connection) => connection,
            None => connect(self.door, limit).map_err(|error| match error {
                Error::CLOSED => Failure::Gone,
                error => Failure::Kernel(error),
            })?,
        };
        let result = messages::ask(connection.get(), letter, limit);
        if result == Err(Error::CLOSED) {
            return Err(Failure::Lost);
        }
        self.connection = Some(connection);
        result.map_err(Failure::Kernel)
    }
}
