//! What must happen when the system boots in different situations.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::build::{self, Artifacts};
use crate::image;
use crate::qemu::{self, End};

/// Generous: software emulation on a busy CI machine is slow.
const TIME_LIMIT: Duration = Duration::from_secs(90);

struct Scenario {
    name: &'static str,
    cmdline: &'static str,
    memory_mib: u32,
    kernel: Kernel,
    end: End,
    /// Must appear in the output. With [`End::TextSeen`] the first one stops the machine.
    output: &'static [&'static str],
}

enum Kernel {
    /// Test build.
    Intact,
    /// Without any test code, as published. It has no way to end the machine.
    Release,
    /// Cut in half, as after an interrupted copy.
    Truncated,
    Missing,
}

const BOOT: Scenario = Scenario {
    name: "boots and reports success",
    cmdline: "",
    memory_mib: 512,
    kernel: Kernel::Intact,
    end: End::Success,
    output: &["Alisio loader", "Alisio kernel", "MiB usable", "boot complete"],
};

/// The machine must reset at the forbidden access, before the kernel can complain.
const fn protected(name: &'static str, cmdline: &'static str) -> Scenario {
    Scenario { name, cmdline, end: End::Reset, output: &["self-test:"], ..BOOT }
}

const SCENARIOS: &[Scenario] = &[
    BOOT,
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
        output: &["boot complete", "Alisio kernel"],
        ..BOOT
    },
    protected("stack overflow hits the guard page", "test=stack-guard"),
    protected("kernel code cannot be modified", "test=write-code"),
    protected("constants cannot be modified", "test=write-constant"),
    protected("data cannot be executed", "test=execute-data"),
    protected("the null page is not mapped", "test=null"),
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
];

pub fn run_all() -> Result<(), String> {
    println!("== QEMU scenarios ({})", qemu::accelerator());
    let release = build::artifacts(false)?;
    let artifacts = build::artifacts(true)?;
    check_no_test_code(&release.kernel)?;
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    // Each machine keeps about one CPU busy.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(scenario) = SCENARIOS.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let start = Instant::now();
                    let result = run(scenario, &artifacts, &release);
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
    println!("{} of {} scenarios passed", SCENARIOS.len() - failures.len(), SCENARIOS.len());
    if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
}

fn run(scenario: &Scenario, artifacts: &Artifacts, release: &Artifacts) -> Result<(), String> {
    let id = scenario.name.replace(' ', "-");
    let dir = build::output_dir()?;
    let (disk, variables) = (dir.join(format!("{id}.img")), dir.join(format!("{id}.vars")));
    let kernel = match scenario.kernel {
        Kernel::Intact => Some(&artifacts.kernel[..]),
        Kernel::Release => Some(&release.kernel[..]),
        Kernel::Truncated => Some(&artifacts.kernel[..artifacts.kernel.len() / 2]),
        Kernel::Missing => None,
    };
    write_image(&disk, &artifacts.loader, kernel, scenario.cmdline)?;
    let machine = qemu::machine(&disk, &variables, scenario.memory_mib)?;
    let stop_at = if scenario.end == End::TextSeen { scenario.output.first().copied() } else { None };
    let (end, output) = qemu::supervise(machine, stop_at, TIME_LIMIT, false);
    let _ = std::fs::remove_file(&disk);
    let _ = std::fs::remove_file(&variables);

    let missing: Vec<_> = scenario.output.iter().filter(|text| !output.contains(**text)).collect();
    if end == scenario.end && missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "ended with {end:?}, expected {:?}; missing output: {missing:?}\n{}",
        scenario.end,
        output.trim()
    ))
}

/// Self-tests and the exit device must never reach a real laptop (docs/adr/0004).
fn check_no_test_code(kernel: &[u8]) -> Result<(), String> {
    let marker = b"self-test";
    if kernel.windows(marker.len()).any(|w| w == marker) {
        return Err("the release kernel contains test code".into());
    }
    Ok(())
}

fn write_image(
    disk: &std::path::Path,
    loader: &[u8],
    kernel: Option<&[u8]>,
    cmdline: &str,
) -> Result<(), String> {
    let mut files = vec![("/EFI/BOOT/BOOTX64.EFI", loader), ("/ALISIO/CMDLINE.TXT", cmdline.as_bytes())];
    files.extend(kernel.map(|k| ("/ALISIO/KERNEL.ELF", k)));
    image::write(disk, &files)
}

pub fn run_interactive() -> Result<(), String> {
    let artifacts = build::artifacts(true)?;
    let dir = build::output_dir()?;
    let disk = dir.join("run.img");
    write_image(&disk, &artifacts.loader, Some(&artifacts.kernel), "")?;
    let machine = qemu::machine(&disk, &dir.join("run.vars"), 2048)?;
    let (end, _) = qemu::supervise(machine, None, TIME_LIMIT, true);
    println!("\n== machine ended: {end:?} ({})", qemu::accelerator());
    if end == End::Success { Ok(()) } else { Err("the kernel did not report success".into()) }
}

/// Image without test code. Not yet meant for the laptops: see docs/STATE.md.
pub fn write_release_image() -> Result<(), String> {
    let artifacts = build::artifacts(false)?;
    check_no_test_code(&artifacts.kernel)?;
    let disk = build::output_dir()?.join("alisio.img");
    write_image(&disk, &artifacts.loader, Some(&artifacts.kernel), "")?;
    println!("{}", disk.display());
    Ok(())
}
