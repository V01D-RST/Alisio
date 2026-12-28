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
