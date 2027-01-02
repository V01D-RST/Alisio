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

//! Drivers as services: others use them, they fail, and the manager puts others in their place.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, First, LOG_SERVICE, Own, receive_own};
use system::devices::Which;
use system::doors::{Failure, Service};
use system::manager::table::Entry;
use system::names::Name;
use system::objects::*;
use system::programs::Starter;
use system::server::{Event, Server};
use system::waits::*;
use system::{log, manager};

use crate::devices::{CARD_MODEL, NEW, OLD, fill, is_all};
use crate::edu::{COPY_TIME, Edu, MODEL};
use crate::failures::{ARCHIVE, PLACE, open_handles};
use crate::objects::{HERE, PAGE, RW, THERE};
use crate::services::{self, *};
use crate::team::{MS, SECOND, sleep, soon};

/// Does what the others ask for with its device.
pub const SERVES: u64 = CHILDREN + 26;
/// Uses the drivers.
pub const USES_DRIVERS: u64 = CHILDREN + 27;
/// Uses the service that counts until all the others have ended, and that one never fails.
pub const NOTICES_NOTHING: u64 = CHILDREN + 28;
/// Drives its device, and fails.
pub const FAILS_AT_ONCE: u64 = CHILDREN + 29;

const DRIVER: Name = Name::new("edu");
const BROKEN: Name = Name::new("broken");
const ABSENT: Name = Name::new("absent");

const fn driver(name: Name, number: u64, which: Which) -> Entry {
    Entry { drives: Some(which), ..service(name, number, &[LOG_SERVICE]) }
}

/// The devices also make mistakes if something checks what they do.
const fn table(are_checked: bool) -> [Entry; 7] {
    let client = USES_DRIVERS | (are_checked as u64) << DETAIL_SHIFT;
    [
        once(Name::new("client"), client, &[LOG_SERVICE, DRIVER, BROKEN, ABSENT]),
        once(Name::new("witness"), NOTICES_NOTHING, &[LOG_SERVICE, COUNTER, DRIVER]),
        driver(DRIVER, SERVES, MODEL),
        driver(BROKEN, FAILS_AT_ONCE, CARD_MODEL),
        driver(ABSENT, SERVES, Which::Model { vendor: 0x1234, model: 0xffff }),
        service(COUNTER, COUNTS, &[LOG_SERVICE]),
        services::LOG,
    ]
}

pub fn manage_them(are_checked: bool, first: First) {
    let starter = Starter::new(&first.own, ARCHIVE, PLACE).expect("the kernel gives it");
    let before = open_handles();
    manager::run(&table(are_checked), starter, &first);
    assert_eq!(open_handles(), before);
    log!("self-test: nothing was left of the drivers");
}

pub fn be_one(what: u64, detail: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    match what {
        SERVES => serve(&own, channel),
        USES_DRIVERS => use_drivers(&own, detail != 0),
        NOTICES_NOTHING => notice_nothing(&own),
        _ => {
            let device = own.find(DEVICE).expect("the manager gives it");
            let _device = system::devices::Device::drive(device).expect("nobody else has it");
            fail(BY_MISTAKE)
        }
    }
}

// What the driver understands. The first byte is one of these.
/// Then, a number of 32 bits. The answer is another one.
const FACTORIAL: u8 = 1;
/// Copies a memory to another one.
const COPY: u8 = 2;
/// Starts to copy, and fails like that.
const COPY_AND_FAIL: u8 = 3;
/// Reads one, and its device starts to write in the other one, but not where it was told.
const COPY_WRONG: u8 = 4;

fn serve(own: &Own, channel: Handle) {
    let edu =
        Edu::new(own.find(DEVICE).expect("the manager gives it"), own.space).expect("nobody else has it");
    let mut server = Server::new(channel);
    loop {
        match server.wait() {
            Event::Request(_, reply) => {
                let is_right = match (server.letter.bytes(), server.letter.handles()) {
                    (&[FACTORIAL, a, b, c, d], []) => {
                        let result = edu.factorial(u32::from_le_bytes([a, b, c, d]));
                        server.answer(reply, &result.to_le_bytes());
                        continue;
                    }
                    (&[COPY], &[from, to]) => copy_pages(&edu, from, to, |()| ()).is_ok(),
                    (&[COPY_WRONG], &[from, to]) => copy_wrong(&edu, from, to).is_ok(),
                    (&[COPY_AND_FAIL, how], &[from, to]) => {
                        copy_pages(&edu, from, to, |()| fail(how)).is_ok()
                    }
                    _ => false,
                };
                server.answer(reply, &[is_right.into()]);
            }
            Event::Opened(_) | Event::Closed(_) | Event::Own => (),
            Event::Finish => return,
        }
    }
}

/// The driver does not see what is there: only its device does. `in_between` runs while it is writing.
fn copy_pages(edu: &Edu, from: Handle, to: Handle, in_between: impl FnOnce(())) -> Result<(), Error> {
    let mut addresses = [[0]; 2];
    let [first, second] = &mut addresses;
    // SAFETY: whoever has sent them knows it.
    let _loans = unsafe {
        (edu.device.lend(from, 0, Rights::READ, first)?, edu.device.lend(to, 0, Rights::WRITE, second)?)
    };
    let [[from], [to]] = addresses;
    // SAFETY: both are lent to it.
    unsafe {
        edu.copy(from, false);
        edu.start_copy(to, true);
    }
    in_between(());
    edu.wait_until_copied();
    Ok(())
}

fn copy_wrong(edu: &Edu, from: Handle, to: Handle) -> Result<(), Error> {
    let mut from_address = [0];
    let mut to_address = [0];
    // SAFETY: whoever has sent them knows it.
    let _from = unsafe { edu.device.lend(from, 0, Rights::READ, &mut from_address) }?;
    // SAFETY: as above.
    let _to = unsafe { edu.device.lend(to, 0, Rights::WRITE, &mut to_address) }?;
    // SAFETY: the first one is lent to it. The other is not, and the IOMMU knows it.
    unsafe {
        edu.copy(from_address[0], false);
        edu.start_copy(to_address[0] ^ 1 << 38, true);
    }
    loop {
        _ = wait_any(&[], NEVER);
    }
}

/// A page of this program, for others.
struct Page {
    memory: Owned,
    place: u64,
}

impl Page {
    fn new(own: &Own, place: u64) -> Self {
        let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
        map(own.space, place, memory.get(), 0, PAGE, RW).expect("nothing uses these addresses");
        Self { memory, place }
    }

    fn give(&self, access: Rights) -> Owned {
        Owned::new(copy(self.memory.get(), access.and(Rights::SEND)).expect("it can be copied"))
    }
}

/// Asks for a copy between two pages.
fn ask_to_copy(driver: &mut Service, what: &[u8], from: &Page, to: &Page) -> Result<bool, Failure> {
    let given = [from.give(Rights::READ), to.give(Rights::WRITE)];
    let mut letter = Letter::EMPTY;
    letter.write(what, &given.each_ref().map(Owned::get));
    driver.ask(&mut letter, soon()).inspect(|()| given.map(Owned::release).into_iter().for_each(drop))?;
    Ok(letter.bytes() == [1])
}

fn factorial(driver: &mut Service, number: u32) -> Result<u32, Failure> {
    let [a, b, c, d] = number.to_le_bytes();
    let mut letter = Letter::EMPTY;
    letter.write(&[FACTORIAL, a, b, c, d], &[]);
    driver.ask(&mut letter, soon())?;
    Ok(u32::from_le_bytes(letter.bytes().try_into().expect("it is a number")))
}

fn use_drivers(own: &Own, are_checked: bool) {
    let start = now();
    let mut driver = service_of(own, DRIVER);
    let [from, to] = [HERE, THERE].map(|place| Page::new(own, place));
    fill(from.place, NEW);
    let mut was_in_time = 0;
    for round in 1..=4 {
        assert_eq!(factorial(&mut driver, 10), Ok(3_628_800));
        fill(to.place, 0);
        assert_eq!(ask_to_copy(&mut driver, &[COPY], &from, &to), Ok(true));
        assert!(is_all(to.place, NEW));

        // When this knows that the driver has failed, its device does not touch this memory any more.
        fill(to.place, OLD);
        let is_device = are_checked && round == 2;
        let how = [BY_MISTAKE, BY_ITSELF][round % 2];
        let what: &[u8] = if is_device { &[COPY_WRONG] } else { &[COPY_AND_FAIL, how] };
        assert_eq!(ask_to_copy(&mut driver, what, &from, &to), Err(Failure::Lost));
        let has_finished = is_all(to.place, NEW);
        assert!(!is_device || !has_finished, "the device was told to write in another place");
        assert!(has_finished || is_all(to.place, OLD), "it only wrote a part");
        was_in_time += u32::from(!has_finished);
        // The next one is using the same device by then.
        assert_eq!(factorial(&mut driver, 5), Ok(120));
        sleep(2 * COPY_TIME);
        assert!(is_all(to.place, if has_finished { NEW } else { OLD }), "it wrote after its driver ended");
    }
    assert!(was_in_time > 0, "the device always finished first");
    log!("self-test: another driver used the same device each time that one failed");

    wait_until_it_is_gone(&mut service_of(own, ABSENT));
    wait_until_it_is_gone(&mut service_of(own, BROKEN));
    log!("self-test: those that never work were given up after {} s", (now() - start) / SECOND);
    assert_eq!(factorial(&mut driver, 12), Ok(479_001_600));
}

/// What a driver does, and even that it fails, is not noticed by those that do not use it.
fn notice_nothing(own: &Own) {
    let mut counter = service_of(own, COUNTER);
    let (mut slowest, mut count) = (0, 0);
    let limit = after(10 * SECOND);
    while now() < limit {
        let start = now();
        count += 1;
        assert_eq!(request(&mut counter, &[ADD]), Ok((count, Name::new("witness"))), "it is the same one");
        slowest = slowest.max(now() - start);
    }
    log!("self-test: who does not use a driver noticed nothing, and waited {} ms at most", slowest / MS);
}
