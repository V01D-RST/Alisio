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

//! Checks that every file says whose it is and under which licence, as the end of `LICENSE` asks for.

use std::process::Command;

use crate::build;

const NOTICE: &str = "\
Copyright 2027 V01D-RST

Licensed under the Apache License, Version 2.0 (the \"License\");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an \"AS IS\" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
";

/// Those that cannot have it: Cargo writes the first one, the second one has an exact size, and the others
/// have no comments.
const WITHOUT: [&str; 2] = ["Cargo.lock", "libs/text/src/font.txt"];
const WITHOUT_COMMENTS: [&str; 2] = [".csv", ".png"];

pub fn check() -> Result<(), String> {
    // Also those that nobody has added yet.
    let arguments = ["ls-files", "-z", "--cached", "--others", "--exclude-standard"];
    let output = Command::new("git").current_dir(build::root()).args(arguments).output();
    let output = output.map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        return Err(format!("git: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let names = String::from_utf8_lossy(&output.stdout);
    let mut wrong = String::new();
    for name in names.split_terminator('\0').filter(|name| needs_it(name)) {
        // One that has just been deleted is still in the list.
        let path = build::root().join(name);
        if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
            if !has_it(name, &text) {
                wrong += &format!("\n  {name}");
            }
        }
    }
    if wrong.is_empty() { Ok(()) } else { Err(format!("without the notice of xtask/src/notice.rs:{wrong}")) }
}

fn needs_it(name: &str) -> bool {
    name != "LICENSE" && !WITHOUT.contains(&name) && !WITHOUT_COMMENTS.iter().any(|end| name.ends_with(end))
}

/// At the start, or after the line that says which program runs it.
fn has_it(name: &str, text: &str) -> bool {
    let text = match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("#!/") => rest,
        _ => text,
    };
    text.strip_prefix(&comment(name)).is_some_and(|rest| rest.is_empty() || rest.starts_with('\n'))
}

/// The notice, as a comment of that kind of file.
fn comment(name: &str) -> String {
    let lines = |start: &str| -> String {
        NOTICE.lines().map(|line| format!("{start} {line}").trim_end().to_owned() + "\n").collect()
    };
    match name.rsplit_once('.').map(|(_, kind)| kind) {
        Some("rs") => lines("//"),
        Some("md") => format!("<!--\n{NOTICE}-->\n"),
        Some("ld") => format!("/*\n{} */\n", lines(" *")),
        _ => lines("#"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_file_has_its_comments() {
        for (name, start) in [
            ("a/b.rs", "// Copyright 2027 V01D-RST\n//\n// Licensed"),
            ("a/b.md", "<!--\nCopyright 2027 V01D-RST\n\nLicensed"),
            ("a/b.ld", "/*\n * Copyright 2027 V01D-RST\n *\n * Licensed"),
            ("a/b.toml", "# Copyright 2027 V01D-RST\n#\n# Licensed"),
            (".github/CODEOWNERS", "# Copyright 2027 V01D-RST\n#\n# Licensed"),
        ] {
            let comment = comment(name);
            assert!(comment.starts_with(start), "{comment}");
            assert!(has_it(name, &format!("{comment}\nthe rest\n")), "{name}");
            assert!(!has_it(name, &format!("{comment}the rest\n")), "{name}: without an empty line");
            assert!(!has_it(name, &format!("the rest\n{comment}")), "{name}: not at the start");
            assert!(!has_it(name, &comment.replace("2027 V01D-RST", "2027")), "{name}: of nobody");
        }
    }

    #[test]
    fn only_a_script_has_something_before() {
        let comment = comment("a.sh");
        assert!(has_it("a.sh", &format!("#!/bin/sh\n{comment}\necho\n")));
        assert!(!has_it("a.sh", &format!("echo\n{comment}\n")));
    }

    #[test]
    fn few_files_go_without_it() {
        for name in ["LICENSE", "Cargo.lock", "docs/rendimiento/lenovo.csv", "docs/pruebas/pantalla-1.png"] {
            assert!(!needs_it(name), "{name}");
        }
        for name in ["Cargo.toml", "docs/LICENSE", "user/src/lib.rs", ".gitignore", "README.md"] {
            assert!(needs_it(name), "{name}");
        }
    }
}
