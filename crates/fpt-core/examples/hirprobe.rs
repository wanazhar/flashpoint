//! Scratch probe used while designing the regex wrapper. Not part of the
//! public surface; kept because it documents *why* the prefix looks the way it
//! does.
fn main() {
    for pattern in [
        "(?m-u)(?:a.b)",
        "(?m)(?:a.b)",
        "(?m)(?i)(?:NEEDLE)",
        "(?im-u)(?:a.b)",
        "(?m-u:a.b)",
        "(?m)(?:^beta$)",
        "(?m)(?:(?:^|[^\\w])(?:needle)(?:$|[^\\w]))",
    ] {
        match regex_automata::meta::Regex::new(pattern) {
            Ok(re) => {
                let hay = b"alpha NEEDLE one\nbeta line\nx needle y\n";
                let hits: Vec<_> = re
                    .find_iter(hay)
                    .map(|m| String::from_utf8_lossy(&hay[m.start()..m.end()]).into_owned())
                    .collect();
                println!("{pattern:?} => ok, hits={hits:?}");
            }
            Err(err) => println!("{pattern:?} => ERR {err:#}"),
        }
    }
}
