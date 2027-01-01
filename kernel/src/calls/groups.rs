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

//! Groups of programs, and who pays for what a call gives.

use alloc::sync::Arc;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;

use super::{Answer, Caller, find_room, on_account_of};
use crate::accounts::{self, Resource};
use crate::groups::{Group, OpenGroup};
use crate::process::Object;

fn to_resource(number: u64) -> Result<Resource, Error> {
    match number {
        MEMORY => Ok(Resource::Pages),
        THREADS => Ok(Resource::Threads),
        _ => Err(Error::BAD_ARGUMENT),
    }
}

impl Caller<'_> {
    /// Gives the program something new, for which a group pays.
    pub(super) fn create(
        &self,
        group: u64,
        rights: Rights,
        make: impl FnOnce(&Arc<Group>) -> Result<Object, Error>,
    ) -> Answer {
        let group = self.group(group, Rights::CONTROL)?;
        if group.is_closed() {
            return Err(Error::ENDED);
        }
        // The handle is of this program.
        let _room = find_room()?;
        let object = on_account_of(group.account, || make(&group))?;
        self.give(object, rights)
    }

    fn group(&self, handle: u64, needed: Rights) -> Result<Arc<Group>, Error> {
        match handle {
            0 => Ok(self.process.group.clone()),
            handle => Ok(self.object::<OpenGroup>(handle, needed)?.0.clone()),
        }
    }

    pub(super) fn create_group(&self, parent: u64) -> Answer {
        self.create(parent, first_rights::GROUP, |parent| {
            Ok(Object::Group(Arc::new(OpenGroup::new(Some(parent))?)))
        })
    }

    pub(super) fn set_limit(&self, group: u64, resource: u64, limit: u64) -> Answer {
        let resource = to_resource(resource)?;
        // Nobody decides about their own.
        let group = self.object::<OpenGroup>(group, Rights::CONTROL)?;
        let limit = match resource {
            Resource::Pages if limit != NO_LIMIT => limit / PAGE_SIZE,
            _ => limit,
        };
        accounts::set_limit(group.0.account, resource, limit);
        Ok(0)
    }

    pub(super) fn look_at_group(&self, group: u64, resource: u64, what: u64) -> Answer {
        let resource = to_resource(resource)?;
        if ![USED, LIMIT].contains(&what) {
            return Err(Error::BAD_ARGUMENT);
        }
        let group = self.group(group, Rights::WAIT)?;
        let (used, limit) = accounts::look(group.account, resource);
        let count = if what == USED { used } else { limit };
        Ok(match resource {
            Resource::Pages => count.saturating_mul(PAGE_SIZE),
            Resource::Threads => count,
        })
    }
}
