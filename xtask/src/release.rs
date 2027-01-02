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

//! What a version for a test on a laptop needs: the image, and notes with its checksum.
//! `.github/workflows/release.yml` publishes it.

use std::process::Command;

use crate::{build, scenarios};

const REPOSITORY: &str = "https://github.com/V01D-RST/Alisio";
const INSTRUCTIONS: &str = "docs/pruebas";

/// Leaves both in `target/alisio`. `arguments` are the name of the version and the file with the
/// instructions of the test.
pub fn prepare(arguments: &[String]) -> Result<(), String> {
    let [version, instructions] = arguments else {
        return Err(format!("usage: cargo xtask release VERSION FILE, which is in {INSTRUCTIONS}"));
    };
    if !is_test_version(version) {
        return Err(format!("{version:?} is not a name like v0.0.1-preview.2"));
    }
    check_instructions(instructions)?;
    // Whoever has the image has to be able to find out what is in it.
    if !output_of("git", &["status", "--porcelain"])?.is_empty() {
        return Err("there are changes without a commit".into());
    }
    let commit = output_of("git", &["rev-parse", "HEAD"])?;
    let image = scenarios::release_image(&image_name(version))?;
    let checksum = output_of("sha256sum", &["--binary", &image.display().to_string()])?;
    let checksum = checksum.split(' ').next().unwrap_or_default();
    let notes_file = build::output_dir()?.join("release-notes.md");
    std::fs::write(&notes_file, notes(version, checksum, &commit, instructions))
        .map_err(|e| format!("{}: {e}", notes_file.display()))?;
    println!("{}\n{}\n{checksum}", image.display(), notes_file.display());
    Ok(())
}

/// Like `v0.0.1-preview.2`. This ends in names of files and in commands.
fn is_test_version(version: &str) -> bool {
    let are_numbers = |text: &str, count| {
        let parts: Vec<_> = text.split('.').collect();
        parts.len() == count && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    version
        .strip_prefix('v')
        .and_then(|rest| rest.split_once("-preview."))
        .is_some_and(|(version, test)| are_numbers(version, 3) && are_numbers(test, 1))
}

fn check_instructions(file: &str) -> Result<(), String> {
    let path = build::root().join(INSTRUCTIONS).join(file);
    if file.ends_with(".md") && !file.contains('/') && path.is_file() {
        return Ok(());
    }
    Err(format!("{file:?} is not a file with instructions in {INSTRUCTIONS}"))
}

fn image_name(version: &str) -> String {
    format!("alisio-{version}.img")
}

/// In Spanish: they are for the user.
fn notes(version: &str, checksum: &str, commit: &str, instructions: &str) -> String {
    let (image, checksum) = (image_name(version), checksum.to_uppercase());
    format!(
        "\
Versión preliminar para una prueba en un portátil. No es para usarla. Esta imagen solo se ha probado en QEMU.

**Sigue las [instrucciones]({REPOSITORY}/blob/{version}/{INSTRUCTIONS}/{instructions}).** Dicen qué deberías ver y qué devolver.

**El USB se borra entero al grabarlo.** Antes hay que confirmar cuál es.

SHA-256 de `{image}`:

```
{checksum}
```

Para comprobarlo en PowerShell:

```powershell
Get-FileHash \"$HOME\\Downloads\\{image}\"
```

Compilada de {commit}.
"
    )
}

fn output_of(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(program).current_dir(build::root()).args(arguments).output();
    let output = output.map_err(|e| format!("{program}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{program}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_versions_for_tests_have_a_valid_name() {
        for good in ["v0.0.1-preview.1", "v0.10.0-preview.23"] {
            assert!(is_test_version(good), "{good}");
        }
        let bad = [
            "",
            "v0.0.1",
            "0.0.1-preview.1",
            "v0.0-preview.1",
            "v0.0.1.2-preview.1",
            "v0.0.1-preview.",
            "v0.0.1-preview.1.2",
            "v0.0.+1-preview.1",
            "v0.0.1-preview.1; true",
            "v0.0.1-preview.1\n",
            "v../../1.0.0-preview.1",
        ];
        for bad in bad {
            assert!(!is_test_version(bad), "{bad:?}");
        }
    }

    #[test]
    fn instructions_are_a_file_in_their_directory() {
        assert_eq!(check_instructions("01-lenovo.md"), Ok(()));
        for bad in ["", "02-missing.md", "../STATE.md", "/etc/hostname", "pantalla-1.png", "."] {
            assert!(check_instructions(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn notes_have_all_that_is_needed_for_the_test() {
        let notes = notes("v0.0.1-preview.2", "ab12", "0123456789abcdef", "01-lenovo.md");
        for text in [
            "`alisio-v0.0.1-preview.2.img`",
            "\nAB12\n", // as `Get-FileHash` shows it
            "Get-FileHash \"$HOME\\Downloads\\alisio-v0.0.1-preview.2.img\"",
            "/blob/v0.0.1-preview.2/docs/pruebas/01-lenovo.md",
            "se borra entero",
            "0123456789abcdef",
        ] {
            assert!(notes.contains(text), "{text:?} is missing:\n{notes}");
        }
    }
}
