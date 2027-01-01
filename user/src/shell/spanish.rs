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

//! All that the shell says, in Spanish.

use core::fmt::{self, Write};

use alisio_abi::program::{Status, built_in};

use super::{Mistake, Quoted, Size, Verb};
use crate::devices::{Connection, Identity};
use crate::manager::requests::{Device, Memory, Program, State, Thing};
use crate::names::Name;
use crate::storage::SECTOR;
use crate::storage::gpt::Guid;
use crate::text::Text;

/// What is before the line that somebody types.
pub const PROMPT: &str = "> ";

pub const WELCOME: &str = "Hola. Esto es Alisio. Escribe «ayuda» para ver qué puedes pedirle.\n";
pub const INIT_DOES_NOT_ANSWER: &str = "init no responde, así que no lo puedo saber.\n";
pub const MEASURING: &str =
    "Midiendo. Tarda unos segundos. Si el equipo hace otras cosas a la vez, las cifras salen peores.\n";
pub const ALREADY_MEASURING: &str = "Ya se está midiendo. Espera a que acabe.\n";
pub const MEASURED: &str = "He acabado de medir. Las cifras son las líneas de arriba con «measured:».\n";
pub const RESTARTING: &str = "Cierro todo y reinicio.\n";
pub const CANNOT_RESTART: &str = "init no responde, así que no puedo reiniciar.\n";

/// How somebody asks for that.
pub const fn word(verb: Verb) -> &'static str {
    match verb {
        Verb::Help => "ayuda",
        Verb::Programs => "programas",
        Verb::End => "terminar",
        Verb::Memory => "memoria",
        Verb::Devices => "dispositivos",
        Verb::Measure => "medir",
        Verb::Restart => "reiniciar",
    }
}

const fn explanation(verb: Verb) -> &'static str {
    match verb {
        Verb::Help => "enseña esta lista",
        Verb::Programs => "qué está en marcha, y cuánto usa",
        Verb::End => "termina un programa, con todo lo que haya arrancado",
        Verb::Memory => "cuánta memoria hay, y quién la tiene",
        Verb::Devices => "qué hay en el equipo, y qué programa lo maneja",
        Verb::Measure => "mide lo que tarda el sistema en lo que más se le pide",
        Verb::Restart => "termina todos los programas en orden y reinicia el equipo",
    }
}

/// The order, with what goes after it.
fn usage(verb: Verb) -> Text<32> {
    match verb {
        Verb::End => Text::of(format_args!("{} NOMBRE", word(verb))),
        _ => Text::of(word(verb)),
    }
}

pub fn help(out: &mut impl Write) -> fmt::Result {
    Verb::ALL
        .into_iter()
        .try_for_each(|verb| writeln!(out, "  {:<16}  {}", usage(verb).as_str(), explanation(verb)))?;
    writeln!(out, "Da igual escribirlas en mayúsculas o en minúsculas.")
}

pub fn mistake(out: &mut impl Write, mistake: Mistake) -> fmt::Result {
    match mistake {
        Mistake::Unknown(word) => {
            writeln!(out, "No conozco la orden {}. Escribe «ayuda» para ver las que hay.", Quoted(word))
        }
        Mistake::NoName(verb) => {
            let name = "Los nombres salen con «programas»";
            writeln!(out, "Falta decir qué programa: «{}». {name}.", usage(verb).as_str())
        }
        Mistake::BadName(name) => no_such_program(out, name),
        Mistake::TooManyWords(verb) => writeln!(out, "Sobra algo. Se escribe «{}».", usage(verb).as_str()),
    }
}

pub fn no_such_program(out: &mut impl Write, name: &str) -> fmt::Result {
    writeln!(out, "No hay ningún programa que se llame {}. «programas» enseña los que hay.", Quoted(name))
}

/// Somebody has asked for that. If others need it, it starts again.
pub fn ended(out: &mut impl Write, name: Name) -> fmt::Result {
    writeln!(out, "He terminado {name}. Si el sistema lo necesita, vuelve a arrancar solo.")
}

pub fn not_running(out: &mut impl Write, name: Name) -> fmt::Result {
    writeln!(out, "{name} no está en marcha, así que no lo he tocado.")
}

/// One that the shell had started.
pub fn child_ended(out: &mut impl Write, name: Name, status: Status) -> fmt::Result {
    match status {
        Status::KILLED => writeln!(out, "{name} ya no está en marcha."),
        status if status == Status::exited(0) => writeln!(out, "{name} ha acabado bien."),
        _ => writeln!(out, "{name} ha fallado. El registro, arriba, dice cómo."),
    }
}

pub fn cannot_start(out: &mut impl Write, name: Name) -> fmt::Result {
    writeln!(out, "No he podido arrancar {name}. El registro, arriba, dice por qué.")
}

/// Those of `init`, and then those that the shell has started.
pub fn programs(
    out: &mut impl Write,
    all: impl Iterator<Item = Program>,
    own: impl Iterator<Item = Program>,
) -> fmt::Result {
    row(out, ["NOMBRE", "ESTADO", "ARRANQUES", "MEMORIA", "HILOS"])?;
    for program in all {
        describe(out, "", program)?;
    }
    for program in own {
        describe(out, "  ", program)?;
    }
    Ok(())
}

fn describe(out: &mut impl Write, before: &str, program: Program) -> fmt::Result {
    let Program { name, state, starts, memory, threads, limits } = program;
    let state = match state {
        State::Running => "en marcha",
        State::Ending => "terminando",
        State::Waiting => "esperando",
        State::Over => "parado",
    };
    let name = Text::<32>::of(format_args!("{before}{name}"));
    let starts = Text::<32>::of(starts);
    let memory = Text::<64>::of(format_args!("{} de {}", Size(memory), Size(limits.memory)));
    let threads = Text::<64>::of(format_args!("{threads} de {}", limits.threads));
    row(out, [name.as_str(), state, starts.as_str(), memory.as_str(), threads.as_str()])
}

fn row(out: &mut impl Write, [name, state, starts, memory, threads]: [&str; 5]) -> fmt::Result {
    writeln!(out, "{name:<18}  {state:<10}  {starts:>9}  {memory:>20}  {threads:>10}")
}

pub fn memory(out: &mut impl Write, Memory { all, free, programs }: Memory) -> fmt::Result {
    let rest = all.saturating_sub(free).saturating_sub(programs);
    for (what, size) in [("En total", all), ("Libre", free), ("Los programas", programs), ("El kernel", rest)]
    {
        writeln!(out, "{what:<13}  {:>11}", Size(size))?;
    }
    Ok(())
}

pub fn devices(out: &mut impl Write, all: impl Iterator<Item = Device>) -> fmt::Result {
    writeln!(out, "{:<9}  {:<42}  LO MANEJA", "NÚMERO", "QUÉ ES")?;
    for Device { what, driver } in all {
        let driver = driver.as_ref().map_or("nadie", Name::as_str);
        let Identity { connection, vendor, model, class } = match what {
            Thing::Device(identity) => identity,
            Thing::Partition(partition) => {
                let number = Text::<32>::of(format_args!("parte {}", partition.number));
                let size = Size(partition.count.saturating_mul(SECTOR as u64));
                let what = Text::<64>::of(format_args!("{} de {size}", kind_of_partition(partition.kind)));
                writeln!(out, "{:<9}  {:<42}  {driver}", number.as_str(), what.as_str())?;
                continue;
            }
        };
        let what = match (vendor, model) {
            _ if connection == Connection::Usb => kind_on_usb(class),
            (built_in::VENDOR, built_in::SCREEN) => "Pantalla, tal como la dejó el firmware",
            (built_in::VENDOR, built_in::KEYBOARD) => "Teclado que no es USB",
            _ => kind_of(class),
        };
        writeln!(out, "{vendor:04x}:{model:04x}  {what:<42}  {driver}")?;
    }
    Ok(())
}

/// What is in a partition, as its table says. As it is on the disk, the first three parts of a GUID have their
/// bytes the other way round.
fn kind_of_partition(kind: Guid) -> &'static str {
    /// C12A7328-F81F-11D2-BA4B-00A0C93EC93B (UEFI 2.10, table 5.7).
    const EFI: Guid = *b"\x28\x73\x2a\xc1\x1f\xf8\xd2\x11\xba\x4b\x00\xa0\xc9\x3e\xc9\x3b";
    if kind == EFI { "Partición de arranque" } else { "Partición" }
}

/// The same for an interface of one on USB: "USB Class Codes", in usb.org.
fn kind_on_usb(class: u32) -> &'static str {
    match (class >> 16 & 0xff, class >> 8 & 0xff, class & 0xff) {
        (0x01, ..) => "USB: sonido",
        (0x02 | 0x0a, ..) => "USB: comunicaciones",
        (0x03, 0x01, 0x01) => "USB: teclado",
        (0x03, 0x01, 0x02) => "USB: ratón",
        (0x03, ..) => "USB: teclas, luces o mandos",
        (0x06, ..) => "USB: cámara de fotos o escáner",
        (0x07, ..) => "USB: impresora",
        (0x08, ..) => "USB: memoria o disco",
        (0x0b, ..) => "USB: lector de tarjetas de identificación",
        (0x0e, ..) => "USB: cámara",
        (0xe0, 0x01, 0x01) => "USB: Bluetooth",
        (0xe0, ..) => "USB: conexión sin cables",
        (0xff, ..) => "USB: algo propio de su fabricante",
        _ => "USB: no sé qué es",
    }
}

/// What a device is for: PCI Code and ID Assignment Specification, section 1, class codes. Those that are not
/// here say at least their base class.
fn kind_of(class: u32) -> &'static str {
    match (class >> 16 & 0xff, class >> 8 & 0xff, class & 0xff) {
        (0x01, 0x01, _) => "Discos IDE",
        (0x01, 0x04, _) => "Discos en RAID",
        (0x01, 0x06, _) => "Discos SATA",
        (0x01, 0x08, _) => "Disco NVMe",
        (0x01, ..) => "Discos",
        (0x02, 0x00, _) => "Red por cable",
        (0x02, ..) => "Red",
        (0x03, ..) => "Tarjeta gráfica",
        (0x04, 0x01 | 0x03, _) => "Sonido",
        (0x04, ..) => "Sonido o vídeo",
        (0x05, ..) => "Memoria",
        (0x06, 0x00, _) => "Conexión con el procesador",
        (0x06, 0x01, _) => "Conexión con lo más antiguo de la placa",
        (0x06, 0x04, _) => "Puente hacia otros dispositivos",
        (0x06, ..) => "Puente",
        (0x07, 0x00, _) => "Puerto serie",
        (0x07, ..) => "Comunicaciones",
        (0x08, 0x05, _) => "Lector de tarjetas SD",
        (0x08, ..) => "Parte de la placa",
        (0x09, ..) => "Teclado, ratón u otra entrada",
        (0x0c, 0x03, 0x30) => "USB (xHCI)",
        (0x0c, 0x03, 0x40) => "USB4",
        (0x0c, 0x03, 0xfe) => "Conexión USB que no es un controlador",
        (0x0c, 0x03, _) => "USB antiguo",
        (0x0c, 0x05, _) => "SMBus, para los sensores de la placa",
        (0x0c, ..) => "Conexión interna",
        (0x0d, 0x11, _) => "Bluetooth",
        (0x0d, ..) => "Red inalámbrica u otra radio",
        (0x10, ..) => "Cifrado",
        (0x11, ..) => "Medidas y señales",
        (0x12, ..) => "Acelerador de cálculo",
        _ => "No sé qué es",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::Limits;
    use crate::storage::gpt::Partition;

    const LIMITS: Limits = Limits { memory: 64 << 20, threads: 200 };

    fn written(write: impl FnOnce(&mut String) -> fmt::Result) -> String {
        let mut text = String::new();
        write(&mut text).unwrap();
        // It goes to a screen where some characters do not exist.
        for character in text.chars().filter(|character| *character != '\n') {
            assert!(alisio_text::font::has(character), "{character:?} is not in the font");
        }
        assert!(text.ends_with('\n'));
        text
    }

    fn program(name: &'static str, state: State) -> Program {
        Program { name: Name::new(name), state, starts: 3, memory: 5 << 19, threads: 7, limits: LIMITS }
    }

    #[test]
    fn all_that_is_said_can_be_seen() {
        for text in [
            WELCOME,
            INIT_DOES_NOT_ANSWER,
            MEASURING,
            ALREADY_MEASURING,
            MEASURED,
            RESTARTING,
            CANNOT_RESTART,
        ] {
            written(|out| out.write_str(text));
        }
        let name = Name::new("disk-2");
        for write in [ended, not_running, cannot_start] {
            assert!(written(|out| write(out, name)).contains("disk-2"));
        }
        for status in [Status::KILLED, Status::exited(0), Status::exited(1), Status::OUT_OF_MEMORY] {
            assert!(written(|out| child_ended(out, name, status)).contains("disk-2"));
        }
    }

    #[test]
    fn the_help_has_all_the_orders() {
        let help = written(help);
        for verb in Verb::ALL {
            assert_eq!(help.lines().filter(|line| line.trim_start().starts_with(word(verb))).count(), 1);
        }
        assert!(help.contains("\n  terminar NOMBRE   termina un programa"), "{help}");
    }

    #[test]
    fn each_mistake_says_what_to_do() {
        for (wrong, expected) in [
            (Mistake::Unknown("dir"), "No conozco la orden «dir». Escribe «ayuda»"),
            (Mistake::NoName(Verb::End), "«terminar NOMBRE»"),
            (Mistake::BadName("ñandú"), "que se llame «ñandú»"),
            (Mistake::TooManyWords(Verb::Restart), "Se escribe «reiniciar»."),
        ] {
            let text = written(|out| mistake(out, wrong));
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn programs_are_in_columns() {
        let states = [State::Running, State::Ending, State::Waiting, State::Over];
        let all = states.map(|state| program("exactly-16-chars", state));
        let own = [Program { memory: 1023 << 10, starts: 1, ..program("measure", State::Running) }];
        let text = written(|out| programs(out, all.into_iter(), own.into_iter()));
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            [lines[0], lines[1], lines[5]],
            [
                "NOMBRE              ESTADO      ARRANQUES               MEMORIA       HILOS",
                "exactly-16-chars    en marcha           3     2,5 MiB de 64 MiB    7 de 200",
                "  measure           en marcha           1    1023 KiB de 64 MiB    7 de 200",
            ]
        );
        assert!(lines.iter().all(|line| line.chars().count() == lines[0].chars().count()), "{text}");
        for (line, state) in lines[1..].iter().zip(["en marcha", "terminando", "esperando", "parado"]) {
            assert!(line.contains(state));
        }
    }

    #[test]
    fn the_memory_adds_up() {
        let text = written(|out| memory(out, Memory { all: 500 << 20, free: 480 << 20, programs: 12 << 20 }));
        let sizes: Vec<_> = text.lines().map(|line| line[15..].trim()).collect();
        assert_eq!(sizes, ["500 MiB", "480 MiB", "12 MiB", "8 MiB"], "{text}");
        // They are asked for one after the other, and something can change meanwhile.
        assert!(written(|out| memory(out, Memory { all: 5, free: 4, programs: 3 })).contains("kernel"));
    }

    #[test]
    fn each_device_says_what_it_is_and_who_drives_it() {
        let new = |connection, vendor, model, class, driver: Option<&'static str>| Device {
            what: Thing::Device(Identity { connection, vendor, model, class }),
            driver: driver.map(Name::new),
        };
        let partition = |number, kind, count, driver: Option<&'static str>| Device {
            what: Thing::Partition(Partition { number, kind, id: [1; 16], start: 2048, count }),
            driver: driver.map(Name::new),
        };
        let mut efi = [0; 16];
        let fields = ["C12A7328", "F81F", "11D2"].map(|field| u32::from_str_radix(field, 16).expect("it is"));
        efi[..4].copy_from_slice(&fields[0].to_le_bytes());
        efi[4..6].copy_from_slice(&(fields[1] as u16).to_le_bytes());
        efi[6..8].copy_from_slice(&(fields[2] as u16).to_le_bytes());
        efi[8..].copy_from_slice(&[0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b]);
        let device = |vendor, model, class, driver| new(Connection::Pci, vendor, model, class, driver);
        let on_usb = |vendor, model, class, driver| new(Connection::Usb, vendor, model, class, driver);
        let all = [
            device(0x1b36, 0x000d, 0x0c_0330, None),
            device(0x144d, 0xa808, 0x01_0802, Some("disk-2")),
            device(built_in::VENDOR, built_in::SCREEN, 0xff_0000, Some("console")),
            device(built_in::VENDOR, built_in::KEYBOARD, 0xff_0000, Some("keyboard")),
            device(1, 2, 0x77_0000, None),
            on_usb(0x046d, 0xc31c, 0x03_0101, Some("usb-keyboard")),
            on_usb(0x046d, 0xc31c, 0x03_0000, None),
            on_usb(3, 4, 0x77_0000, None),
            partition(1, efi, 129_024, Some("writer")),
            partition(128, [7; 16], u64::MAX, None),
        ];
        let text = written(|out| devices(out, all.into_iter()));
        let words = |line: &str| {
            line.split("  ").filter(|part| !part.is_empty()).map(str::trim).collect::<Vec<_>>().join("|")
        };
        let lines: Vec<_> = text.lines().map(words).collect();
        assert_eq!(
            lines,
            [
                "NÚMERO|QUÉ ES|LO MANEJA",
                "1b36:000d|USB (xHCI)|nadie",
                "144d:a808|Disco NVMe|disk-2",
                "ffff:0001|Pantalla, tal como la dejó el firmware|console",
                "ffff:0002|Teclado que no es USB|keyboard",
                "0001:0002|No sé qué es|nadie",
                "046d:c31c|USB: teclado|usb-keyboard",
                "046d:c31c|USB: teclas, luces o mandos|nadie",
                "0003:0004|USB: no sé qué es|nadie",
                "parte 1|Partición de arranque de 63 MiB|writer",
                "parte 128|Partición de 17179869184 GiB|nadie",
            ]
        );
        // All the names have to fit in their column.
        for class in (0..=0xffff).flat_map(|class| [0, 0x30, 0x40, 0xfe].map(|last| class << 8 | last)) {
            assert!([kind_of(class), kind_on_usb(class)].iter().all(|what| what.chars().count() <= 42));
        }
    }
}
