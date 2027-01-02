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

//! What must happen when the system boots in different situations.

use std::path::{Path, PathBuf};
use std::slice;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::build::{self, Artifacts};
use crate::image::Changes;
use crate::names;
use crate::qemu::{self, Display, Drive, End, Ended, Hardware, MonitorSocket, Watch};
use crate::screen::Picture;
use crate::{codes, image, keyboard, screen};

/// Generous: software emulation on a busy CI machine is slow.
const TIME_LIMIT: Duration = Duration::from_secs(120);

/// The loader asks for a key after saving a crash report.
const KEY_REQUEST: &str = "Press any key";
/// The kernel has written everything that it had to, also on the screen.
const LAST_MESSAGE: &str = "and this will be saved there.";
/// The kernel ends without failures, by itself or because somebody asks for a restart.
const ENDED_WELL: &str = ": all went well, and ";
/// The controller of USB, which is in every computer, has done something wrong.
const WRONG_USB: &str = "1b36:000d 0c0330 tried to";
/// The machine waits until somebody presses a key after looking at it.
const PICTURE_REQUEST: &str = "self-test: waiting for a picture of the screen";
/// The kernel is ready for [`Scenario::monitor`].
const MONITOR_REQUEST: &str = "self-test: waiting for the hardware";

struct Scenario {
    name: &'static str,
    cmdline: &'static str,
    cpu: &'static str,
    cpus: &'static str,
    /// Commands to give QEMU when the kernel is ready for it.
    monitor: &'static [&'static str],
    typed: Typed,
    /// The same, but each one only once, when its text appears in the serial port after that of the one before.
    steps: Typed,
    memory_mib: u32,
    display: Display,
    drive: Drive,
    /// What checks the devices, in QEMU's words.
    iommu: Option<&'static str>,
    /// More devices, in QEMU's words.
    devices: &'static [&'static str],
    /// The keyboard that laptops have inside. Without it, all that is typed goes to one that is on USB.
    has_keyboard: bool,
    /// Let the kernel restart the machine, instead of ending it with a verdict.
    restarts: bool,
    /// The codes on the screen before the first restart must have the whole log. There must be time for
    /// a picture.
    codes: bool,
    /// Watch the screen, on a machine without serial port, instead of the serial port.
    on_screen: bool,
    kernel: Kernel,
    program: FirstProgram,
    others: Others,
    end: End,
    /// With [`End::TextSeen`], the machine stops when these have appeared, one after the other. If there are
    /// none, when the first one of `output` does.
    stop_after: &'static [&'static str],
    /// Must appear in the output. On screen, the machine stops when all of them can be seen at once.
    output: &'static [&'static str],
    /// Must not appear in the output, or be on the screen at any moment if that is what is watched.
    never: &'static [&'static str],
    /// Must appear too if the machine runs on a real CPU: QEMU cannot emulate everything.
    output_with_kvm: &'static [&'static str],
    /// Must appear too if there is no real CPU: with one, it depends on which it is.
    output_when_emulated: &'static [&'static str],
    /// Must be on the screen when it ends.
    seen: &'static [&'static str],
    /// Files that must appear on the drive, and texts in them. Everything else on it must
    /// stay the same, byte by byte if there are no new files.
    new_files: &'static [(&'static str, &'static [&'static str])],
    /// The same for the log that the system saves each time that it starts. There can be more. If there is nothing
    /// here, the first program is not `init` or the drive is not for that, nobody can save it.
    logs: Option<&'static [&'static [&'static str]]>,
    /// More drives with the system, for a device that uses `stick1`, `stick2`... They must stay the same.
    sticks: &'static [Stick],
}

/// Keys to press every time a text appears in the serial port, or the first time on the screen if there is no
/// other thing to look at: see [`crate::keyboard`]. Something between braces that has a space is a command for
/// QEMU instead, for what somebody connects and disconnects.
type Typed = &'static [(&'static str, &'static str)];

/// What somebody would do in any computer. All that is typed since that moment is attended to sooner or later.
const MEASURE_AND_RESTART: Typed =
    &[("keyboard: ready", "medir{ret}"), ("shell: measure ended with code 0", "reiniciar{ret}")];

enum Kernel {
    /// Test build.
    Intact,
    /// Without any test code, as published. It has no way to end the machine.
    Release,
    /// Cut in half, as after an interrupted copy.
    Truncated,
    Missing,
}

enum FirstProgram {
    Init,
    /// The one that `test=program-...` needs.
    Probe,
    Truncated,
    Missing,
}

/// What the first program can start.
enum Others {
    Intact,
    Truncated,
    Missing,
    /// What measures never ends.
    EndlessMeasure,
    /// It fails.
    BrokenMeasure,
    /// It is not there.
    NoMeasure,
}

/// Another drive with a system that is just the same.
#[derive(Clone, Copy)]
enum Stick {
    /// Also what says which one it is.
    Twin,
    Other,
}

const BOOT: Scenario = Scenario {
    name: "boots and reports success",
    cmdline: "",
    cpu: "max",
    cpus: "4",
    monitor: &[],
    typed: MEASURE_AND_RESTART,
    steps: &[],
    memory_mib: 512,
    display: Display::Default,
    drive: Drive::Usb,
    iommu: Some("intel-iommu"),
    devices: &[],
    has_keyboard: true,
    restarts: false,
    codes: false,
    on_screen: false,
    kernel: Kernel::Intact,
    program: FirstProgram::Init,
    others: Others::Intact,
    end: End::Success,
    stop_after: &[],
    output: &[
        "Alisio loader",
        "Alisio kernel",
        "MiB usable",
        "interrupts: ",
        "timer: ",
        "protection: ",
        "measured: firmware ",
        "init: hello from outside the kernel",
        "init: starting log console keyboard usb usb-keyboard usb-storage log-saver shell",
        "shell: ready",
        "shell/measure: measured: call ",
        " ns, guest call ",
        "shell/measure: measured: clone ",
        " ns, first write ",
        "shell/measure: measured: idle switch ",
        " ns, idle message ",
        "shell/measure: measured: switch ",
        " ns, message ",
        "shell/measure: measured: full switch ",
        "init: shell wants the computer to restart",
        "init: everything has ended",
        "the computer restarts",
        "measured: thread lock ",
        ENDED_WELL,
    ],
    never: &["did not end in time", WRONG_USB],
    output_with_kvm: &[],
    output_when_emulated: &[],
    seen: &[],
    new_files: &[],
    logs: Some(&[]),
    sticks: &[],
};

/// The kernel must stop and explain why, instead of resetting the machine.
const fn crash(name: &'static str, cmdline: &'static str, report: &'static [&'static str]) -> Scenario {
    Scenario { name, cmdline, end: End::Failure, output: report, ..BOOT }
}

/// A test of what programs can do.
const PROGRAM: Scenario = Scenario { program: FirstProgram::Probe, ..BOOT };

/// What the tests of drivers need: the device that QEMU has for that, which without a mask only reaches 256
/// MiB, twice, and another one that can be reset and has a table of interrupts, behind a bridge.
const FOR_DRIVERS: &[&str] = &[
    "edu,dma_mask=0xffffffffffffffff",
    "edu,dma_mask=0xffffffffffffffff",
    "pcie-root-port,id=bridge,chassis=1",
    "igb,bus=bridge,romfile=",
];

const NO_IOMMU: &str = "IOMMU: none, so a mistake in a driver can damage any memory (";
const IOMMU: &str = "IOMMU: each device only sees what it is lent, and only sends its own interrupts";

const DRIVERS_REPLACED: &[&str] = &[
    "probe: edu drives 1234:11e8",
    "probe: edu-2 drives 1234:11e8",
    "probe: broken drives 8086:10c9",
    "probe: absent has nothing to drive",
    "probe: edu failed with exception 14, so it starts again",
    "probe: edu ended with code 0, so it starts again",
    "client: self-test: another driver used the same device each time that one failed",
    "probe: broken failed with exception 14, and it will not start again",
    "client: self-test: those that never work were given up after ",
    "witness: self-test: who does not use a driver noticed nothing, and waited ",
    "probe: self-test: nothing was left of the drivers",
    "self-test: drivers left nothing behind",
];

/// The same, and one of those times it was because of its device.
const WRONG_DRIVERS_REPLACED: &[&str] = &[
    IOMMU,
    "IOMMU: 00:02.0 1234:11e8 00ff00 tried to write at 0x4000",
    "probe: edu ended because its device tried something that it cannot do, so it starts again",
    "probe: edu failed with exception 14, so it starts again",
    "probe: edu ended with code 0, so it starts again",
    "client: self-test: another driver used the same device each time that one failed",
    "probe: broken failed with exception 14, and it will not start again",
    "witness: self-test: who does not use a driver noticed nothing, and waited ",
    "probe: self-test: nothing was left of the drivers",
    "self-test: drivers left nothing behind",
];

const SCREEN_AND_KEYBOARD: Scenario = Scenario {
    cmdline: "test=program-devices-built-in",
    devices: &[],
    typed: &[
        ("self-test: waiting for keys, 1", "aaaaaaaaaaaaaaaaaaaa"),
        ("self-test: waiting for keys, 2", "aaaaaaaaaaaaaaaaaaaa"),
    ],
    output: &[
        "  screen of 1280x800",
        "  keyboard controller, with interrupt 1",
        "self-test: a program had the screen, of 1280x800 and 1280",
        "self-test: the screen and the keyboard only did what their drivers can ask for",
        "self-test: drivers left nothing behind",
        ENDED_WELL,
    ],
    // The kernel had written this before, and while a program had the screen.
    seen: &["while a program draws, 99", "self-test: a program had the screen", PICTURE_REQUEST],
    ..DRIVERS
};

const TYPING: Scenario = Scenario {
    name: "somebody types with a Spanish keyboard, and programs read it",
    cmdline: "test=program-console",
    typed: &[
        ("self-test: waiting for answer 1", "¿El pingüino añora a su cigüeña, según José?{ret}"),
        ("self-test: waiting for answer 2", "ÁÉÍÓÚÑÇ ÀÖî {alt_r-4}o a@b.es 5€ #1 [x] º·ª \\|{ret}"),
        (
            "self-test: waiting for answer 3",
            "mundo{home}hola {end}!x{backspace}{left}{left}{delete}O{end}.{ret}",
        ),
        (
            "self-test: waiting for answer 4",
            "{caps_lock}ñandú{caps_lock} {kp_1}{kp_decimal}{kp_5}{num_lock}{kp_4}{num_lock}0{kp_enter}",
        ),
        ("self-test: waiting for half a line", "a medias"),
    ],
    output: &[
        "keyboard: ready",
        "liar: self-test: the console did not believe a liar",
        "reader: self-test: answer 1 is «¿El pingüino añora a su cigüeña, según José?»",
        "reader: self-test: answer 2 is «ÁÉÍÓÚÑÇ ÀÖî õ a@b.es 5€ #1 [x] º·ª \\|»",
        "reader: self-test: answer 3 is «hola mundO!.»",
        "reader: self-test: answer 4 is «ÑANDÚ 1.05»",
        "probe: self-test: nothing was left of the services",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    seen: &[
        "¿Qué es? ¿El pingüino añora a su cigüeña, según José?",
        "¿Qué es? ÑANDÚ 1.05",
        // In the same line, unless something of the log arrives between both.
        "missing:",
        "and here a medias",
        PICTURE_REQUEST,
    ],
    ..PROGRAM
};

const CONSOLE_THAT_FAILS: Scenario = Scenario {
    name: "a console and a keyboard that fail are replaced, and nobody has to do anything",
    cmdline: "test=program-console-that-fails",
    typed: &[
        ("keyboard: ready", "s{ret}"),
        ("self-test: waiting for answer 2", "{caps_lock}do{f12}"),
        ("self-test: waiting for answer 3", "{num_lock}tres{ret}"),
    ],
    output: &[
        // Num Lock, and then Caps Lock too.
        "keyboard: self-test: the lights are 010",
        "reader: self-test: answer 1 is «s»",
        "keyboard: self-test: the lights are 110",
        "probe: keyboard failed with exception 14, so it starts again",
        "keyboard: self-test: the lights are 110",
        "reader: self-test: answer 2 is «DOS»",
        "probe: console failed with exception 14, so it starts again",
        // The new console does not know about the lights of the last one.
        "keyboard: self-test: the lights are 000",
        "reader: self-test: answer 3 is «tres»",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    // The new console has all the log, but what programs wrote in the other one is lost.
    seen: &["probe: console failed with exception 14", "again: tres", "the last one:", PICTURE_REQUEST],
    ..PROGRAM
};

/// What the devices tried, in order.
const MISTAKES: &[&str] = &[
    IOMMU,
    "tried to write at 0x4000000, and it cannot",
    "tried to read at 0x4000000, and it cannot",
    "IOMMU: 01:00.0 8086:10c9 020000 tried to send the interrupt 55, and it cannot (reason 0x22)",
    "IOMMU: 01:00.0 8086:10c9 020000 tried to send the interrupt 48, and it cannot (reason 0x26)",
    "self-test: no device did anything that it could not do",
    "self-test: drivers left nothing behind",
];

const DRIVERS: Scenario = Scenario {
    devices: FOR_DRIVERS,
    output: &[
        IOMMU,
        "devices: 9, and 1 bridges",
        " 1234:11e8 00ff00",
        "  01:00.0 8086:10c9 020000",
        "self-test: found 11 devices",
        "self-test: no device wrote anything after its driver ended",
        "self-test: each of 10 interrupts was for whoever waited for it",
        "self-test: a driver can look at the table of its interrupts: true",
        "self-test: every driver had its device, and nothing else",
        "self-test: drivers left nothing behind, after ",
    ],
    ..PROGRAM
};

/// Only Intel CPUs tell the revision of their microcode or send hardware errors to all of
/// them, and in software emulation QEMU pretends to be AMD.
const HP_CPU: &str = "max,vendor=GenuineIntel,family=6,model=142,stepping=10,ucode-rev=0xf600000000,\
                      model-id=Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz";

const SAVED_REPORT: &[&str] = &[
    "Alisio kernel",
    "MiB usable",
    "KERNEL PANIC: kernel stack overflow at 0xffffffff80",
    "vector 8",
    "r15 ", // the end of the report
];

/// What comes back from a test on a laptop.
const SAVED_LOG: &[&str] = &[
    "Alisio kernel",
    "MiB usable",
    "init: starting log console keyboard usb usb-keyboard usb-storage log-saver shell",
    "shell/measure: measured: full switch ",
    "measured: thread lock ",
    ENDED_WELL,
];

const WAITS_DONE: &[&str] = &[
    "probe: self-test: whoever waits is told, and nobody else",
    "self-test: waiting left nothing behind",
    ENDED_WELL,
];

const MESSAGES_DONE: &[&str] = &[
    "probe: self-test: every message arrived once, whole and in order",
    "self-test: messages left nothing behind",
    ENDED_WELL,
];

const GUESTS_DONE: &[&str] = &[
    "probe: self-test: this was written by another program",
    "probe: self-test: programs of another system only saw what is theirs, and only this one heard them",
    "self-test: programs of another system left nothing behind",
    ENDED_WELL,
];

const CLONES_DONE: &[&str] = &[
    "self-test: only the pages where somebody writes are copied",
    "probe: self-test: each copy only had what it should",
    "self-test: copies left nothing behind",
    ENDED_WELL,
];

const GROUPS_DONE: &[&str] = &[
    "probe: self-test: groups only had what they could, and nothing was left of them",
    "self-test: groups left nothing behind",
    ENDED_WELL,
];

const FAILURES_DONE: &[&str] = &[
    "probe: self-test: 40 programs failed; ",
    "self-test: nothing was left of those that failed",
    ENDED_WELL,
];

const FAMILY: Scenario = Scenario {
    cmdline: "test=program-family",
    output: &[
        // Nobody can write there as if it were another one.
        "parent/child: self-test: another service took the place of the one that failed",
        "parent: self-test: a program had a part of what its parent has, also after a failure of the service",
        "parent: self-test: a program noticed that a service of its parent will not be there any more",
        "parent/last: self-test: this one was one too many",
        "parent: self-test: nothing was left of those that a program had started",
        "parent: self-test: others can start programs although this one cannot start more",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    ..PROGRAM
};

const REQUESTS: Scenario = Scenario {
    cmdline: "test=program-requests",
    output: &[
        "asker: self-test: init knows how everything is",
        "probe: asker ends counter, so it starts again",
        "asker: self-test: a service that is ended starts again, and that is not a failure",
        "probe: asker ends worker, and it will not start again",
        "asker: self-test: init refuses what is not right",
        "probe: asker failed with exception 14, so it starts again",
        "probe: asker ends asker, so it starts again",
        "probe: asker wants the computer to restart",
        "asker: self-test: nothing else is ended when all of them are ending",
        "probe: self-test: nothing was left of the services",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    ..PROGRAM
};

const FINDERS: Scenario = Scenario {
    cmdline: "test=program-finders",
    output: &[
        "probe: toy drives 1234:0001",
        "probe: toy-2 drives 1234:0002",
        "probe: 1234:0001 is not there any more, for toy",
        "did not end in time",
        "finder: self-test: each device had a driver while it was there",
        "probe: toy failed with exception 14, and it will not start again",
        "probe: toy ended with code 0, and it will not start again",
        "finder: self-test: what fails with a device does not matter for the next one",
        "probe: there are too many devices, so nobody can use 1234:0008",
        "finder: self-test: there is a limit for the devices, and for their drivers",
        "finder: self-test: init does not believe that anything is a device",
        "probe: finder failed with exception 14, so it starts again",
        "finder: self-test: when who finds devices fails, their drivers end",
        "finder: self-test: who finds devices ends after their drivers",
        "probe: self-test: nothing was left of the services",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    never: &[WRONG_USB],
    ..PROGRAM
};

const USB_DRIVER_THAT_LIES: Scenario = Scenario {
    name: "a driver only can do what is of its USB device, and nothing is left if it fails",
    cmdline: "test=program-usb",
    has_keyboard: false,
    devices: &["usb-kbd"],
    typed: &[
        ("self-test: waiting for a key of USB, 1", "a"),
        ("self-test: waiting for a key of USB, 2", "b"),
        ("self-test: waiting for a key of USB, 3", "c"),
        ("self-test: waiting for a key of USB, 4", "d"),
    ],
    output: &[
        "driver: self-test: a driver cannot ask for what is not of its interface",
        "driver: self-test: only one driver has a device",
        "probe: driver failed with exception 14, so it starts again",
        "driver: self-test: a driver that failed did not leave anything half done",
        "driver: self-test: a driver that does not read what it asks for has to start again",
        "probe: self-test: nothing was left of the services",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    never: &["did not end in time", "does not work", WRONG_USB],
    ..PROGRAM
};

/// It drives the USB drive from which this starts, which has to end as it was.
const DOORS_OF_A_PARTITION: Scenario = Scenario {
    name: "a program only can write in a partition through the door that is for that, and nowhere else",
    cmdline: "test=program-disks",
    output: &[
        ": a disk of 64 MiB, with 1 partition",
        "owner: self-test: nobody writes through a door that is only for reading",
        "owner: self-test: nobody goes out of a partition",
        "owner: self-test: what a client leaves behind is for the next one",
        "probe: self-test: nothing was left of the services",
        "self-test: services left nothing behind",
        ENDED_WELL,
    ],
    never: &["did not end in time", "does not work", "the disk fails", "owner ended with code 1", WRONG_USB],
    ..PROGRAM
};

const SERVICES_DONE: &[&str] = &[
    "client: self-test: those that failed were replaced, behind the same door",
    "probe: counter ended with code 0, so it starts again in 0.1 s",
    "client: self-test: those that never work were given up",
    "probe: broken failed with exception 14, and it will not start again",
    "probe: missing cannot start: it is not in the file with the programs, and it will not start again",
    "witness: self-test: a liar did not disturb another client",
    "liar: self-test: a long line: -",
    "console: self-test: the console could follow the log, in ",
    "console: self-test: who comes late to the log gets all of it at once",
    "liar: self-test: a line client: that looks like two",
    "probe: liar ended with code 3",
    "middle: self-test: what this needs was there until the end",
    "probe: deaf did not end in time",
    "probe: self-test: nothing was left of the services",
    "self-test: services left nothing behind",
    ENDED_WELL,
];

const SERVICES: Scenario = Scenario {
    cmdline: "test=program-services",
    output: SERVICES_DONE,
    // One of them does not want to.
    never: &[],
    ..PROGRAM
};

const LOAD_DONE: &[&str] =
    &["probe: self-test: nobody was forgotten in ", "self-test: nothing was left waiting", ENDED_WELL];

/// The shell says this first.
const READY: &str = "Escribe «ayuda» para ver qué puedes pedirle.";

/// Somebody who only has the screen and the keyboard, and what is published. Each order is typed when the answer
/// to the last one can be seen.
const SHELL: Scenario = Scenario {
    name: "somebody asks the system for all that it can do",
    kernel: Kernel::Release,
    others: Others::EndlessMeasure,
    on_screen: true,
    typed: &[
        (READY, "ayuda{ret}"),
        ("  terminar NOMBRE   termina un programa", "Programas{ret}"),
        ("\nshell               en marcha           1 ", "memoria{ret}"),
        ("\nLos programas  ", "dispositivos{ret}"),
        ("\nffff:0002  Teclado que no es USB                       keyboard", "borrar todo{ret}"),
        ("No conozco la orden «borrar».", "terminar{ret}"),
        ("Falta decir qué programa: «terminar NOMBRE».", "terminar nadie{ret}"),
        ("No hay ningún programa que se llame «nadie».", "medir ya{ret}"),
        ("Sobra algo. Se escribe «medir».", "medir{ret}programas{ret}"),
        ("\n  measure           en marcha           1 ", "medir{ret}"),
        ("Ya se está midiendo.", "terminar measure{ret}"),
        ("\nmeasure ya no está en marcha.", "terminar log{ret}"),
        ("init: shell ends log, so it starts again", "terminar keyboard{ret}"),
        ("init: shell ends keyboard, so it starts again", "terminar console{ret}"),
        ("init: shell ends console, so it starts again", "programas{ret}"),
        ("\nconsole             en marcha           2 ", "terminar shell{ret}"),
        ("init: shell ends shell, so it starts again", "programas{ret}"),
    ],
    end: End::TextSeen,
    output: &[
        "\nlog                 en marcha           2 ",
        "\nconsole             en marcha           2 ",
        "\nkeyboard            en marcha           2 ",
        "\nshell               en marcha           2 ",
    ],
    // Only one can measure, and only those that are there can end.
    never: &["measure-2", "que se llame «measure»"],
    ..BOOT
};

/// Connects a keyboard there and disconnects it, eight times.
macro_rules! come_and_go {
    ($port:literal) => {
        concat!(come_and_go!(four $port), come_and_go!(four $port))
    };
    (four $port:literal) => {
        concat!(come_and_go!(two $port), come_and_go!(two $port))
    };
    (two $port:literal) => {
        concat!(come_and_go!(one $port), come_and_go!(one $port))
    };
    (one $port:literal) => {
        concat!("{device_add usb-kbd,id=fast,port=", $port, "}{device_del fast}")
    };
}

/// The only keyboard that there is comes and goes, so what is typed only can come from the one that is there.
const USB_KEYBOARDS: Scenario = Scenario {
    name: "somebody connects USB keyboards, also to a hub, and disconnects them",
    has_keyboard: false,
    typed: &[
        (READY, "{device_add usb-kbd,id=first,port=2}"),
        ("usb-keyboard: ready", "programas{ret}"),
        (
            "\nusb-keyboard        en marcha           1 ",
            "{device_add usb-hub,id=hub,port=3}{device_add usb-kbd,id=second,port=3.1}",
        ),
        ("usb-keyboard-2: ready", "{device_del first}"),
        ("0627:0001 is not there any more, for usb-keyboard", "dispositivos{ret}"),
        ("\n0627:0001  USB: teclado                                usb-keyboard-2", "programas{ret}"),
        ("\nusb-keyboard        parado              1 ", "{device_del hub}"),
    ],
    output: &[
        "\nusb-keyboard-2      en marcha           1 ",
        "usb: port 7.1: nothing is there any more",
        "usb: port 7: nothing is there any more",
        "0627:0001 is not there any more, for usb-keyboard-2",
    ],
    never: &["does not work", "it starts again", "failed", WRONG_USB],
    ..SHELL
};

/// Neither the drivers nor whoever types has to do anything when one of the programs in the way fails.
const USB_THAT_FAILS: Scenario = Scenario {
    name: "somebody ends what looks after a USB keyboard, and goes on typing",
    has_keyboard: false,
    typed: &[],
    steps: &[
        ("usb: ready", "{device_add usb-hub,id=hub,port=3}"),
        (
            "usb: port 7: 0409:55aa, a hub",
            "{device_add usb-hub,id=second,port=3.2}{device_add usb-kbd,id=typed,port=3.2.5}",
        ),
        ("usb-keyboard: ready", "terminar usb-keyboard{ret}"),
        ("init: shell ends usb-keyboard, so it starts again", ""),
        ("usb-keyboard: ready", "terminar usb{ret}"),
        ("init: shell ends usb, so it starts again", ""),
        ("usb: ready", ""),
        ("usb: port 7.2.5: 0627:0001, class 030101", ""),
        ("usb-keyboard: ready", "medir{ret}"),
        ("shell: measure ended with code 0", "{device_del second}"),
        ("0627:0001 is not there any more, for usb-keyboard", "{device_add usb-kbd,id=last,port=3.8}"),
        ("usb-keyboard: ready", "reiniciar{ret}"),
    ],
    output: &["init: shell wants the computer to restart", "init: everything has ended", ENDED_WELL],
    never: &["does not work", "failed", "did not end in time", WRONG_USB],
    ..BOOT
};

/// Things on USB that are there since before the computer starts, so the firmware has used them, or at least
/// has looked at them.
const USB_FROM_THE_START: Scenario = Scenario {
    name: "a USB keyboard that is there from the start works, next to others that nobody drives",
    has_keyboard: false,
    devices: &[
        "usb-hub,port=2",
        "usb-kbd,port=2.3,usb_version=1",
        "usb-mouse,port=2.1",
        "usb-wacom-tablet,port=2.4",
        "usb-ccid,port=2.5",
        "usb-net,port=2.8",
        "usb-audio,port=3,audiodev=silence",
        "usb-tablet,port=4",
    ],
    typed: &[
        ("usb-keyboard: ready", "dispositivos{ret}"),
        // Perhaps they were not all there yet.
        ("\n0627:0001  USB: teclado ", "dispositivos{ret}"),
    ],
    output: &[
        "\n46f4:0001  USB: memoria o disco                        usb-storage",
        "\n0627:0001  USB: teclado                                usb-keyboard",
        "\n0627:0001  USB: teclas, luces o mandos                 nadie",
        "\n0627:0001  USB: ratón                                  nadie",
        "\n056a:0000  USB: ratón                                  nadie",
        "\n08e6:4433  USB: lector de tarjetas de identificación   nadie",
        "\n0525:a4a2  USB: comunicaciones                         nadie",
        "\n46f4:0002  USB: sonido                                 nadie",
    ],
    never: &["does not work", "it starts again", "failed", WRONG_USB],
    ..SHELL
};

/// The same thing comes and goes faster than anybody could do it, also while whoever looks after it is busy.
const USB_THAT_COMES_AND_GOES: Scenario = Scenario {
    name: "USB devices that come and go very fast leave nothing behind",
    has_keyboard: false,
    typed: &[],
    steps: &[
        ("usb: ready", concat!(come_and_go!("2"), "{device_add usb-hub,id=hub,port=3}")),
        (
            "usb: port 7: 0409:55aa, a hub",
            concat!(come_and_go!("3.1"), "{device_add usb-hub,id=second,port=3.8}"),
        ),
        (
            "usb: port 7.8: 0409:55aa, a hub",
            concat!(
                come_and_go!("3.8.4"),
                "{device_add usb-kbd,id=typed,port=3.8.4}{device_del hub}{device_add usb-hub,id=hub,port=3}",
                "{device_add usb-hub,id=second,port=3.8}{device_add usb-kbd,id=typed,port=3.8.4}",
            ),
        ),
        ("usb: port 7.8.4: 0627:0001, class 030101", ""),
        (": ready", "medir{ret}"),
        ("shell: measure ended with code 0", "reiniciar{ret}"),
    ],
    output: &["init: shell wants the computer to restart", "init: everything has ended", ENDED_WELL],
    never: &["failed", "did not end in time", WRONG_USB],
    ..BOOT
};

const IS_SAVED: &str = "log-saver: the log is saved in \\ALISIO\\LOGS\\LOG001.TXT";
const IS_SAVED_AGAIN: &str = "log-saver: the log is saved in \\ALISIO\\LOGS\\LOG002.TXT";

/// What there is already in the file the first time that something is saved.
const FROM_THE_START: &[&str] = &[
    "Alisio kernel",
    "MiB usable",
    "init: starting log console keyboard usb usb-keyboard usb-storage log-saver shell",
    ": a disk of 64 MiB, with 1 partition",
    "init: this started from partition 1 of usb-storage",
];

/// Nobody asks it to end: somebody stops the machine as soon as it says that.
const LOG_WITHOUT_RESTARTING: Scenario = Scenario {
    name: "the log is saved on the USB drive while the system works",
    typed: &[],
    end: End::TextSeen,
    output: &[IS_SAVED],
    logs: Some(&[FROM_THE_START]),
    ..BOOT
};

const LOG_UNTIL_THE_END: Scenario = Scenario {
    name: "when the system ends in order, all is saved until then",
    typed: &[],
    steps: &[(IS_SAVED, "medir{ret}"), ("shell: measure ended with code 0", "reiniciar{ret}")],
    output: &[IS_SAVED, "init: everything has ended", ENDED_WELL],
    logs: Some(&[&[
        "Alisio kernel",
        "shell/measure: measured: full switch ",
        "init: shell wants the computer to restart",
        "log-saver: this is the last thing that is saved here",
    ]]),
    ..BOOT
};

const LOGS_OF_SEVERAL_STARTS: Scenario = Scenario {
    name: "each start has its own log, also if who saves it or who drives the disk fails",
    kernel: Kernel::Release,
    restarts: true,
    typed: &[],
    steps: &[
        (IS_SAVED, "reiniciar{ret}"),
        (IS_SAVED_AGAIN, "terminar usb-storage{ret}"),
        ("log-saver: the log is saved in \\ALISIO\\LOGS\\LOG003.TXT", "terminar log-saver{ret}"),
    ],
    end: End::TextSeen,
    stop_after: &["log-saver: the log is saved in \\ALISIO\\LOGS\\LOG004.TXT"],
    output: &[
        "init: shell ends usb-storage, so it starts again",
        "init: shell ends log-saver, so it starts again",
    ],
    never: &["does not work", "failed", "fails", "did not end in time", WRONG_USB],
    logs: Some(&[
        &[
            "init: shell wants the computer to restart",
            "log-saver: this is the last thing that is saved here",
        ],
        FROM_THE_START,
        &["Alisio kernel", "init: shell ends usb-storage, so it starts again"],
        &["Alisio kernel", "init: shell ends log-saver, so it starts again"],
    ]),
    ..BOOT
};

/// The others have the same files inside, and their own identity.
const LOG_WITH_ANOTHER_DRIVE: Scenario = Scenario {
    name: "only the USB drive from which this started can be written, and not another one with a system",
    sticks: &[Stick::Other, Stick::Other],
    devices: &["usb-storage,drive=stick1,port=2", "usb-hub,port=3", "usb-storage,drive=stick2,port=3.1"],
    typed: &[],
    steps: &[
        (IS_SAVED, "medir{ret}"),
        ("shell: measure ended with code 0", "terminar log-saver{ret}"),
        (IS_SAVED_AGAIN, "reiniciar{ret}"),
    ],
    output: &[
        "usb-storage-2: a disk of 64 MiB, with 1 partition",
        "usb-storage-3: a disk of 64 MiB, with 1 partition",
        "init: everything has ended",
        ENDED_WELL,
    ],
    logs: Some(&[FROM_THE_START, &["init: shell ends log-saver, so it starts again"]]),
    ..BOOT
};

const TWO_EQUAL_DRIVES: Scenario = Scenario {
    name: "if there are two USB drives that are the same, nobody writes in any of them",
    sticks: &[Stick::Twin],
    devices: &["usb-storage,drive=stick1,port=4"],
    typed: &[],
    steps: &[
        (
            "init: nobody can write in any partition: there are several like the one from which this started",
            "medir{ret}",
        ),
        ("shell: measure ended with code 0", "reiniciar{ret}"),
    ],
    output: &["usb-storage-2: a disk of 64 MiB, with 1 partition", "init: everything has ended", ENDED_WELL],
    never: &["init: log-saver drives", "did not end in time", WRONG_USB],
    logs: None,
    ..BOOT
};

/// It has the same as the first one, but it was not there when the computer started.
const DRIVES_THAT_COME_LATER: Scenario = Scenario {
    name: "nobody writes in a USB drive that somebody connects later, even if it is the same or it was the first one",
    sticks: &[Stick::Twin],
    typed: &[],
    steps: &[
        (IS_SAVED, "{device_add usb-storage,drive=stick1,port=3}"),
        ("usb-storage-2: a disk of 64 MiB, with 1 partition", "{device_del start}"),
        (
            "init: nobody can write any more: the disk from which this started is not there any more",
            "{device_add usb-storage,drive=system,port=4}",
        ),
        (": a disk of 64 MiB, with 1 partition", "medir{ret}"),
        ("shell: measure ended with code 0", "reiniciar{ret}"),
    ],
    output: &["init: everything has ended", ENDED_WELL],
    never: &["LOG002.TXT", "failed", "did not end in time", WRONG_USB],
    logs: Some(&[FROM_THE_START]),
    ..BOOT
};

const LOG_ON_A_PROTECTED_DRIVE: Scenario = Scenario {
    name: "the system works although nobody can write in its USB drive",
    drive: Drive::WriteProtectedUsb,
    typed: &[],
    steps: &[
        ("log-saver: nothing else of the log is saved: nobody can write in the disk", "medir{ret}"),
        ("shell: measure ended with code 0", "reiniciar{ret}"),
    ],
    output: &["init: everything has ended", ENDED_WELL],
    never: &["log-saver: the log is saved", "failed", "did not end in time", WRONG_USB],
    ..BOOT
};

const SYSTEM_ON_AN_INTERNAL_DISK: Scenario = Scenario {
    name: "nobody writes in a USB drive if this did not start from it",
    drive: Drive::Internal,
    sticks: &[Stick::Twin],
    devices: &["qemu-xhci", "usb-storage,drive=stick1"],
    typed: &[],
    steps: &[
        ("init: nobody can write in any partition: this did not start from a USB disk", "medir{ret}"),
        ("shell: measure ended with code 0", "reiniciar{ret}"),
    ],
    output: &["usb-storage: a disk of 64 MiB, with 1 partition", "init: everything has ended", ENDED_WELL],
    never: &["init: log-saver drives", "did not end in time", WRONG_USB],
    ..BOOT
};

const SCENARIOS: &[Scenario] = &[
    // The first, because it takes longer than all the others together.
    Scenario {
        name: "threads share the CPUs fairly for a minute",
        cmdline: "test=fair",
        output: &["7 threads shared 4 CPUs for 60 s", "self-test: the CPUs were shared fairly", ENDED_WELL],
        ..BOOT
    },
    BOOT,
    SHELL,
    Scenario {
        name: "somebody ends the log while something else writes in it, and nothing is lost",
        others: Others::EndlessMeasure,
        typed: &[
            ("keyboard: ready", "medir{ret}"),
            ("shell/measure: nobody asks for anything", "terminar log{ret}"),
        ],
        end: End::TextSeen,
        output: &[],
        // The first one can come from the service that ends.
        stop_after: &[
            "init: shell ends log, so it starts again",
            "shell/measure: nobody asks for anything",
            "shell/measure: nobody asks for anything",
            "shell/measure: nobody asks for anything",
        ],
        ..BOOT
    },
    Scenario {
        name: "somebody measures, and is told when it is done",
        others: Others::Intact,
        typed: &[(READY, "medir{ret}terminar log{ret}")],
        output: &[
            "init: shell ends log, so it starts again",
            "shell/measure: measured: call ",
            "shell/measure: measured: clone ",
            "shell/measure: measured: idle switch ",
            "shell/measure: measured: switch ",
            "shell/measure: measured: full switch ",
            "shell: measure ended with code 0",
            "He acabado de medir.",
        ],
        ..SHELL
    },
    Scenario {
        name: "a program that fails when somebody asks for it is explained",
        others: Others::BrokenMeasure,
        typed: &[(READY, "medir{ret}")],
        output: &[
            "\nmeasure ha fallado. El registro, arriba, dice cómo.",
            "shell: measure ended with code 101",
        ],
        ..SHELL
    },
    Scenario {
        name: "a program that cannot start when somebody asks for it is explained",
        others: Others::NoMeasure,
        typed: &[(READY, "medir{ret}")],
        output: &[
            "\nNo he podido arrancar measure. El registro, arriba, dice por qué.",
            "shell: measure cannot start: it is not in the file with the programs",
        ],
        ..SHELL
    },
    USB_KEYBOARDS,
    USB_THAT_FAILS,
    Scenario {
        name: "somebody ends what looks after a USB keyboard, with one CPU",
        cpus: "1",
        ..USB_THAT_FAILS
    },
    Scenario {
        name: "somebody ends what looks after a USB keyboard, without an IOMMU",
        iommu: None,
        ..USB_THAT_FAILS
    },
    USB_THAT_COMES_AND_GOES,
    Scenario {
        name: "USB devices that come and go very fast leave nothing behind, with one CPU",
        cpus: "1",
        ..USB_THAT_COMES_AND_GOES
    },
    USB_FROM_THE_START,
    LOG_WITHOUT_RESTARTING,
    LOG_UNTIL_THE_END,
    LOGS_OF_SEVERAL_STARTS,
    LOG_WITH_ANOTHER_DRIVE,
    TWO_EQUAL_DRIVES,
    DRIVES_THAT_COME_LATER,
    LOG_ON_A_PROTECTED_DRIVE,
    SYSTEM_ON_AN_INTERNAL_DISK,
    USB_DRIVER_THAT_LIES,
    Scenario {
        name: "a driver only can do what is of its USB device, with one CPU",
        cpus: "1",
        ..USB_DRIVER_THAT_LIES
    },
    DOORS_OF_A_PARTITION,
    Scenario { name: "boots with memory above 4 GiB", memory_mib: 6144, output: &["memory: 6"], ..BOOT },
    Scenario {
        name: "a kernel panic is reported as failure",
        cmdline: "test=panic",
        end: End::Failure,
        output: &["KERNEL PANIC", "requested on the command line"],
        ..BOOT
    },
    Scenario {
        name: "the release image boots",
        kernel: Kernel::Release,
        end: End::TextSeen,
        stop_after: &["the computer restarts"],
        output: &[
            ENDED_WELL,
            "Alisio kernel",
            "shell/measure: measured: full switch ",
            "init: everything has ended",
            "the computer restarts",
        ],
        ..BOOT
    },
    Scenario {
        name: "the computer restarts when somebody asks for it",
        kernel: Kernel::Release,
        typed: &[("shell: ready", "reiniciar{ret}")],
        restarts: true,
        end: End::TextSeen,
        stop_after: &[ENDED_WELL, "Alisio loader", "shell: ready"],
        output: &[
            "init: shell wants the computer to restart",
            "init: everything has ended",
            "the computer restarts",
        ],
        ..BOOT
    },
    Scenario {
        name: "the log can be read on screen",
        cmdline: PUBLISHED_CMDLINE,
        kernel: Kernel::Release,
        display: Display::FullHd,
        on_screen: true,
        // Whoever types this is not as fast as a machine: the log is already being saved.
        typed: &[
            ("log-saver: the log is saved in ", "medir{ret}"),
            ("shell: measure ended with code 0", "reiniciar{ret}"),
        ],
        end: End::TextSeen,
        // What somebody sees after a test on a laptop: the last ten lines. The rest is in the codes.
        output: &[
            "log-saver: this is the last thing that is saved here",
            "init: everything has ended",
            "measured: thread lock ",
            "Alisio kernel",
            ENDED_WELL,
            "The codes below have the whole log",
            "Start it from the USB drive again, and this will be saved there.",
        ],
        ..BOOT
    },
    Scenario {
        name: "a crash can be read on a laptop screen",
        cmdline: "test=stack-overflow",
        display: Display::FullHd,
        on_screen: true,
        end: End::TextSeen,
        output: &[
            "The codes below have the whole log",
            "on CPU 0, in Alisio kernel",
            "KERNEL PANIC: kernel stack overflow at 0xffffffff8",
            "vector 8",
            "Take a photo of this screen",
        ],
        ..BOOT
    },
    Scenario {
        name: "a crash while writing on screen is still shown",
        cmdline: "test=busy-screen",
        on_screen: true,
        end: End::TextSeen,
        output: &["KERNEL PANIC", "while the screen was in use", "Take a photo of this screen"],
        ..BOOT
    },
    Scenario {
        name: "the screen of a crash has the whole log as codes",
        cmdline: "test=stack-overflow crash-delay=5",
        display: Display::FullHd,
        restarts: true,
        codes: true,
        end: End::TextSeen,
        output: &["report is in \\ALISIO\\CRASH01.TXT"],
        new_files: &[("/ALISIO/CRASH01.TXT", SAVED_REPORT)],
        ..BOOT
    },
    Scenario {
        name: "a failure while drawing the codes does not lose the log",
        cmdline: "test=broken-codes crash-delay=1",
        restarts: true,
        end: End::TextSeen,
        output: &["report is in \\ALISIO\\CRASH01.TXT", "The computer restarts in 1 s"],
        new_files: &[("/ALISIO/CRASH01.TXT", &["Alisio kernel", "requested on the command line"])],
        ..BOOT
    },
    Scenario {
        name: "crash reports are saved on the USB drive after a restart",
        cmdline: "test=stack-overflow crash-delay=1",
        restarts: true,
        end: End::TextSeen,
        output: &[
            "report is in \\ALISIO\\CRASH02.TXT",
            "report is in \\ALISIO\\CRASH01.TXT",
            "The computer restarts in 1 s",
        ],
        new_files: &[("/ALISIO/CRASH01.TXT", SAVED_REPORT), ("/ALISIO/CRASH02.TXT", SAVED_REPORT)],
        ..BOOT
    },
    Scenario {
        name: "one intact copy of the log is enough, and the loader says what happened to the others",
        cmdline: "test=damaged-logs crash-delay=1",
        memory_mib: 8 * 1024,
        restarts: true,
        end: End::TextSeen,
        output: &[
            "the log of the last start, in RAM: intact at 128 MiB, damaged at 256 MiB, \
             intact at 512 MiB, zeros at 1024 MiB, something else at 6144 MiB",
            "request to erase the RAM in the next start: none",
            "report is in \\ALISIO\\CRASH01.TXT",
            "report is in \\ALISIO\\CRASH02.TXT",
        ],
        new_files: &[
            ("/ALISIO/CRASH01.TXT", &["Alisio kernel, first log"]),
            ("/ALISIO/CRASH02.TXT", &["Alisio kernel, second log"]),
        ],
        ..BOOT
    },
    Scenario {
        name: "the log of a start without problems is saved too, if asked for",
        cmdline: "report=always crash-delay=1",
        kernel: Kernel::Release,
        restarts: true,
        end: End::TextSeen,
        output: &[
            "log is in \\ALISIO\\LOG02.TXT",
            "log is in \\ALISIO\\LOG01.TXT",
            ENDED_WELL,
            "The computer restarts in 1 s",
        ],
        new_files: &[("/ALISIO/LOG01.TXT", SAVED_LOG), ("/ALISIO/LOG02.TXT", SAVED_LOG)],
        ..BOOT
    },
    // As similar to the first test on a laptop as it gets here.
    Scenario {
        name: "what the laptops get works on a USB drive that is larger",
        cmdline: "report=always crash-delay=5",
        kernel: Kernel::Release,
        cpus: "8,cores=4,threads=2",
        memory_mib: 24 * 1024,
        display: Display::FullHd,
        drive: Drive::LargerUsb,
        restarts: true,
        codes: true,
        end: End::TextSeen,
        output: &[
            "log is in \\ALISIO\\LOG01.TXT",
            "screen: 1920x1080",
            "ACPI tables: FACP",
            IOMMU,
            "8 working",
        ],
        new_files: &[("/ALISIO/LOG01.TXT", SAVED_LOG)],
        ..BOOT
    },
    Scenario {
        name: "the log is saved, if asked for, when the first program cannot run",
        cmdline: "report=always crash-delay=1",
        program: FirstProgram::Truncated,
        kernel: Kernel::Release,
        restarts: true,
        end: End::TextSeen,
        output: &["report is in \\ALISIO\\CRASH01.TXT", "ALISIO CANNOT START"],
        new_files: &[("/ALISIO/CRASH01.TXT", &["Alisio kernel", "INIT.ELF cannot run"])],
        ..BOOT
    },
    Scenario {
        name: "asking for the log changes nothing where it cannot be saved",
        cmdline: "report=always crash-delay=1",
        drive: Drive::Internal,
        output: &["crash reports: only on screen", "the log cannot be saved", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a write-protected USB drive does not stop the next start",
        cmdline: "test=panic crash-delay=1",
        drive: Drive::WriteProtectedUsb,
        restarts: true,
        end: End::TextSeen,
        output: &["report could not be saved", "KERNEL PANIC", "The computer restarts in 1 s"],
        ..BOOT
    },
    Scenario {
        name: "nothing is written when the system is on an internal disk",
        cmdline: "test=panic crash-delay=1",
        drive: Drive::Internal,
        restarts: true,
        end: End::TextSeen,
        output: &["Hold the power button", "KERNEL PANIC", "crash reports: only on screen"],
        ..BOOT
    },
    Scenario {
        name: "boots without a screen",
        display: Display::None,
        // Nobody can ask for anything, so there is nothing to wait for.
        output: &[
            "There is no screen the kernel can use",
            "Alisio kernel",
            "init: console has nothing to drive",
            "shell: there is no console, so nobody can ask for anything",
            "there is nothing else to do",
        ],
        ..BOOT
    },
    Scenario {
        name: "every free page can be used",
        cmdline: "test=all-memory",
        output: &["self-test: used and freed", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "the heap works, also after running out of memory",
        cmdline: "test=heap",
        output: &["self-test: collections work", "self-test: ran out of memory", ENDED_WELL],
        ..BOOT
    },
    crash(
        "running out of memory where it cannot be handled is reported",
        "test=out-of-memory",
        &["KERNEL PANIC", "memory allocation of 1048576 bytes failed", "Take a photo of this screen"],
    ),
    Scenario {
        name: "the kernel lets go of what the loader mapped for the switch",
        cmdline: "test=lower-half",
        output: &["self-test: the lower half is empty", ENDED_WELL],
        ..BOOT
    },
    crash(
        "kernel code cannot be changed through the direct map",
        "test=code-alias",
        &["PANIC: write to unmapped memory at 0xffff8000"],
    ),
    crash(
        "every emergency stack has a guard page",
        "test=emergency-guard",
        &["PANIC: write to unmapped memory at 0xffffffff80"],
    ),
    crash(
        "the stack has a guard page",
        "test=stack-guard",
        &["PANIC: kernel stack overflow at 0xffffffff80"],
    ),
    crash(
        "runaway recursion is reported",
        "test=stack-overflow",
        &["PANIC: kernel stack overflow at 0xffffffff80"],
    ),
    crash(
        "kernel code is read-only",
        "test=write-code",
        &["PANIC: write to read-only memory at 0xffffffff80"],
    ),
    crash(
        "constants are read-only",
        "test=write-constant",
        &["PANIC: write to read-only memory at 0xffffffff80"],
    ),
    crash(
        "data is not executable",
        "test=execute-data",
        &["PANIC: execution of non-executable memory at 0xffffffff80"],
    ),
    crash("null is not mapped", "test=null", &["PANIC: null pointer: write to unmapped memory at 0x0"]),
    crash(
        "a crash report shows the exact registers",
        "test=registers",
        &[
            "PANIC: invalid instruction (#UD)",
            "rax 1010101010101010  rbx 1111111111111111  rcx 1212121212121212",
            "rdx 1313131313131313  rsi 1414141414141414  rdi 1515151515151515",
            "rbp 1616161616161616  r8  1717171717171717  r9  1818181818181818",
            "r10 1919191919191919  r11 1a1a1a1a1a1a1a1a  r12 1b1b1b1b1b1b1b1b",
            "r13 1c1c1c1c1c1c1c1c  r14 1d1d1d1d1d1d1d1d  r15 1e1e1e1e1e1e1e1e",
        ],
    ),
    crash(
        "an NMI is reported even without a stack",
        "test=nmi",
        &["PANIC: non-maskable interrupt (NMI)", "rsp 0000000000000000"],
    ),
    crash(
        "a machine check is reported even without a stack",
        "test=machine-check",
        &["PANIC: machine check (#MC)", "rsp 0000000000000000"],
    ),
    Scenario {
        name: "the CPU of the HP is recognised",
        cpu: HP_CPU,
        output: &[
            "cpu: Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz, family 6 model 142 stepping 10, microcode 0xf6",
            "cpu features: ",
            "cpu vulnerabilities assumed: spectre-v1 spectre-v2 ",
            ENDED_WELL,
        ],
        ..BOOT
    },
    Scenario {
        name: "a corrected hardware error is noticed once",
        cmdline: "test=corrected-error",
        // Bank 2: a valid error, corrected, with an address.
        monitor: &["mce 0 2 0x9400000000000135 0 0x12345680 0"],
        output: &["self-test: bank 2, status 0x9400000000000135, address 0x12345680", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a real hardware error is reported with its details",
        cmdline: "test=hardware-error",
        // Bank 4: a valid error, not corrected, with an address, that damaged the CPU's state.
        monitor: &["mce 0 4 0xb600000000000135 0x5 0x12345680 0"],
        end: End::Failure,
        output: &[
            "PANIC: machine check (#MC)",
            "hardware error on CPU 0: bank 4, status 0xb600000000000135, address 0x12345680",
            "rip ",
        ],
        ..BOOT
    },
    Scenario {
        name: "a hardware error that every CPU notices gives a single report",
        cmdline: "test=hardware-error",
        cpu: HP_CPU,
        monitor: &["mce -b 2 4 0xb600000000000135 0x5 0x12345680 0"],
        end: End::Failure,
        output: &[
            "PANIC: machine check (#MC)",
            "hardware error on CPU 2: bank 4, status 0xb600000000000135, address 0x12345680",
            "rip ",
        ],
        ..BOOT
    },
    Scenario {
        name: "all CPUs work",
        cmdline: "test=cpus",
        output: &["CPUs: 4 working, in 4 cores", "self-test: 4 CPUs shared the work", ENDED_WELL],
        output_with_kvm: &["interrupts: x2apic"],
        ..BOOT
    },
    Scenario {
        name: "all CPUs work without x2APIC",
        cmdline: "test=cpus",
        cpu: "max,-x2apic",
        output: &["CPUs: 4 working", "self-test: 4 CPUs shared the work", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a single CPU works",
        cmdline: "test=cpus",
        cpus: "1",
        output: &["CPUs: 1 working", "self-test: 1 CPUs shared the work", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "eight CPUs work, two in each core",
        cmdline: "test=cpus",
        cpus: "8,cores=4,threads=2",
        output: &["CPUs: 8 working, in 4 cores", "self-test: 8 CPUs shared the work", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "the system starts and ends many times, with two CPUs in each core",
        cmdline: "test=program-restarts",
        cpus: "8,cores=4,threads=2",
        typed: &[("keyboard: ready", "reiniciar{ret}")],
        output: &[
            "self-test: the system has started and ended 10 times, and left nothing behind",
            ENDED_WELL,
        ],
        ..BOOT
    },
    Scenario {
        name: "a computer as big as the Lenovo works",
        cmdline: "test=cpus",
        cpus: "16,cores=8,threads=2",
        memory_mib: 24 << 10,
        output: &[
            "memory: 245",
            "CPUs: 16 working, in 8 cores",
            "self-test: 16 CPUs shared the work",
            ENDED_WELL,
        ],
        ..BOOT
    },
    // The APIC identifiers are 0, 1, 2, 4 and 5, and the last one has no CPU.
    Scenario {
        name: "only the CPUs that are there are started, whatever their numbers",
        cmdline: "test=cpus",
        cpus: "5,maxcpus=6,sockets=2,cores=3,threads=1",
        output: &["CPUs: 5 working", "self-test: 5 CPUs shared the work", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a CPU that does not start is left out",
        cmdline: "test=missing-cpu",
        output: &[
            "the CPU with identifier 200 did not start",
            "CPUs: 4 working",
            "self-test: 4 CPUs shared the work",
            ENDED_WELL,
        ],
        ..BOOT
    },
    Scenario {
        name: "threads start, wait for each other, sleep and end",
        cmdline: "test=threads",
        output: &[
            "self-test: 6000 threads started and ended",
            "self-test: two threads gave each other the turn 5000 times",
            "self-test: a thread wakes up in ",
            "self-test: nothing happened while everybody slept",
            "self-test: OutOfMemory after ",
            ENDED_WELL,
        ],
        ..BOOT
    },
    Scenario {
        name: "threads do the same on a single CPU",
        cmdline: "test=threads",
        cpus: "1",
        output: &["self-test: OutOfMemory after ", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "threads do the same without TSC-deadline and x2APIC",
        cmdline: "test=threads",
        cpu: "max,-tsc-deadline,-x2apic",
        output: &["interrupts: xapic", "timer: countdown", "self-test: OutOfMemory after ", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "threads do not notice when others take their place",
        cmdline: "test=interrupted-threads",
        output: &["self-test: the registers survived the other threads", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "each thread goes to the right kind of core",
        cmdline: "test=hybrid",
        output: &[
            "CPUs: 2 are of performance cores, and 2 of efficient ones",
            "self-test: each thread went to the right kind of core",
            ENDED_WELL,
        ],
        ..BOOT
    },
    Scenario {
        name: "the firmware keeps the thermal sensors of all CPUs, if it uses them",
        cmdline: "test=thermal-sensor",
        output: &["self-test: the firmware has the thermal sensors of 4 CPUs", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a CPU with another time is corrected, if it can be",
        cmdline: "test=slow-clock",
        output: &["CPUs: 4 working", "self-test: 4 CPUs shared the work", ENDED_WELL],
        output_with_kvm: &["self-test: the clock of CPU 2 was changed"],
        ..BOOT
    },
    Scenario {
        name: "a CPU with another time that cannot be corrected is left out",
        cmdline: "test=wrong-clock",
        output: &[
            "CPU 2 is not used: its clock is ",
            "CPUs: 3 working",
            "self-test: 3 CPUs shared the work",
            ENDED_WELL,
        ],
        ..BOOT
    },
    crash(
        "a crash on another CPU is reported",
        "test=crash-elsewhere",
        &["PANIC: panicked at", "requested on another CPU", "on CPU 2", "Take a photo of this screen"],
    ),
    crash(
        "a crash on a CPU that is starting is reported",
        "test=crash-while-starting",
        &["PANIC: panicked at", "requested while starting", "on CPU 2", "Take a photo of this screen"],
    ),
    crash(
        "the stack of another CPU has a guard page",
        "test=stack-overflow-while-starting",
        &["PANIC: kernel stack overflow at 0xffffd000", "vector 8", "on CPU 2"],
    ),
    crash(
        "the stack of a thread has a guard page",
        "test=thread-stack-overflow",
        &["PANIC: kernel stack overflow at 0xffffd800", "vector 8", "on CPU 2"],
    ),
    crash(
        "the emergency stacks of another CPU work",
        "test=nmi-elsewhere",
        &["PANIC: non-maskable interrupt (NMI)", "rsp 0000000000000000", "on CPU 2"],
    ),
    crash(
        "a crash stops the other CPUs, even in the middle of something",
        "test=crash-while-busy",
        &["PANIC: panicked at", "the other CPUs have stopped", "on CPU 0", "Take a photo of this screen"],
    ),
    crash(
        "if all CPUs crash at once, one of them tells it",
        "test=crash-everywhere",
        &["PANIC: panicked at", "all at once", "Take a photo of this screen"],
    ),
    crash(
        "waiting forever for a lock is reported",
        "test=deadlock",
        &["PANIC: panicked at kernel/src/selftest.rs", "a lock has been busy for too long"],
    ),
    Scenario {
        name: "a 1 ms timer counts right",
        cmdline: "test=timer",
        output: &["CPUs: 4; controllers for devices: 1", "self-test: the timer is right", ENDED_WELL],
        output_with_kvm: &["interrupts: x2apic", "timer: tsc-deadline"],
        ..BOOT
    },
    Scenario {
        name: "a 1 ms timer counts right without TSC-deadline",
        cmdline: "test=timer",
        cpu: "max,-tsc-deadline",
        output: &["timer: countdown", "self-test: the timer is right", ENDED_WELL],
        output_with_kvm: &["interrupts: x2apic"],
        ..BOOT
    },
    Scenario {
        name: "a 1 ms timer counts right without x2APIC",
        cmdline: "test=timer",
        cpu: "max,-x2apic",
        output: &["interrupts: xapic", "self-test: the timer is right", ENDED_WELL],
        output_with_kvm: &["timer: tsc-deadline"],
        ..BOOT
    },
    // As in a computer that runs too many virtual machines.
    Scenario {
        name: "a timer that is always late is not taken for a broken one",
        cmdline: "test=late-timer",
        output: &["self-test: a late timer is not a broken one", ENDED_WELL],
        ..BOOT
    },
    crash(
        "a timer that stops is reported",
        "test=dead-timer",
        &["KERNEL PANIC", "the timer of CPU 0 does not work"],
    ),
    Scenario {
        name: "interrupts do not disturb the code that they interrupt",
        cmdline: "test=interrupted-registers",
        output: &["self-test: the registers survived", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "interrupts can use the heap",
        cmdline: "test=interrupted-heap",
        output: &["interrupts used the heap", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "devices that the firmware left running are silenced",
        cmdline: "test=noisy-devices",
        output: &["unexpected interrupt 64", "interrupts from a device, and none after", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "an unexpected interrupt is reported and ignored",
        cmdline: "test=unexpected-interrupt",
        output: &["unexpected interrupt 64", "unexpected interrupt 254", ENDED_WELL],
        ..BOOT
    },
    Scenario {
        name: "a problem announced by the chipset is reported",
        cmdline: "test=external-nmi",
        monitor: &["nmi"],
        end: End::Failure,
        output: &["PANIC: non-maskable interrupt (NMI)"],
        ..BOOT
    },
    Scenario {
        name: "a machine that does not go on can say what it was doing",
        cmdline: "test=external-nmi",
        monitor: &qemu::ASK_THE_KERNEL,
        end: End::Failure,
        output: &[
            "PANIC: non-maskable interrupt (NMI)",
            "\nCPU 0, asked to forget ",
            "\n  its timer says ",
            "\n  without an alarm",
            "\nCPU 3, asked to forget ",
        ],
        ..BOOT
    },
    Scenario {
        name: "a damaged kernel is refused",
        kernel: Kernel::Truncated,
        end: End::TextSeen,
        output: &["KERNEL.ELF is not a valid kernel: Truncated"],
        ..BOOT
    },
    Scenario {
        name: "a missing kernel is explained",
        kernel: Kernel::Missing,
        end: End::TextSeen,
        output: &["KERNEL.ELF is missing"],
        ..BOOT
    },
    Scenario {
        name: "a damaged first program is explained",
        program: FirstProgram::Truncated,
        end: End::Failure,
        output: &["INIT.ELF cannot run: it is not a valid program: Truncated"],
        ..BOOT
    },
    Scenario {
        name: "a missing first program is explained",
        program: FirstProgram::Missing,
        end: End::TextSeen,
        output: &["INIT.ELF is missing"],
        ..BOOT
    },
    Scenario {
        name: "damaged programs are explained, and the report is saved like that of a crash",
        cmdline: "crash-delay=1",
        others: Others::Truncated,
        restarts: true,
        end: End::TextSeen,
        output: &[
            "report is in \\ALISIO\\CRASH01.TXT",
            "init: the other programs cannot start: the file with the programs is damaged",
            "ALISIO CANNOT GO ON: its first program ended with code 1",
            "The computer restarts in 1 s",
        ],
        new_files: &[(
            "/ALISIO/CRASH01.TXT",
            &["Alisio kernel", "ALISIO CANNOT GO ON: its first program ended with code 1"],
        )],
        ..BOOT
    },
    Scenario {
        name: "missing programs are explained",
        others: Others::Missing,
        end: End::TextSeen,
        output: &["PROGRAMS.BIN is missing"],
        ..BOOT
    },
    Scenario {
        name: "programs are told what they do wrong, with the kernel hidden",
        cmdline: "test=program-calls protection=all",
        output: &[
            "protection: hidden kernel, cleared buffers",
            "\na line KERNEL PANIC: that looks  [like two",
            "\nboth halves",
            "self-test: every wrong call got its answer",
            ENDED_WELL,
        ],
        output_when_emulated: &["cleared buffers, ibrs at every entry, barrier between programs"],
        ..PROGRAM
    },
    Scenario {
        name: "without permission, nobody writes in the log",
        kernel: Kernel::Release,
        end: End::TextSeen,
        output: &[
            ENDED_WELL,
            "probe: hello from the test program, which without permission gets Err(Error(4))",
        ],
        ..PROGRAM
    },
    Scenario {
        name: "programs are told what they do wrong, with the kernel in sight",
        cmdline: "test=program-calls protection=none",
        output: &["protection: none", "self-test: every wrong call got its answer", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "programs do not notice each other nor the kernel, when it is hidden",
        cmdline: "test=program-registers protection=all",
        output: PROGRAMS_APART,
        ..PROGRAM
    },
    Scenario {
        name: "programs do not notice each other nor the kernel, when it is in sight",
        cmdline: "test=program-registers protection=none",
        output: PROGRAMS_APART,
        ..PROGRAM
    },
    Scenario {
        name: "programs do not notice each other on a single CPU",
        cmdline: "test=program-registers",
        cpus: "1",
        output: PROGRAMS_APART,
        ..PROGRAM
    },
    Scenario {
        name: "what a program does wrong ends only the program, with the kernel hidden",
        cmdline: "test=program-faults protection=all",
        output: &["self-test: every fault ended the program, and nothing else", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "what a program does wrong ends only the program, with the kernel in sight",
        cmdline: "test=program-faults protection=none",
        output: &["self-test: every fault ended the program, and nothing else", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "the kernel cannot read the memory of a program by mistake",
        cmdline: "test=program-smap protection=none",
        end: End::Failure,
        output: &["PANIC: read of protected memory at 0x7f8000"],
        ..PROGRAM
    },
    Scenario {
        name: "the kernel cannot run the code of a program",
        cmdline: "test=program-smep protection=none",
        end: End::Failure,
        output: &["PANIC: execution of non-executable memory at 0x7f8000"],
        ..PROGRAM
    },
    Scenario {
        name: "a CPU that is too old for programs is explained",
        cpu: "max,-fsgsbase",
        end: End::Failure,
        output: &["PANIC: panicked at", "this CPU is too old to run programs: it lacks fsgsbase"],
        ..BOOT
    },
    Scenario { name: "programs run on CPUs without AVX", cpu: "max,-avx,-avx2", ..BOOT },
    Scenario {
        name: "in CPUs with Meltdown, the kernel is not in the tables of programs",
        cmdline: "test=program-reach",
        // With KVM, the guest is told which flaws the real CPU does not have. This one does
        // not say, so it could have them all.
        cpu: "max,-arch-capabilities",
        output: &[
            " meltdown ",
            "protection: hidden kernel, cleared buffers",
            "self-test: a program with ",
            ENDED_WELL,
        ],
        ..PROGRAM
    },
    Scenario {
        name: "programs give back their memory, and there may not be enough",
        cmdline: "test=program-memory",
        output: &["self-test: a program needs ", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "objects only do what a handle allows, with the kernel hidden",
        cmdline: "test=program-objects protection=all",
        output: OBJECTS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "objects only do what a handle allows, with the kernel in sight",
        cmdline: "test=program-objects protection=none",
        output: OBJECTS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "calls with random numbers do nothing wrong, with the kernel hidden",
        cmdline: "test=program-random protection=all",
        output: &["self-test: calls without any sense did nothing wrong", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "calls with random numbers do nothing wrong, with the kernel in sight",
        cmdline: "test=program-random protection=none",
        output: &["self-test: calls without any sense did nothing wrong", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "memory that was removed cannot be used from any CPU, with the kernel hidden",
        cmdline: "test=program-remove protection=all",
        output: &["self-test: nobody could use the memory that was removed", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "memory that was removed cannot be used from any CPU, with the kernel in sight",
        cmdline: "test=program-remove protection=none",
        output: &["self-test: nobody could use the memory that was removed", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "programs with several threads can be ended at any moment, with the kernel hidden",
        cmdline: "test=program-storm protection=all",
        output: &["self-test: programs could be ended at any moment", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "programs with several threads can be ended at any moment, with the kernel in sight",
        cmdline: "test=program-storm protection=none",
        output: &["self-test: programs could be ended at any moment", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "whoever waits is told, and nobody else, with the kernel hidden",
        cmdline: "test=program-waits protection=all",
        output: WAITS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "whoever waits is told, and nobody else, with the kernel in sight",
        cmdline: "test=program-waits protection=none",
        cpus: "1",
        output: WAITS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "messages arrive once, whole and in order, with the kernel hidden",
        cmdline: "test=program-messages protection=all",
        output: MESSAGES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "messages arrive once, whole and in order, with the kernel in sight",
        cmdline: "test=program-messages protection=none",
        cpus: "1",
        output: MESSAGES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "a program can run those of another system, with the kernel hidden",
        cmdline: "test=program-guests protection=all",
        output: GUESTS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "a program can run those of another system, with the kernel in sight",
        cmdline: "test=program-guests protection=none",
        output: GUESTS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "each copy of a space only has what it should, with the kernel hidden",
        cmdline: "test=program-clones protection=all",
        output: CLONES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "each copy of a space only has what it should, with the kernel in sight",
        cmdline: "test=program-clones protection=none",
        output: CLONES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "groups have limits and leave nothing behind, with the kernel hidden",
        cmdline: "test=program-groups protection=all",
        output: GROUPS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "groups have limits and leave nothing behind, with the kernel in sight",
        cmdline: "test=program-groups protection=none",
        output: GROUPS_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "nobody is forgotten when many threads wait, with the kernel hidden",
        cmdline: "test=program-load protection=all",
        output: LOAD_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "nobody is forgotten when many threads wait, with the kernel in sight",
        cmdline: "test=program-load protection=none",
        output: LOAD_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "nobody is forgotten when many threads wait, with one CPU",
        cmdline: "test=program-load",
        cpus: "1",
        output: LOAD_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "programs that fail are noticed and replaced, with the kernel hidden",
        cmdline: "test=program-failures protection=all",
        output: FAILURES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "programs that fail are noticed and replaced, with the kernel in sight",
        cmdline: "test=program-failures protection=none",
        output: FAILURES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "programs that fail are noticed and replaced, with one CPU",
        cmdline: "test=program-failures",
        cpus: "1",
        output: FAILURES_DONE,
        ..PROGRAM
    },
    Scenario {
        name: "services that fail are replaced and those that lie are ignored, with the kernel hidden",
        cmdline: "test=program-services protection=all",
        ..SERVICES
    },
    Scenario {
        name: "services that fail are replaced and those that lie are ignored, with the kernel in sight",
        cmdline: "test=program-services protection=none",
        ..SERVICES
    },
    Scenario {
        name: "services that fail are replaced and those that lie are ignored, with one CPU",
        cpus: "1",
        ..SERVICES
    },
    Scenario { name: "a program starts others with a part of what it has", ..FAMILY },
    Scenario {
        name: "a program starts others with a part of what it has, with one CPU",
        cpus: "1",
        ..FAMILY
    },
    Scenario { name: "a program asks init what is running, and ends it", ..REQUESTS },
    Scenario {
        name: "a program asks init what is running, and ends it, with one CPU",
        cpus: "1",
        ..REQUESTS
    },
    TYPING,
    Scenario { name: "a program finds devices, and init looks for their drivers", ..FINDERS },
    Scenario {
        name: "a program finds devices, and init looks for their drivers, with one CPU",
        cpus: "1",
        ..FINDERS
    },
    Scenario { name: "somebody types and programs read it, with one CPU", cpus: "1", ..TYPING },
    CONSOLE_THAT_FAILS,
    Scenario {
        name: "a console and a keyboard that fail are replaced, with one CPU",
        cpus: "1",
        ..CONSOLE_THAT_FAILS
    },
    Scenario {
        name: "drivers have what is of their device and nothing else, with the kernel hidden",
        cmdline: "test=program-devices protection=all",
        ..DRIVERS
    },
    Scenario {
        name: "drivers have what is of their device and nothing else, with the kernel in sight",
        cmdline: "test=program-devices protection=none",
        iommu: None,
        output: &[
            NO_IOMMU,
            "self-test: no device wrote anything after its driver ended",
            "self-test: each of 10 interrupts was for whoever waited for it",
            "failed: read of unmapped memory at 0x510000000",
            "self-test: a driver can look at the table of its interrupts: false",
            "self-test: every driver had its device, and nothing else",
            "self-test: drivers left nothing behind, after ",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "drivers have what is of their device and nothing else, with one CPU",
        cmdline: "test=program-devices",
        cpus: "1",
        ..DRIVERS
    },
    Scenario {
        name: "a driver that fails is replaced and the others do not notice, with the kernel hidden",
        cmdline: "test=program-device-services-with-mistakes protection=all",
        output: WRONG_DRIVERS_REPLACED,
        ..DRIVERS
    },
    Scenario {
        name: "a driver that fails is replaced and the others do not notice, with the kernel in sight",
        cmdline: "test=program-device-services protection=none",
        iommu: None,
        output: DRIVERS_REPLACED,
        ..DRIVERS
    },
    Scenario {
        name: "a driver that fails is replaced and the others do not notice, with one CPU",
        cmdline: "test=program-device-services-with-mistakes",
        cpus: "1",
        output: WRONG_DRIVERS_REPLACED,
        ..DRIVERS
    },
    Scenario {
        name: "a device that uses the memory of others is stopped, and its driver ends",
        cmdline: "test=program-device-mistakes",
        output: MISTAKES,
        output_with_kvm: &["interrupts: x2apic"],
        ..DRIVERS
    },
    Scenario {
        name: "a device that uses the memory of others is stopped, with one CPU and an IOMMU that remembers",
        cmdline: "test=program-device-mistakes",
        cpus: "1",
        iommu: Some("intel-iommu,caching-mode=on"),
        output: MISTAKES,
        ..DRIVERS
    },
    Scenario {
        name: "a device that uses the memory of others is stopped, with more addresses",
        cmdline: "test=program-device-mistakes",
        iommu: Some("intel-iommu,aw-bits=48"),
        output: MISTAKES,
        ..DRIVERS
    },
    Scenario {
        name: "drivers have what is of their device, with an IOMMU that does not check interrupts",
        cmdline: "test=program-devices",
        iommu: Some("intel-iommu,intremap=off"),
        output: &[
            "IOMMU: each device only sees what it is lent, and can send any interrupt",
            "interrupts: xapic",
            "self-test: a driver can look at the table of its interrupts: false",
            "self-test: every driver had its device, and nothing else",
            "self-test: drivers left nothing behind, after ",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "an IOMMU that lacks something is not used",
        cmdline: "test=program-devices",
        iommu: Some("intel-iommu,pt=off"),
        output: &[
            NO_IOMMU,
            "self-test: every driver had its device, and nothing else",
            "self-test: drivers left nothing behind, after ",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "the IOMMU is not used if the user does not want it",
        cmdline: "test=program-devices iommu=off",
        output: &[
            "IOMMU: none, so a mistake in a driver can damage any memory (iommu=off)",
            "self-test: every driver had its device, and nothing else",
            "self-test: drivers left nothing behind, after ",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "a device reaches the memory that the firmware says that it needs, unless it is of the kernel",
        cmdline: "test=program-device-with-needs",
        output: &[
            IOMMU,
            "IOMMU: 00:03.0 does not get 2000000..2100000, which the firmware says that it needs",
            "self-test: the device reached what it always needs",
            "self-test: nothing that a device needed was blocked",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "programs can drive the screen and the keyboard, with an IOMMU that checks interrupts",
        ..SCREEN_AND_KEYBOARD
    },
    Scenario {
        name: "a crash is shown even if a program has the screen",
        cmdline: "test=program-device-screen-in-a-crash crash-delay=5",
        monitor: &["nmi"],
        restarts: true,
        codes: true,
        end: End::TextSeen,
        output: &["report is in \\ALISIO\\CRASH01.TXT"],
        new_files: &[("/ALISIO/CRASH01.TXT", &["non-maskable interrupt"])],
        typed: &[],
        seen: &["KERNEL PANIC", "Take a photo of this screen"],
        ..SCREEN_AND_KEYBOARD
    },
    Scenario {
        name: "programs can drive the screen and the keyboard, without an IOMMU",
        iommu: None,
        cpus: "1",
        ..SCREEN_AND_KEYBOARD
    },
    Scenario {
        name: "a device that the IOMMU cannot tell from others has no driver",
        cmdline: "test=program-device-behind-an-old-bridge",
        devices: &["pcie-pci-bridge,id=old", "edu,bus=old,addr=3"],
        output: &[
            IOMMU,
            "  01:03.0 1234:11e8 00ff00",
            "01:03.0 1234:11e8 00ff00 cannot have a driver: the IOMMU cannot tell it from others",
            "self-test: nobody can drive a device that others can imitate",
            "self-test: drivers left nothing behind",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "a device that does not stop when its driver fails is contained",
        cmdline: "test=program-device-that-is-contained",
        output: &[
            IOMMU,
            " 1234:11e8 00ff00 does not stop, but it cannot use any memory: nobody can drive it any more",
            "self-test: the device that did not stop wrote nothing else",
            ENDED_WELL,
        ],
        ..DRIVERS
    },
    Scenario {
        name: "a device that does not stop when its driver fails stops the computer if nothing contains it",
        cmdline: "test=program-device-that-does-not-stop",
        iommu: None,
        end: End::Failure,
        output: &[
            "failed: null pointer: write to unmapped memory",
            "KERNEL PANIC: panicked at ",
            " 1234:11e8 00ff00 does not stop, and it could damage any memory",
        ],
        ..DRIVERS
    },
    Scenario {
        name: "services that wait to start again do not delay the end, and no line of the log is lost",
        cmdline: "test=program-absent-services",
        output: &[
            "patient: self-test: message 3 of 9",
            "patient: self-test: message 4 of 9",
            "patient: self-test: message 7 of 9",
            "patient: self-test: message 9 of 9",
            "console: self-test: the console could follow the log, in ",
            "console: self-test: who comes late to the log gets all of it at once",
            "probe: middle failed with exception 14, so it starts again in 10.0 s",
            "probe: broken failed with exception 14, so it starts again in 10.0 s",
            "probe: self-test: nothing was left of the services",
            "self-test: services left nothing behind",
            ENDED_WELL,
        ],
        ..PROGRAM
    },
    Scenario {
        name: "what the first program says is on the screen although nobody else says anything",
        cmdline: "test=program-quiet-services",
        output: &[
            "probe: quiet ended with code 3",
            "console: self-test: what only one says is there without waiting for others",
            "probe: self-test: nothing was left of the services",
            "self-test: services left nothing behind",
            ENDED_WELL,
        ],
        ..PROGRAM
    },
    Scenario {
        name: "a service that does not look at its doors is replaced",
        cmdline: "test=program-deaf-service",
        output: &[
            "probe: deaf was ended by another program, so it starts again",
            "probe: b12 failed with exception 14, and it will not start again",
            "probe: self-test: nothing was left of the services",
            "self-test: services left nothing behind",
            ENDED_WELL,
        ],
        never: &[],
        ..PROGRAM
    },
    // With one CPU it does not depend on how fast each one of this computer is.
    Scenario {
        name: "whoever makes something important wait is important too",
        cmdline: "test=program-loans",
        cpus: "1",
        output: &[
            "probe: self-test: somebody asked, ",
            "probe: self-test: it has the mutex, ",
            "probe: self-test: whoever makes others wait has what it needs",
            ENDED_WELL,
        ],
        ..PROGRAM
    },
    Scenario {
        name: "several threads can change the memory of a program at once",
        cmdline: "test=program-space",
        output: &["self-test: the tables are always what the kernel believes", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "programs that take all the memory leave some for the kernel",
        cmdline: "test=program-hoard",
        output: &["self-test: a program has ", "pages were left for the kernel", ENDED_WELL],
        ..PROGRAM
    },
    Scenario {
        name: "an NMI is reported while a program runs",
        cmdline: "test=program-interrupted protection=all",
        cpus: "1",
        monitor: &["nmi"],
        end: End::Failure,
        output: &["PANIC: non-maskable interrupt (NMI), while a program was running", "on CPU 0"],
        ..PROGRAM
    },
    Scenario {
        name: "a hardware error is reported while a program runs",
        cmdline: "test=program-interrupted protection=none",
        cpus: "1",
        monitor: &["mce 0 4 0xb600000000000135 0x5 0x12345680 0"],
        end: End::Failure,
        output: &[
            "PANIC: machine check (#MC), while a program was running",
            "hardware error on CPU 0: bank 4, status 0xb600000000000135, address 0x12345680",
        ],
        ..PROGRAM
    },
];

const PROGRAMS_APART: &[&str] = &[
    "self-test: no program noticed the others nor the kernel",
    "self-test: the kernel never uses the stack of a program",
    ENDED_WELL,
];

const OBJECTS_DONE: &[&str] = &[
    "self-test: objects only do what they are asked for by whoever can",
    " failed: write to unmapped memory at 0x50000000",
    "self-test: the memory of all the objects came back",
    ENDED_WELL,
];

/// Why a scenario has not passed.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// KVM did not go on with the machine, so nothing is known about the system.
    OfHost(String),
    Real(String),
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Self::Real(why)
    }
}

/// Runs a scenario, and again if KVM failed under it. Any other failure counts at once. Calls `tell` before it
/// starts again.
fn on_a_working_host(
    mut run: impl FnMut() -> Result<(), Failure>,
    mut tell: impl FnMut(&str),
) -> Result<(), String> {
    /// On the computers where it happens, one of these tests failed in a third of its runs.
    const TIMES: usize = 3;
    for _ in 1..TIMES {
        match run() {
            Ok(()) => return Ok(()),
            Err(Failure::Real(why)) => return Err(why),
            Err(Failure::OfHost(why)) => tell(&why),
        }
    }
    run().map_err(|failure| match failure {
        Failure::OfHost(why) => {
            format!("KVM has failed {TIMES} times, and never ran it until the end\n{why}")
        }
        Failure::Real(why) => why,
    })
}

/// Runs the scenarios whose name contains `filter`.
pub fn run_all(filter: &str) -> Result<(), String> {
    let scenarios: Vec<_> = SCENARIOS.iter().filter(|s| s.name.contains(filter)).collect();
    println!("== QEMU scenarios ({})", qemu::accelerator());
    let release = build::artifacts(false)?;
    let artifacts = build::artifacts(true)?;
    check_no_test_code(&release)?;
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let times_again = AtomicUsize::new(0);
    // Each machine keeps about one CPU busy.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(scenario) = scenarios.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let start = Instant::now();
                    let result = on_a_working_host(
                        || run(scenario, &artifacts, &release),
                        |why| {
                            times_again.fetch_add(1, Ordering::Relaxed);
                            println!("again {}: KVM failed\n{why}", scenario.name);
                        },
                    );
                    let mark = if result.is_ok() { "ok  " } else { "FAIL" };
                    println!("{mark}  {} ({:.1} s)", scenario.name, start.elapsed().as_secs_f32());
                    if let Err(e) = result {
                        failures.lock().unwrap().push(format!("--- {}\n{e}", scenario.name));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    println!("{} of {} scenarios passed", scenarios.len() - failures.len(), scenarios.len());
    if let times @ 1.. = times_again.into_inner() {
        println!("KVM failed {times} times, and what it was running had to start again: see above");
    }
    if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
}

/// Comes before what QEMU said about a machine, after what the machine did.
const FROM_QEMU: &str = "== QEMU:\n";

/// The keyboard only remembers a few keys that nobody has read yet.
fn press(key: &str) -> String {
    const MILLISECONDS: u32 = 40;
    if key.contains(' ') { key.into() } else { format!("sendkey {key} {MILLISECONDS}") }
}

/// The commands of QEMU for that, with the text that each list waits for.
fn commands_of(typed: Typed) -> Result<Vec<(&'static str, Vec<String>)>, String> {
    typed
        .iter()
        .map(|(when, text)| Ok((*when, keyboard::keys(text)?.iter().map(|key| press(key)).collect())))
        .collect()
}

/// If this fails, the kernel waits for nothing or there is no picture: it will be noticed.
fn give(monitor: &MonitorSocket, commands: &[String]) {
    // The message comes before whoever asks has finished writing it, also on the screen.
    std::thread::sleep(Duration::from_millis(300));
    _ = monitor.connect().map(|mut m| commands.iter().try_for_each(|command| m.run(command)));
}

/// What to do each time that some text appears.
type Call<'a> = (&'static str, Box<dyn Fn() + 'a>);

fn typists(typed: Typed, monitor: &MonitorSocket) -> Result<Vec<Call<'_>>, String> {
    let all = commands_of(typed)?.into_iter();
    Ok(all
        .map(|(when, commands)| (when, Box::new(move || give(monitor, &commands)) as Box<dyn Fn()>))
        .collect())
}

fn calls_of<'a>(typists: &'a [Call]) -> Vec<(&'a str, &'a dyn Fn())> {
    typists.iter().map(|(when, typist)| (*when, &**typist as &dyn Fn())).collect()
}

fn run(scenario: &Scenario, artifacts: &Artifacts, release: &Artifacts) -> Result<(), Failure> {
    // QEMU gives a meaning to commas in file names.
    let id = scenario.name.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let dir = build::output_dir()?;
    let (disk, variables) = (dir.join(format!("{id}.img")), dir.join(format!("{id}.vars")));
    let kernel = match scenario.kernel {
        Kernel::Intact => Some(&artifacts.kernel[..]),
        Kernel::Release => Some(&release.kernel[..]),
        Kernel::Truncated => Some(&artifacts.kernel[..artifacts.kernel.len() / 2]),
        Kernel::Missing => None,
    };
    let program = match scenario.program {
        FirstProgram::Init => Some(&artifacts.init[..]),
        FirstProgram::Probe => Some(&artifacts.probe[..]),
        FirstProgram::Truncated => Some(&artifacts.init[..100]),
        FirstProgram::Missing => None,
    };
    let all = match scenario.program {
        FirstProgram::Probe => artifacts.others_for_probe(),
        _ => artifacts.others(),
    };
    let others = match scenario.others {
        Others::Intact => Some(all),
        Others::Truncated => Some(all[..100].to_vec()),
        Others::Missing => None,
        // It waits for somebody to tell it something, and says so.
        Others::EndlessMeasure => Some(artifacts.others_with(Some(&artifacts.adder))),
        // It does not get what it needs.
        Others::BrokenMeasure => Some(artifacts.others_with(Some(&artifacts.log))),
        Others::NoMeasure => Some(artifacts.others_with(None)),
    };
    let others = others.as_deref();
    let write = |disk: &Path, identity| {
        write_image(disk, identity, &artifacts.loader, kernel, [program, others], scenario.cmdline)
    };
    write(&disk, image::IDENTITY)?;
    if scenario.drive == Drive::LargerUsb {
        // As after copying the image to a real one, which keeps what it had behind.
        image::enlarge(&disk)?;
    }
    let before = std::fs::read(&disk).map_err(|e| e.to_string())?;
    // The worst temptation: an internal disk that looks just like the USB drive.
    let decoy = scenario.restarts.then(|| dir.join(format!("{id}.decoy.img")));
    if let Some(decoy) = &decoy {
        std::fs::copy(&disk, decoy).map_err(|e| e.to_string())?;
    }
    let mut sticks = Vec::new();
    for (number, stick) in (1..).zip(scenario.sticks) {
        let path = dir.join(format!("{id}.stick{number}.img"));
        write(&path, if matches!(stick, Stick::Twin) { image::IDENTITY } else { image::IDENTITY + number })?;
        let before = std::fs::read(&path).map_err(|e| e.to_string())?;
        sticks.push((path, before));
    }
    let stick_paths: Vec<_> = sticks.iter().map(|(path, _)| path.clone()).collect();
    let hardware = Hardware {
        cpu: scenario.cpu,
        cpus: scenario.cpus,
        memory_mib: scenario.memory_mib,
        display: scenario.display,
        drive: scenario.drive,
        iommu: scenario.iommu,
        devices: scenario.devices,
        has_keyboard: scenario.has_keyboard,
        other_disk: decoy.as_deref(),
        sticks: &stick_paths,
        restarts: scenario.restarts,
    };
    let machine = qemu::machine(&disk, &variables, &hardware)?;
    let picture = dir.join(format!("{id}.ppm"));
    let _ = std::fs::remove_file(&picture); // from an earlier run
    let Ended { end, output, complaints } = if scenario.on_screen {
        let Scenario { output, never, typed, .. } = scenario;
        qemu::watch_screen(machine, &picture, output, never, &commands_of(typed)?, TIME_LIMIT)
    } else {
        let stop_after = match scenario.end {
            End::TextSeen if scenario.stop_after.is_empty() => &scenario.output[..1],
            _ => scenario.stop_after,
        };
        let monitor = MonitorSocket::new();
        let machine = qemu::with_serial(machine, &monitor);
        let machine = if scenario.restarts { machine } else { qemu::with_verdict(machine) };
        let run = |commands: &[String]| give(&monitor, commands);
        let take_picture = format!("screendump {}", picture.display());
        let look = || run(slice::from_ref(&take_picture));
        let look_and_tell = || {
            // What it asks for can take longer to be there. This is less than what the program waits.
            const TIMES: usize = 8;
            _ = (0..TIMES).find(|_| {
                look();
                check_picture(&picture, scenario.seen).is_ok()
            });
            run(&[press("esc")]);
        };
        let commands: Vec<_> = scenario.monitor.iter().copied().map(String::from).collect();
        let run_command = || run(&commands);
        let (typists, steps) = (typists(scenario.typed, &monitor)?, typists(scenario.steps, &monitor)?);
        let mut calls = calls_of(&typists);
        calls.extend([
            (MONITOR_REQUEST, &run_command as &dyn Fn()),
            (LAST_MESSAGE, &look),
            (PICTURE_REQUEST, &look_and_tell),
        ]);
        let steps = &calls_of(&steps);
        let ask_why = || match monitor.connect().map(|mut monitor| monitor.ask_why()) {
            Some(Ok(why)) => why,
            Some(Err(error)) => format!("QEMU does not answer: {error}"),
            None => "QEMU does not listen".into(),
        };
        let watch = Watch {
            stop_after,
            press_key_at: Some(KEY_REQUEST),
            calls: &calls,
            steps,
            echo: false,
            ask_why: Some(&ask_why),
        };
        let mut ended = qemu::supervise(machine, watch, TIME_LIMIT);
        if ended.end == End::TimedOut {
            ended.output = names::put(&ended.output, kernel.unwrap_or(&[]));
        }
        ended
    };
    // To look at what happened when all went well too.
    let all = format!("{output}\n{FROM_QEMU}{complaints}");
    std::fs::write(dir.join(format!("{id}.txt")), all).map_err(|e| e.to_string())?;
    let is_for_logs = matches!(scenario.program, FirstProgram::Init)
        && !matches!(scenario.drive, Drive::Internal | Drive::WriteProtectedUsb);
    let changes = Changes {
        added: scenario.new_files,
        logs: scenario.logs.filter(|_| is_for_logs),
        output: (!scenario.on_screen).then_some(&output),
    };
    let mut disks = image::check_changes(&disk, &before, &changes);
    if let Some(decoy) = &decoy {
        disks = disks.and(
            image::check_changes(decoy, &before, &Changes::default())
                .map_err(|e| format!("internal disk: {e}")),
        );
        let _ = std::fs::remove_file(decoy);
    }
    for (path, before) in &sticks {
        let result = image::check_changes(path, before, &Changes::default());
        disks = disks.and(result.map_err(|e| format!("{}: {e}", path.display())));
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(&disk);
    let _ = std::fs::remove_file(&variables);

    let with_this_cpu = match qemu::accelerator() {
        "kvm" => scenario.output_with_kvm,
        _ => scenario.output_when_emulated,
    };
    let expected = scenario.output.iter().chain(with_this_cpu);
    let missing: Vec<_> = expected.filter(|text| !output.contains(**text)).collect();
    let wrong = scenario.never.iter().find(|text| output.contains(**text));
    // Several CPUs may crash at once, but only one tells it.
    let too_many_reports = !scenario.restarts && output.matches("KERNEL PANIC").count() > 1;
    let mixed = output.lines().find(|line| is_mixed(line));
    let codes = if scenario.codes { check_codes(&picture, &output) } else { Ok(()) };
    let seen = check_picture(&picture, scenario.seen);
    if end == scenario.end
        && missing.is_empty()
        && wrong.is_none()
        && !too_many_reports
        && mixed.is_none()
        && disks.is_ok()
        && codes.is_ok()
        && seen.is_ok()
    {
        return Ok(());
    }
    let fail = if end == End::HostFailed { Failure::OfHost } else { Failure::Real };
    Err(fail(format!(
        "ended with {end:?}, expected {:?}; missing output: {missing:?}; \
         wrong output: {wrong:?}; too many reports: {too_many_reports}; mixed messages: {mixed:?}; disks: {disks:?}; \
         codes: {codes:?}; screen: {seen:?}\n{}\n{FROM_QEMU}{}",
        scenario.end,
        shorten(output.trim()),
        shorten(complaints.trim())
    )))
}

fn check_picture(picture: &Path, expected: &[&str]) -> Result<(), String> {
    if expected.is_empty() {
        return Ok(());
    }
    let file = std::fs::read(picture).map_err(|e| format!("no picture: {e}"))?;
    let text = screen::read(&Picture::parse(&file).ok_or("the picture is not whole")?);
    let missing: Vec<_> = expected.iter().filter(|part| !text.contains(**part)).collect();
    if missing.is_empty() { Ok(()) } else { Err(format!("{missing:?} is not there:\n{text}")) }
}

/// The codes in a picture must have the same as the serial port, from the first message of the kernel to
/// the one that says that they are there.
fn check_codes(picture: &Path, output: &str) -> Result<(), String> {
    let file = std::fs::read(picture).map_err(|e| format!("no picture: {e}"))?;
    let log = codes::read(&Picture::parse(&file).ok_or("the picture is not whole")?)?;
    let output = output.replace("\r\n", "\n");
    let start = output.find("Alisio kernel").ok_or("the kernel did not start")?;
    match output[start..].strip_prefix(&log) {
        Some(rest) if rest.starts_with("The codes below have the whole log") => Ok(()),
        _ => Err(format!("they have something else:\n{log}")),
    }
}

/// Only the beginning and the end, if it is very long.
fn shorten(output: &str) -> String {
    const LINES: usize = 2000;
    let lines: Vec<_> = output.lines().collect();
    match lines.len().checked_sub(2 * LINES) {
        Some(left_out @ 1..) => {
            let (start, end) = (&lines[..LINES], &lines[lines.len() - LINES..]);
            format!("{}\n[{left_out} lines more]\n{}", start.join("\n"), end.join("\n"))
        }
        _ => output.into(),
    }
}

/// Whether a line of those that all the CPUs write at once has something else in it.
fn is_mixed(line: &str) -> bool {
    const START: &str = "self-test: line ";
    const END: &str = " clock ticks.";
    let is_whole = line.starts_with(START) && line.ends_with(END);
    line.contains(START) && !(is_whole && line.matches(START).count() == 1)
}

/// Self-tests and the exit device must never reach a real laptop (docs/adr/0004).
fn check_no_test_code(release: &Artifacts) -> Result<(), String> {
    let marker = b"self-test";
    for (name, file) in
        [("kernel", &release.kernel), ("first program", &release.init), ("others", &release.others())]
    {
        if file.windows(marker.len()).any(|w| w == marker) {
            return Err(format!("test code in the release: {name}"));
        }
    }
    Ok(())
}

fn write_image(
    disk: &Path,
    identity: u16,
    loader: &[u8],
    kernel: Option<&[u8]>,
    [program, others]: [Option<&[u8]>; 2],
    cmdline: &str,
) -> Result<(), String> {
    let mut files = vec![("/EFI/BOOT/BOOTX64.EFI", loader), ("/ALISIO/CMDLINE.TXT", cmdline.as_bytes())];
    files.extend(kernel.map(|k| ("/ALISIO/KERNEL.ELF", k)));
    files.extend(program.map(|p| ("/ALISIO/INIT.ELF", p)));
    files.extend(others.map(|o| ("/ALISIO/PROGRAMS.BIN", o)));
    image::write(disk, identity, &files)
}

pub fn run_interactive(cmdline: &str) -> Result<(), String> {
    let artifacts = build::artifacts(true)?;
    let dir = build::output_dir()?;
    let disk = dir.join("run.img");
    let (program, others) = match cmdline.contains("test=program-") {
        true => (&artifacts.probe, artifacts.others_for_probe()),
        false => (&artifacts.init, artifacts.others()),
    };
    let programs = [Some(&program[..]), Some(&others[..])];
    write_image(&disk, image::IDENTITY, &artifacts.loader, Some(&artifacts.kernel), programs, cmdline)?;
    let hardware = Hardware {
        cpu: BOOT.cpu,
        cpus: BOOT.cpus,
        memory_mib: 2048,
        display: Display::Default,
        drive: Drive::Usb,
        iommu: BOOT.iommu,
        devices: if cmdline.contains("test=program-device") { FOR_DRIVERS } else { &[] },
        has_keyboard: BOOT.has_keyboard,
        other_disk: None,
        sticks: &[],
        restarts: false,
    };
    let machine = qemu::machine(&disk, &dir.join("run.vars"), &hardware)?;
    let monitor = MonitorSocket::new();
    let machine = qemu::with_verdict(qemu::with_serial(machine, &monitor));
    let typists = typists(BOOT.typed, &monitor)?;
    let calls = calls_of(&typists);
    let watch = Watch { echo: true, calls: &calls, ..Watch::default() };
    let end = qemu::supervise(machine, watch, TIME_LIMIT).end;
    println!("\n== machine ended: {end:?} ({})", qemu::accelerator());
    if end == End::Success { Ok(()) } else { Err("the kernel did not report success".into()) }
}

/// The command line of what is published: each test on a laptop has to give its log back.
const PUBLISHED_CMDLINE: &str = "report=always";

/// Image for the laptops, without test code: see docs/pruebas.
pub fn write_release_image() -> Result<(), String> {
    println!("{}", release_image("alisio.img")?.display());
    Ok(())
}

/// The same, with another name.
pub fn release_image(name: &str) -> Result<PathBuf, String> {
    let artifacts = build::artifacts(false)?;
    check_no_test_code(&artifacts)?;
    let disk = build::output_dir()?.join(name);
    let programs = [Some(&artifacts.init[..]), Some(&artifacts.others())];
    write_image(
        &disk,
        image::IDENTITY,
        &artifacts.loader,
        Some(&artifacts.kernel),
        programs,
        PUBLISHED_CMDLINE,
    )?;
    Ok(disk)
}

/// Boots several times what the laptops get, with nothing else going on, and gives what each one
/// wrote.
pub fn boot_release(times: usize) -> Result<Vec<String>, String> {
    let disk = release_image("measure.img")?;
    let variables = disk.with_extension("vars");
    // More than there are here would wait for each other.
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4).to_string();
    let hardware = Hardware {
        cpu: BOOT.cpu,
        cpus: &cpus,
        memory_mib: BOOT.memory_mib,
        display: BOOT.display,
        drive: BOOT.drive,
        iommu: BOOT.iommu,
        devices: BOOT.devices,
        has_keyboard: BOOT.has_keyboard,
        other_disk: None,
        sticks: &[],
        restarts: false,
    };
    let boot = |_| {
        let monitor = MonitorSocket::new();
        let machine = qemu::with_serial(qemu::machine(&disk, &variables, &hardware)?, &monitor);
        let typists = typists(BOOT.typed, &monitor)?;
        let calls = calls_of(&typists);
        let watch = Watch { stop_after: &[ENDED_WELL], calls: &calls, ..Watch::default() };
        let Ended { end, output, complaints } = qemu::supervise(machine, watch, TIME_LIMIT);
        match end {
            End::TextSeen => Ok(output),
            _ => Err(format!("ended with {end:?}\n{}\n{FROM_QEMU}{complaints}", shorten(output.trim()))),
        }
    };
    let outputs = (0..times).map(boot).collect();
    [&disk, &variables].into_iter().for_each(|file| _ = std::fs::remove_file(file));
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What comes of a scenario that ends like that each time it runs, how many it has run, and how many times
    /// somebody has been told that it was going to start again.
    fn outcome(mut results: Vec<Result<(), Failure>>) -> (Result<(), String>, usize, usize) {
        let all = results.len();
        let mut told = 0;
        let result = on_a_working_host(|| results.remove(0), |_| told += 1);
        (result, all - results.len(), told)
    }

    #[test]
    fn only_a_failure_of_the_host_gives_another_chance() {
        let of_host = || Err(Failure::OfHost("its registers".into()));
        let real = || Err(Failure::Real("it is slow".into()));
        assert_eq!(outcome(vec![Ok(()), Ok(())]), (Ok(()), 1, 0));
        assert_eq!(outcome(vec![real(), Ok(())]), (Err("it is slow".into()), 1, 0));
        assert_eq!(outcome(vec![of_host(), Ok(()), Ok(())]), (Ok(()), 2, 1));
        assert_eq!(outcome(vec![of_host(), real(), Ok(())]), (Err("it is slow".into()), 2, 1));
        assert_eq!(outcome(vec![of_host(), of_host(), Ok(())]), (Ok(()), 3, 2));
        let (result, runs, told) = outcome(vec![of_host(), of_host(), of_host(), Ok(())]);
        assert!(result.is_err_and(|why| why.contains("3 times") && why.contains("its registers")));
        assert_eq!((runs, told), (3, 2));
    }
}
