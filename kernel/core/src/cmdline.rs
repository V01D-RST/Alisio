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

//! Boot command line: space-separated `key=value` words.

/// Value of the last `key=value` word, so that appending overrides.
pub fn value<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline
        .split_ascii_whitespace()
        .filter_map(|word| word.split_once('='))
        .rfind(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::value;

    #[test]
    fn finds_whole_keys_only_and_the_last_one_wins() {
        let line = " log=debug  test=panic\r\n";
        assert_eq!(value(line, "test"), Some("panic"));
        assert_eq!(value(line, "tes"), None);
        assert_eq!(value(line, "og"), None);
        assert_eq!(value("a=1 a=2", "a"), Some("2"));
        assert_eq!(value("flag", "flag"), None);
        assert_eq!(value("", "test"), None);
    }
}
