//! Linux has no common hook for pasting, so each file manager gets its own small extension.
//! They all run one launcher script at a fixed place, because the app itself can move: an
//! AppImage is wherever the user keeps it.

use super::{Feature, Manager, Switch};
use crate::paste::app_path;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Our files say this, so a file the user wrote is never replaced or deleted.
const MARK: &str = "Installed by m4ssc0py";

const GTK3_PASTE: &str = include_str!("../../integrations/gtk3_paste.py");
const NAUTILUS_PASTE: &str = include_str!("../../integrations/nautilus_paste.py");
const CAJA_MENU: &str = include_str!("../../integrations/caja_menu.py");

/// Where the user's files go. Tests point this somewhere else.
struct Place {
    data: PathBuf,
    #[allow(dead_code)]
    config: PathBuf,
}

/// One thing that a feature adds to the system.
enum Part {
    /// A file that is entirely ours.
    File {
        path: PathBuf,
        text: String,
        executable: bool,
    },
}

impl Part {
    fn file(path: PathBuf, text: String) -> Part {
        Part::File {
            path,
            text,
            executable: false,
        }
    }

    fn is_on(&self) -> bool {
        match self {
            Part::File { path, .. } => is_ours(path),
        }
    }

    fn add(&self) -> io::Result<()> {
        match self {
            Part::File {
                path,
                text,
                executable,
            } => {
                if path.exists() && !is_ours(path) {
                    return Err(io::Error::other("a file of yours is already there"));
                }
                replace(path, text.as_bytes(), *executable)
            }
        }
    }

    fn remove(&self) -> io::Result<()> {
        match self {
            Part::File { path, .. } if is_ours(path) => fs::remove_file(path),
            Part::File { .. } => Ok(()),
        }
    }

    fn path(&self) -> &Path {
        match self {
            Part::File { path, .. } => path,
        }
    }
}

fn is_ours(path: &Path) -> bool {
    let mark = MARK.as_bytes();
    fs::read(path).is_ok_and(|data| data.windows(mark.len()).any(|w| w == mark))
}

/// Writes a file in one step, so a crash never leaves half of it. Follows links, because
/// people keep their settings in a dotfiles folder.
fn replace(path: &Path, data: &[u8], executable: bool) -> io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if fs::read(&path).is_ok_and(|now| now == data) {
        return Ok(());
    }
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    fs::create_dir_all(dir)?;
    let temp = path.with_extension("m4ssc0py-new");
    fs::write(&temp, data)?;
    let mode = match fs::metadata(&path) {
        Ok(old) => old.permissions().mode(),
        Err(_) if executable => 0o755,
        Err(_) => 0o644,
    };
    fs::set_permissions(&temp, fs::Permissions::from_mode(mode))?;
    fs::rename(&temp, &path)
}

struct Entry {
    id: &'static str,
    name: &'static str,
    program: &'static str,
    note: &'static str,
}

const ENTRIES: &[Entry] = &[
    Entry {
        id: "nemo",
        name: "Nemo",
        program: "nemo",
        note: "Close every Nemo window or run nemo -q to apply.",
    },
    Entry {
        id: "nautilus",
        name: "Files (Nautilus)",
        program: "nautilus",
        note: "Close every Files window or run nautilus -q to apply.",
    },
    Entry {
        id: "caja",
        name: "Caja",
        program: "caja",
        note: "Close every Caja window or run caja -q to apply.",
    },
];

impl Place {
    fn of_user() -> Result<Place, String> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let find = |name: &str, default: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| Some(home.as_ref()?.join(default)))
                .ok_or("Your home folder was not found.")
        };
        Ok(Place {
            data: find("XDG_DATA_HOME", ".local/share")?,
            config: find("XDG_CONFIG_HOME", ".config")?,
        })
    }

    fn launcher(&self) -> PathBuf {
        self.data.join("m4ssc0py/paste")
    }

    /// The command behind a menu entry, up to the folder.
    fn menu_command(&self) -> String {
        format!("\"{}\" --notify --paste-into", self.launcher().display())
    }

    fn parts(&self, id: &str, feature: Feature) -> Vec<Part> {
        let gtk3 = |name: &str| GTK3_PASTE.replace("@FM@", name);
        match (id, feature) {
            ("nemo", Feature::Takeover) => vec![Part::file(
                self.data.join("nemo-python/extensions/m4ssc0py_paste.py"),
                gtk3("Nemo"),
            )],
            ("nemo", Feature::Menu) => vec![Part::file(
                self.data.join("nemo/actions/m4ssc0py-paste.nemo_action"),
                format!(
                    "# {MARK}\n[Nemo Action]\nActive=true\nName=Paste with m4ssc0py\n\
                     Comment=Copy or move the files on the clipboard here\nExec={} %P\n\
                     Icon-Name=edit-paste\nSelection=none\nExtensions=any;\nQuote=double\n",
                    self.menu_command()
                ),
            )],
            // Nautilus moved to GTK 4 in version 43. Before that it worked like Nemo.
            ("nautilus", Feature::Takeover) if library_exists(NAUTILUS_OLD) => vec![Part::file(
                self.data
                    .join("nautilus-python/extensions/m4ssc0py_paste.py"),
                gtk3("Nautilus"),
            )],
            ("nautilus", _) => {
                let (file, name) = match feature {
                    Feature::Takeover => ("m4ssc0py_paste.py", "takeover"),
                    Feature::Menu => ("m4ssc0py_menu.py", "menu"),
                };
                vec![Part::file(
                    self.data.join("nautilus-python/extensions").join(file),
                    NAUTILUS_PASTE.replace("@FEATURE@", name),
                )]
            }
            ("caja", Feature::Takeover) => vec![Part::file(
                self.data.join("caja-python/extensions/m4ssc0py_paste.py"),
                gtk3("Caja"),
            )],
            ("caja", Feature::Menu) => vec![Part::file(
                self.data.join("caja-python/extensions/m4ssc0py_menu.py"),
                CAJA_MENU.into(),
            )],
            _ => vec![],
        }
    }

    fn is_on(&self, id: &str, feature: Feature) -> bool {
        let parts = self.parts(id, feature);
        !parts.is_empty() && parts.iter().all(Part::is_on)
    }

    fn set(&self, id: &str, feature: Feature, on: bool) -> Result<(), String> {
        let parts = self.parts(id, feature);
        if parts.is_empty() {
            return Err("m4ssc0py doesn't support that.".into());
        }
        if on {
            let explain = |path: &Path, e| format!("{} was not written: {e}", path.display());
            self.write_launcher()
                .map_err(|e| explain(&self.launcher(), e))?;
            for (i, part) in parts.iter().enumerate() {
                if let Err(e) = part.add() {
                    // All of it or none of it.
                    parts[..i].iter().for_each(|p| drop(p.remove()));
                    self.drop_unused_launcher();
                    return Err(explain(part.path(), e));
                }
            }
            return Ok(());
        }
        let mut result = Ok(());
        for part in &parts {
            if let Err(e) = part.remove() {
                result = Err(format!("{} was not removed: {e}", part.path().display()));
            }
        }
        self.drop_unused_launcher();
        result
    }

    fn write_launcher(&self) -> io::Result<()> {
        let app = app_path();
        let app = app.to_string_lossy().replace('\'', r"'\''");
        let text = format!(
            "#!/bin/sh\n# {MARK}. File managers run this to find the app.\napp='{app}'\n\
             [ -x \"$app\" ] || app=$(command -v m4ssc0py) || exit 127\nexec \"$app\" \"$@\"\n"
        );
        replace(&self.launcher(), text.as_bytes(), true)
    }

    fn every_feature() -> impl Iterator<Item = (&'static str, Feature)> {
        ENTRIES
            .iter()
            .flat_map(|e| [(e.id, Feature::Takeover), (e.id, Feature::Menu)])
    }

    fn drop_unused_launcher(&self) {
        if !Self::every_feature().any(|(id, feature)| self.is_on(id, feature)) {
            let _ = fs::remove_file(self.launcher());
            // Only goes if nothing else is in it.
            let _ = fs::remove_dir(self.data.join("m4ssc0py"));
        }
    }

    /// Brings what is turned on up to date with this version of the app.
    fn refresh(&self) {
        let on: Vec<_> = Self::every_feature()
            .filter(|(id, feature)| self.is_on(id, *feature))
            .collect();
        if on.is_empty() {
            return;
        }
        // Keep the recorded app while it works, so trying another build changes nothing.
        let launcher = fs::read_to_string(self.launcher()).unwrap_or_default();
        let recorded = launcher
            .lines()
            .find_map(|l| l.strip_prefix("app='")?.strip_suffix('\''));
        if !recorded.is_some_and(|app| Path::new(&app.replace(r"'\''", "'")).is_file()) {
            let _ = self.write_launcher();
        }
        for (id, feature) in on {
            for part in self.parts(id, feature) {
                let _ = part.add();
            }
        }
    }

    fn remove_all(&self) -> Result<(), String> {
        let results: Vec<_> = Self::every_feature()
            .map(|(id, feature)| self.set(id, feature, false))
            .collect();
        results.into_iter().collect()
    }
}

const NAUTILUS_OLD: &str = "nautilus/extensions-3.0/libnautilus-python.so";
const NAUTILUS_NEW: &str = "nautilus/extensions-4/libnautilus-python.so";

/// Folders where distributions keep extensions.
fn library_exists(name: &str) -> bool {
    let mut roots = vec![PathBuf::from("/usr/lib"), "/usr/lib64".into()];
    let arch = std::env::consts::ARCH;
    roots.push(format!("/usr/lib/{arch}-linux-gnu").into());
    roots.iter().any(|root| root.join(name).exists())
}

fn program_exists(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

/// What must be installed before a feature can work.
fn blocked(id: &str, feature: Feature) -> Option<String> {
    let need = |library: &str, package: &str| {
        (!library_exists(library)).then(|| format!("Install the {package} package first."))
    };
    match (id, feature) {
        ("nemo", Feature::Takeover) => need("nemo/extensions-3.0/libnemo-python.so", "nemo-python"),
        ("nautilus", Feature::Takeover) if library_exists(NAUTILUS_OLD) => None,
        ("nautilus", Feature::Menu) if library_exists(NAUTILUS_OLD) => {
            Some("The menu entry needs Nautilus 43 or newer.".into())
        }
        ("nautilus", _) => need(NAUTILUS_NEW, "python3-nautilus (or nautilus-python)"),
        ("caja", _) => need("caja/extensions-2.0/libcaja-python.so", "python3-caja"),
        _ => None,
    }
}

pub fn list() -> Vec<Manager> {
    let Ok(place) = Place::of_user() else {
        return vec![];
    };
    let switch = |id, feature| {
        let on = place.is_on(id, feature);
        Switch {
            on,
            blocked: blocked(id, feature).filter(|_| !on),
        }
    };
    ENTRIES
        .iter()
        .map(|e| Manager {
            id: e.id,
            name: e.name,
            found: program_exists(e.program),
            takeover: switch(e.id, Feature::Takeover),
            menu: switch(e.id, Feature::Menu),
            note: e.note,
        })
        .collect()
}

pub fn set(id: &str, feature: Feature, on: bool) -> Result<(), String> {
    if let Some(why) = blocked(id, feature).filter(|_| on) {
        return Err(why);
    }
    Place::of_user()?.set(id, feature, on)
}

pub fn refresh() {
    if let Ok(place) = Place::of_user() {
        place.refresh();
    }
}

pub fn remove_all() -> Result<(), String> {
    Place::of_user()?.remove_all()
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
