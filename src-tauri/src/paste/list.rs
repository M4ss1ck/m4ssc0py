//! The file lists that file managers put on the clipboard.

use crate::queue::Operation;
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

/// Reads `x-special/gnome-copied-files` (a line with copy or cut, then links) or
/// `text/uri-list` (only links, `#` starts a comment).
pub fn parse(bytes: &[u8]) -> Result<(Operation, Vec<PathBuf>), String> {
    let mut operation = Operation::Copy;
    let mut files = vec![];
    // Names with line breaks are percent-encoded, so a line is always one link.
    for line in bytes.split(|b| matches!(b, b'\n' | b'\r' | 0)) {
        match line {
            b"" | b"copy" | b"x-special/nautilus-clipboard" => {}
            b"cut" => operation = Operation::Move,
            [b'#', ..] => {}
            link => files.push(from_link(link)?),
        }
    }
    if files.is_empty() {
        return Err("There are no files to paste.".into());
    }
    Ok((operation, files))
}

/// A folder given as a path or as a link.
pub fn folder(arg: &OsStr) -> Result<PathBuf, String> {
    let bytes = arg.as_encoded_bytes();
    let scheme = bytes.iter().position(|b| *b == b':').filter(|at| {
        // One letter is a Windows drive.
        *at > 1
            && bytes[..*at]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(b))
    });
    if scheme.is_some() && !Path::new(arg).is_absolute() {
        return from_link(bytes);
    }
    // Explorer passes drives as "C:\", and the backslash then escapes the closing quote.
    let text = arg.to_str().filter(|_| cfg!(windows));
    Ok(match text.and_then(|t| t.strip_suffix('"')) {
        Some(drive) => format!("{drive}\\").into(),
        None => arg.into(),
    })
}

fn from_link(link: &[u8]) -> Result<PathBuf, String> {
    let shown = || String::from_utf8_lossy(link).into_owned();
    let prefix = link.get(..7).filter(|p| p.eq_ignore_ascii_case(b"file://"));
    if prefix.is_none() {
        return Err(format!(
            "{} is not on this computer. m4ssc0py only pastes local files.",
            shown()
        ));
    }
    let rest = &link[7..];
    let slash = rest.iter().position(|b| *b == b'/');
    let path = decode(&rest[slash.ok_or_else(|| format!("{} is not a file link.", shown()))?..]);
    to_path(path).ok_or_else(|| format!("{} is not a file link.", shown()))
}

fn decode(text: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        match (text[i], hex(text.get(i + 1)), hex(text.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

#[cfg(unix)]
fn to_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    (!bytes.contains(&0)).then(|| OsString::from_vec(bytes).into())
}

#[cfg(windows)]
fn to_path(bytes: Vec<u8>) -> Option<PathBuf> {
    let text = String::from_utf8(bytes).ok()?;
    Some(OsString::from(text.strip_prefix('/')?.replace('/', "\\")).into())
}
