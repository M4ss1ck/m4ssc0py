//! Small edits to `[section]` and `key=value` files that leave every other line as it is.

/// The lines of a section, as positions in the text: after its header, up to the next one.
fn section_range(text: &str, section: &str) -> Option<(usize, usize, usize)> {
    let header = format!("[{section}]");
    let mut at = 0;
    let mut found = None;
    for line in text.split_inclusive('\n') {
        match found {
            None if line.trim() == header => found = Some((at, at + line.len())),
            Some((start, body)) if line.trim_start().starts_with('[') => {
                return Some((start, body, at))
            }
            _ => {}
        }
        at += line.len();
    }
    found.map(|(start, body)| (start, body, text.len()))
}

fn has_key(line: &str, key: &str) -> bool {
    line.split_once('=').is_some_and(|(k, _)| k.trim() == key)
}

pub fn get<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let (_, body, end) = section_range(text, section)?;
    let line = text[body..end].lines().find(|l| has_key(l, key))?;
    Some(line.split_once('=')?.1.trim())
}

/// Adds a key that isn't there yet.
pub fn add(text: &str, section: &str, key: &str, value: &str) -> String {
    let line = format!("{key}={value}\n");
    match section_range(text, section) {
        Some((_, body, _)) => {
            let break_line = if text[..body].ends_with('\n') {
                ""
            } else {
                "\n"
            };
            format!("{}{break_line}{line}{}", &text[..body], &text[body..])
        }
        None => {
            let gap = match text {
                "" => "",
                t if t.ends_with('\n') => "\n",
                _ => "\n\n",
            };
            format!("{text}{gap}[{section}]\n{line}")
        }
    }
}

/// Replaces the value of a key, or adds it.
pub fn set(text: &str, section: &str, key: &str, value: &str) -> String {
    let Some((_, body, end)) = section_range(text, section) else {
        return add(text, section, key, value);
    };
    if get(text, section, key).is_none() {
        return add(text, section, key, value);
    }
    let change = |line: &str| match has_key(line, key) {
        true => format!("{key}={value}\n"),
        false => line.into(),
    };
    let lines: String = text[body..end].split_inclusive('\n').map(change).collect();
    format!("{}{lines}{}", &text[..body], &text[end..])
}

/// Removes a key, and the section if that leaves it empty.
pub fn remove(text: &str, section: &str, key: &str) -> String {
    let Some((start, body, end)) = section_range(text, section) else {
        return text.into();
    };
    let lines = text[body..end].split_inclusive('\n');
    let rest: String = lines.filter(|l| !has_key(l, key)).collect();
    if rest.trim().is_empty() {
        // Also drops the blank line that `add` put before the header.
        let before = &text[..start];
        let before = before
            .strip_suffix("\n\n")
            .map_or(before, |_| &before[..before.len() - 1]);
        let gap = if end < text.len() { &rest } else { "" };
        return format!("{before}{gap}{}", &text[end..]);
    }
    format!("{}{rest}{}", &text[..body], &text[end..])
}

/// Quotes a value for Qt's settings files, where commas and semicolons mean something.
pub fn quote(value: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:".contains(c);
    if value.chars().all(plain) {
        value.into()
    } else {
        format!("\"{}\"", value.replace('\\', r"\\").replace('"', "\\\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_and_removing_gives_the_same_file_back() {
        for text in [
            "",
            "[General]\nwm=openbox\n",
            "[Environment]\nTERM=qterminal\n\n[Mouse]\nsize=18\n",
            "a=1\n\n[General]\nQT=no\n",
        ] {
            let once = add(text, "Environment", "QT", "/x");
            assert_eq!(get(&once, "Environment", "QT"), Some("/x"));
            let twice = add(&once, "Environment", "Q2", "b");
            assert_eq!(get(&twice, "Environment", "QT"), Some("/x"));
            let back = remove(&remove(&twice, "Environment", "QT"), "Environment", "Q2");
            assert_eq!(back, text);
        }
    }

    #[test]
    fn replacing() {
        let text = "[A]\nx=1\ny=2\n[B]\nx=3\n";
        assert_eq!(set(text, "A", "x", "9"), "[A]\nx=9\ny=2\n[B]\nx=3\n");
        assert_eq!(set(text, "B", "z", "9"), "[A]\nx=1\ny=2\n[B]\nz=9\nx=3\n");
    }

    #[test]
    fn looks_only_in_its_section() {
        let text = "[General]\nQT=no\n[Environment]\n QT = yes \n[Other]\nQT=no";
        assert_eq!(get(text, "Environment", "QT"), Some("yes"));
        assert_eq!(get(text, "Missing", "QT"), None);
        assert_eq!(get(text, "Environment", "Q"), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("/home/a-b_c/.local"), "/home/a-b_c/.local");
        assert_eq!(quote("/home/a, b"), "\"/home/a, b\"");
    }
}
