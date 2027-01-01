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

//! History of how long things take: one file for each computer in docs/rendimiento, whose README
//! explains what each figure is. The kernel and the program `measure` write them in each boot, as
//! `measured: NAME VALUE UNIT, NAME VALUE UNIT`.

use std::fmt;
use std::time::SystemTime;

use crate::{build, qemu, scenarios};

/// The files that there can be. What QEMU says is never mixed with what a laptop does.
const COMPUTERS: [&str; 5] = ["qemu-tcg", "qemu-kvm", "hp", "lenovo", "msi"];

/// Adds a row to a history and compares it with the previous one. Without `words`, it measures what
/// there is here in QEMU. Otherwise, they are a computer and a file with what a boot wrote in it.
pub fn run(words: &[String]) -> Result<(), String> {
    let (computer, boot) = match words {
        [] => (format!("qemu-{}", qemu::accelerator()), measure_in_qemu()?),
        [computer, file] => {
            let output = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            (computer.clone(), Boot::read(&String::from_utf8_lossy(&output))?)
        }
        _ => return Err("say nothing, or a computer and a file".into()),
    };
    if !COMPUTERS.contains(&&computer[..]) {
        return Err(format!("the computers are {}", COMPUTERS.join(", ")));
    }
    let path = build::root().join(format!("docs/rendimiento/{computer}.csv"));
    let text = if path.exists() { std::fs::read_to_string(&path) } else { Ok(String::new()) };
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut history =
        History::parse(&text.map_err(failed)?).map_err(|e| format!("{}: {e}", path.display()))?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_err(|e| e.to_string())?;
    history.add(date(now.as_secs()), &boot);
    std::fs::write(&path, history.to_string()).map_err(failed)?;
    println!("{boot}\n{}\nadded to {}", history.compare(), path.display());
    Ok(())
}

fn measure_in_qemu() -> Result<Boot, String> {
    const BOOTS: usize = 3;
    // One after another: they need all the CPUs.
    let outputs = scenarios::boot_release(BOOTS)?;
    let boots: Result<_, _> = outputs.iter().map(|output| Boot::read(output)).collect();
    Boot::best_of(boots?).ok_or("there were no boots".into())
}

/// What a boot says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Boot {
    commit: String,
    cpu: String,
    cpus: String,
    /// Each one with its name and its unit, as in the first line of the file.
    figures: Vec<(String, u64)>,
}

impl Boot {
    /// `output` may have more things, also before what the kernel wrote in each line.
    fn read(output: &str) -> Result<Self, String> {
        let between = |start, end| {
            let mut found = output.lines().filter_map(|line| line.split_once(start)?.1.split_once(end));
            found.next().map(|(text, _)| text)
        };
        let commit = between("Alisio kernel ", ")").and_then(|rest| Some(rest.split_once('(')?.1));
        let commit = commit.ok_or("the version of the kernel is missing")?;
        // In a photo of a laptop, these may be out of the screen.
        let cpu = between("cpu: ", ", family ").unwrap_or_default();
        let cpus = between("CPUs: ", " working").unwrap_or_default();
        let mut figures: Vec<(String, u64)> = Vec::new();
        for line in output.lines().filter_map(|line| Some(line.split_once("measured: ")?.1)) {
            for figure in line.split(',').map(str::trim) {
                let (name, value) =
                    parse_figure(figure).ok_or(format!("this is not a figure: {figure:?}"))?;
                if figures.iter().any(|(other, _)| *other == name) {
                    return Err(format!("there are two of these: {name}"));
                }
                figures.push((name, value));
            }
        }
        if figures.is_empty() {
            return Err("there are no figures".into());
        }
        let [commit, cpu, cpus] = [commit, cpu, cpus].map(String::from);
        Ok(Self { commit, cpu, cpus, figures })
    }

    /// The best of each figure: something disturbs the others.
    fn best_of(boots: Vec<Self>) -> Option<Self> {
        boots.into_iter().reduce(|mut best, other| {
            for (name, value) in &mut best.figures {
                let values = other.figures.iter().filter(|(other, _)| other == name);
                *value = values.map(|(_, value)| *value).fold(*value, u64::min);
            }
            best
        })
    }
}

/// So that [`Boot::read`] can read it again.
impl fmt::Display for Boot {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(
            f,
            "Alisio kernel ({})\ncpu: {}, family -\nCPUs: {} working",
            self.commit, self.cpu, self.cpus
        )?;
        for (name, value) in &self.figures {
            let (name, unit) = name.trim_end_matches(')').rsplit_once(" (").expect("it has its unit");
            writeln!(f, "measured: {name} {value} {unit}")?;
        }
        Ok(())
    }
}

/// From `NAME VALUE UNIT` to the name of its column and the value.
fn parse_figure(text: &str) -> Option<(String, u64)> {
    let (rest, unit) = text.rsplit_once(' ')?;
    let (name, value) = rest.rsplit_once(' ')?;
    let is_known = ["ns", "us"].contains(&unit);
    is_known.then_some((format!("{name} ({unit})"), value.parse().ok()?))
}

/// The first columns. The rest are the figures.
const ABOUT: [&str; 4] = ["date", "commit", "cpu", "cpus"];
/// The one with the name of the CPU, and then there is how many there are.
const CPU: usize = 2;

/// A file: the names of the columns, and a line for each time.
#[derive(Debug, PartialEq, Eq)]
struct History {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl History {
    fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().map(|line| line.split(',').map(String::from).collect::<Vec<_>>());
        let columns = lines.next().unwrap_or_else(|| ABOUT.map(String::from).to_vec());
        if !columns.starts_with(&ABOUT.map(String::from)) {
            return Err(format!("the first line does not start with {}", ABOUT.join(",")));
        }
        let rows: Vec<_> = lines.collect();
        match rows.iter().position(|row| row.len() != columns.len()) {
            Some(index) => Err(format!("line {} has more or fewer columns than the first one", index + 2)),
            None => Ok(Self { columns, rows }),
        }
    }

    fn add(&mut self, date: String, boot: &Boot) {
        for (name, _) in &boot.figures {
            if !self.columns.contains(name) {
                self.columns.push(name.clone());
                self.rows.iter_mut().for_each(|row| row.push(String::new()));
            }
        }
        let about = [&date, &boot.commit, &boot.cpu, &boot.cpus].map(|text| text.replace(',', ""));
        let value = |name| boot.figures.iter().find(|(other, _)| other == name).map(|(_, value)| value);
        let values =
            self.columns[ABOUT.len()..].iter().map(|name| value(name).map_or(String::new(), u64::to_string));
        let row = about.into_iter().chain(values).collect();
        self.rows.push(row);
    }

    /// The last row next to the previous one of the same CPU.
    fn compare(&self) -> String {
        let Some((last, before)) = self.rows.split_last() else { return "there is nothing".into() };
        let same_cpu = |row: &&Vec<String>| row[CPU..ABOUT.len()] == last[CPU..ABOUT.len()];
        let previous = before.iter().rev().find(same_cpu);
        let mut text = match previous {
            Some(row) => format!("compared with {} of {}, with the same CPU:\n", row[1], row[0]),
            None => "this is the first time with this CPU:\n".into(),
        };
        for (index, name) in self.columns.iter().enumerate().skip(ABOUT.len()) {
            let old = previous.map_or("", |row| &row[index]);
            let new = &last[index];
            let change = match (old.parse::<f64>(), new.parse::<f64>()) {
                (Ok(old), Ok(new)) if old > 0.0 => format!("{:+.0} %", (new / old - 1.0) * 100.0),
                _ => String::new(),
            };
            let [old, new] = [old, new].map(|value| if value.is_empty() { "-" } else { value });
            text += format!("{name:24}{old:>12}{new:>12}  {change:>7}").trim_end();
            text += "\n";
        }
        text
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        std::iter::once(&self.columns).chain(&self.rows).try_for_each(|row| writeln!(f, "{}", row.join(",")))
    }
}

/// The day, in UTC, as `2026-12-30`.
fn date(seconds_since_1970: u64) -> String {
    let mut days = seconds_since_1970 / (24 * 60 * 60);
    let (mut year, mut month) = (1970, 1);
    loop {
        let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let len = match month {
            2 if is_leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if days < len {
            return format!("{year}-{month:02}-{:02}", days + 1);
        }
        days -= len;
        (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "BdsDxe: starting Boot0001\r\n\
        Alisio kernel 0.0.1 (6390c55ab+)\r\n\
        cpu: Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz, family 6 model 142 stepping 10\r\n\
        interrupts: xapic; CPUs: 4; controllers for devices: 1\r\n\
        CPUs: 4 working, in 4 cores\r\n\
        measured: firmware 2350161 us, loader 39386 us\r\n\
        init: hello from outside the kernel\r\n\
        init-4: measured: call 6523 ns\r\n\
        2026-12-30T10:00:00.0000000Z init-4: measured: idle switch 912 ns, idle message 2947 ns\r\n";

    fn boot(figures: &[(&str, u64)]) -> Boot {
        Boot {
            commit: "6390c55ab+".into(),
            cpu: "Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz".into(),
            cpus: "4".into(),
            figures: figures.iter().map(|&(name, value)| (name.into(), value)).collect(),
        }
    }

    #[test]
    fn figures_are_found_among_everything_else() {
        let figures = [
            ("firmware (us)", 2350161),
            ("loader (us)", 39386),
            ("call (ns)", 6523),
            ("idle switch (ns)", 912),
            ("idle message (ns)", 2947),
        ];
        assert_eq!(Boot::read(OUTPUT), Ok(boot(&figures)));
    }

    #[test]
    fn what_a_boot_says_can_be_written_and_read_again() {
        let boot = Boot::read(OUTPUT).unwrap();
        assert_eq!(Boot::read(&boot.to_string()), Ok(boot));
    }

    #[test]
    fn figures_that_make_no_sense_are_refused() {
        let with = |line: &str| Boot::read(&format!("Alisio kernel 0.0.1 (abc)\n{line}\n"));
        assert!(with("measured: call 65 ns").is_ok());
        for line in [
            "",
            "measured: ",
            "measured: call",
            "measured: 65 ns",
            "measured: call 65",
            "measured: call -65 ns",
            "measured: call 65 ns,",
            "measured: call 65 parsecs",
            "measured: call 65 ns, call 66 ns",
            "measured: call 65 ns\nmeasured: call 65 ns",
        ] {
            assert!(with(line).is_err(), "{line:?}");
        }
        assert!(Boot::read("measured: call 65 ns").is_err(), "nobody knows of which version");
    }

    #[test]
    fn the_best_of_each_figure_is_kept() {
        let boots = vec![boot(&[("a (ns)", 5), ("b (ns)", 1)]), boot(&[("a (ns)", 4), ("b (ns)", 2)])];
        assert_eq!(Boot::best_of(boots), Some(boot(&[("a (ns)", 4), ("b (ns)", 1)])));
        assert_eq!(Boot::best_of(vec![]), None);
    }

    #[test]
    fn a_new_figure_adds_a_column_and_old_rows_stay() {
        let mut history = History::parse("").unwrap();
        history.add("2026-12-30".into(), &boot(&[("a (ns)", 5), ("b (us)", 7)]));
        history.add("2026-12-31".into(), &boot(&[("c (ns)", 9), ("a (ns)", 4)]));
        let expected = "\
            date,commit,cpu,cpus,a (ns),b (us),c (ns)\n\
            2026-12-30,6390c55ab+,Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz,4,5,7,\n\
            2026-12-31,6390c55ab+,Intel(R) Core(TM) i7-8650U CPU @ 1.90GHz,4,4,,9\n";
        assert_eq!(history.to_string(), expected);
        assert_eq!(History::parse(expected), Ok(history));
    }

    #[test]
    fn a_comma_in_the_name_of_a_cpu_does_not_move_the_columns() {
        let mut history = History::parse("").unwrap();
        history.add("2026-12-30".into(), &Boot { cpu: "A, B".into(), ..boot(&[("a (ns)", 5)]) });
        assert_eq!(History::parse(&history.to_string()).unwrap().rows[0].len(), 5);
    }

    #[test]
    fn damaged_histories_are_refused() {
        for text in ["a,b\n", "date,commit,cpu,cpus,a (ns)\n1,2\n", "date,commit,cpu,cpus\n1,2,3,4,5\n"] {
            assert!(History::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_row_is_compared_with_the_last_one_of_the_same_cpu() {
        let mut history = History::parse("").unwrap();
        history.add("2026-12-29".into(), &boot(&[("a (ns)", 200), ("b (ns)", 10)]));
        assert!(history.compare().contains("first"), "{}", history.compare());
        history.add("2026-12-30".into(), &Boot { cpu: "another".into(), ..boot(&[("a (ns)", 1)]) });
        assert!(history.compare().contains("first"), "{}", history.compare());
        history.add("2026-12-31".into(), &boot(&[("a (ns)", 150), ("b (ns)", 11), ("c (ns)", 3)]));
        let text = history.compare();
        assert!(text.contains("2026-12-29"), "{text}");
        let line = |name: &str| text.lines().find(|line| line.starts_with(name)).unwrap();
        assert_eq!(
            line("a (ns)").split_whitespace().collect::<Vec<_>>(),
            ["a", "(ns)", "200", "150", "-25", "%"]
        );
        assert_eq!(
            line("b (ns)").split_whitespace().collect::<Vec<_>>(),
            ["b", "(ns)", "10", "11", "+10", "%"]
        );
        assert_eq!(line("c (ns)").split_whitespace().collect::<Vec<_>>(), ["c", "(ns)", "-", "3"]);
    }

    #[test]
    fn days_are_those_of_the_calendar() {
        const DAY: u64 = 24 * 60 * 60;
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(DAY - 1), "1970-01-01");
        assert_eq!(date(1_000_000_000), "2001-09-09");
        assert_eq!(date(1_709_164_800), "2024-02-29");
        assert_eq!(date(1_709_251_200), "2024-03-01");
        assert_eq!(date(4_107_542_400), "2100-03-01");
        assert_eq!(date(4_107_542_400 - DAY), "2100-02-28");
    }
}
