//! Linux has no common hook for pasting, so each file manager gets its own small extension.
//! They all run one launcher script at a fixed place, because the app itself can move: an
//! AppImage is wherever the user keeps it.

mod ini;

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
/// Built by build.rs for Dolphin and PCManFM-Qt.
#[cfg(has_qt6_plugin)]
const QT6_PASTE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/qt6_paste.so"));
#[cfg(not(has_qt6_plugin))]
const QT6_PASTE: &[u8] = MARK.as_bytes();
#[cfg(has_thunar_module)]
const THUNAR_PASTE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/thunar_paste.so"));
#[cfg(not(has_thunar_module))]
const THUNAR_PASTE: &[u8] = MARK.as_bytes();
/// What Thunar calls our menu entry in its list of custom actions.
const THUNAR_ACTION: &str = "m4ssc0py-paste";
/// Keeps what an earlier file has set.
const GENERIC_PLUGINS: &str = "QT_QPA_GENERIC_PLUGINS=\
    \"${QT_QPA_GENERIC_PLUGINS:+$QT_QPA_GENERIC_PLUGINS,}m4ssc0py\"\n";
/// Dolphin's entry in the menu of applications. The one in the user's folder wins.
const DOLPHIN_ENTRY: &str = "applications/org.kde.dolphin.desktop";
const CAJA_MENU: &str = include_str!("../../integrations/caja_menu.py");

/// Where the user's files go. Tests point this somewhere else.
struct Place {
    data: PathBuf,
    config: PathBuf,
    /// Where distributions keep what every user gets, most important first.
    system: Vec<PathBuf>,
}

/// One thing that a feature adds to the system.
enum Part {
    /// A file that is entirely ours.
    File {
        path: PathBuf,
        data: Vec<u8>,
        executable: bool,
    },
    /// Values in a settings file that also has the user's own.
    Ini {
        path: PathBuf,
        section: &'static str,
        values: Vec<(&'static str, String)>,
    },
    /// Our module in the list that GTK 3 loads.
    GtkModule { path: PathBuf, module: String },
    /// Our action among the user's custom actions in Thunar.
    ThunarAction { path: PathBuf, xml: String },
}

const GTK_LIST: (&str, &str) = ("Settings", "gtk-modules");

/// The modules in GTK's settings, without ours.
fn other_modules<'a>(text: &'a str, module: &str) -> Vec<&'a str> {
    let list = ini::get(text, GTK_LIST.0, GTK_LIST.1).unwrap_or_default();
    let names = list.split(':').map(str::trim);
    names.filter(|m| !m.is_empty() && *m != module).collect()
}

/// The list that applies to users who have none of their own.
fn system_modules() -> String {
    let text = fs::read_to_string("/etc/gtk-3.0/settings.ini").unwrap_or_default();
    ini::get(&text, GTK_LIST.0, GTK_LIST.1)
        .unwrap_or_default()
        .to_string()
}

/// Cuts our action out of Thunar's list, with the line breaks around it.
fn without_action(text: &str) -> Option<String> {
    let id = text.find(&format!("<unique-id>{THUNAR_ACTION}</unique-id>"))?;
    let start = text[..id].rfind("<action>")?;
    let end = id + text[id..].find("</action>")? + "</action>".len();
    let end = end + usize::from(text[end..].starts_with('\n'));
    Some(format!("{}{}", &text[..start], &text[end..]))
}

/// A menu entry that starts the same program with our folder of Qt plugins. The command stands on
/// its own, so the program still starts if our files are gone.
fn with_plugins(entry: &str, plugins: &Path) -> String {
    let dir = plugins.to_string_lossy().replace('\'', r"'\''");
    let script = format!(
        "export QT_PLUGIN_PATH='{dir}'\"${{QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}}\"; exec \"$0\" \"$@\""
    );
    // The command is quoted once for its arguments, and then once more as a value in the file.
    let mut quoted = String::new();
    for c in script.chars() {
        match c {
            '"' | '`' | '$' => quoted.extend([r"\\", &c.to_string()]),
            '\\' => quoted.push_str(r"\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    let lines = entry.lines().map(|line| match line.strip_prefix("Exec=") {
        Some(command) => format!("Exec=sh -c \"{quoted}\" {command}\n"),
        None => format!("{line}\n"),
    });
    format!(
        "# {MARK}. Lets Dolphin find the plugin for Ctrl+V.\n{}",
        lines.collect::<String>()
    )
}

impl Part {
    fn file(path: PathBuf, data: impl Into<Vec<u8>>) -> Part {
        Part::File {
            path,
            data: data.into(),
            executable: false,
        }
    }

    fn is_on(&self) -> bool {
        match self {
            Part::File { path, .. } => is_ours(path),
            Part::Ini {
                path,
                section,
                values,
            } => {
                let text = fs::read_to_string(path).unwrap_or_default();
                let mut values = values.iter();
                values.all(|(key, value)| ini::get(&text, section, key) == Some(value))
            }
            Part::GtkModule { path, module } => {
                let text = fs::read_to_string(path).unwrap_or_default();
                let list = ini::get(&text, GTK_LIST.0, GTK_LIST.1).unwrap_or_default();
                list.split(':').any(|m| m == module)
            }
            Part::ThunarAction { path, .. } => {
                fs::read_to_string(path).is_ok_and(|text| without_action(&text).is_some())
            }
        }
    }

    fn add(&self) -> io::Result<()> {
        match self {
            Part::File {
                path,
                data,
                executable,
            } => {
                if path.exists() && !is_ours(path) {
                    return Err(io::Error::other("a file of yours is already there"));
                }
                replace(path, data, *executable)
            }
            Part::Ini {
                path,
                section,
                values,
            } => {
                let mut text = read_or_empty(path)?;
                for (key, value) in values {
                    match ini::get(&text, section, key) {
                        Some(now) if now == value => {}
                        Some(_) => return Err(io::Error::other(format!("it already sets {key}"))),
                        None => text = ini::add(&text, section, key, value),
                    }
                }
                replace(path, text.as_bytes(), false)
            }
            Part::GtkModule { path, module } => {
                let text = read_or_empty(path)?;
                // The user's list replaces the system's, so start from that one.
                let system = system_modules();
                let mut list = match ini::get(&text, GTK_LIST.0, GTK_LIST.1) {
                    Some(_) => other_modules(&text, module),
                    None => system.split(':').filter(|m| !m.is_empty()).collect(),
                };
                list.push(module);
                let text = ini::set(&text, GTK_LIST.0, GTK_LIST.1, &list.join(":"));
                replace(path, text.as_bytes(), false)
            }
            Part::ThunarAction { path, xml } => {
                let mut text = read_or_empty(path)?;
                if text.trim().is_empty() {
                    // The user's list replaces the system's, so start from that one.
                    text = fs::read_to_string("/etc/xdg/Thunar/uca.xml").unwrap_or_else(|_| {
                        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n</actions>\n".into()
                    });
                }
                let text = without_action(&text).unwrap_or(text);
                let end = text
                    .rfind("</actions>")
                    .ok_or_else(|| io::Error::other("it is not a list of actions"))?;
                let text = format!("{}{xml}\n{}", &text[..end], &text[end..]);
                replace(path, text.as_bytes(), false)
            }
        }
    }

    fn remove(&self) -> io::Result<()> {
        match self {
            Part::File { path, .. } if is_ours(path) => fs::remove_file(path),
            Part::File { .. } => Ok(()),
            Part::Ini {
                path,
                section,
                values,
            } => {
                let old = read_or_empty(path)?;
                let mut text = old.clone();
                for (key, value) in values {
                    if ini::get(&text, section, key) == Some(value) {
                        text = ini::remove(&text, section, key);
                    }
                }
                match text.trim().is_empty() {
                    true if old.is_empty() => Ok(()),
                    true => fs::remove_file(path),
                    false => replace(path, text.as_bytes(), false),
                }
            }
            Part::GtkModule { path, module } => {
                if !self.is_on() {
                    return Ok(());
                }
                let old = read_or_empty(path)?;
                let list = other_modules(&old, module).join(":");
                let text = match list.as_str() {
                    list if list.is_empty() || list == system_modules() => {
                        ini::remove(&old, GTK_LIST.0, GTK_LIST.1)
                    }
                    list => ini::set(&old, GTK_LIST.0, GTK_LIST.1, list),
                };
                match text.trim() {
                    "" => fs::remove_file(path),
                    _ => replace(path, text.as_bytes(), false),
                }
            }
            Part::ThunarAction { path, .. } => match without_action(&read_or_empty(path)?) {
                Some(text) => replace(path, text.as_bytes(), false),
                None => Ok(()),
            },
        }
    }

    fn path(&self) -> &Path {
        match self {
            Part::File { path, .. }
            | Part::Ini { path, .. }
            | Part::GtkModule { path, .. }
            | Part::ThunarAction { path, .. } => path,
        }
    }
}

/// A file that doesn't exist is empty, but one that can't be read must not be overwritten.
fn read_or_empty(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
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
    Entry {
        id: "dolphin",
        name: "Dolphin",
        program: "dolphin",
        note:
            "Close every Dolphin window to apply Ctrl+V. If you start Dolphin from a terminal or a \
               keyboard shortcut, log out and back in.",
    },
    Entry {
        id: "thunar",
        name: "Thunar",
        program: "thunar",
        note: "Close every Thunar window and run thunar -q to apply.",
    },
    Entry {
        id: "pcmanfm-qt",
        name: "PCManFM-Qt",
        program: "pcmanfm-qt",
        note: "Log out and back in to apply Ctrl+V.",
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
        let system = std::env::var_os("XDG_DATA_DIRS").filter(|d| !d.is_empty());
        let system = system.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        Ok(Place {
            data: find("XDG_DATA_HOME", ".local/share")?,
            config: find("XDG_CONFIG_HOME", ".config")?,
            system: std::env::split_paths(&system).collect(),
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
                CAJA_MENU,
            )],
            ("dolphin", Feature::Takeover) => {
                let dir = self.data.join("m4ssc0py/qt6");
                let quoted = dir.to_string_lossy().replace('\'', r"'\''");
                vec![
                    Part::file(dir.join("kf6/overlayicon/m4ssc0py.so"), QT6_PASTE),
                    // Plasma runs this at login.
                    Part::file(
                        self.config.join("plasma-workspace/env/m4ssc0py.sh"),
                        format!(
                            "# {MARK}. Lets Dolphin find the plugin for Ctrl+V.\n\
                             export QT_PLUGIN_PATH='{quoted}'\"${{QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}}\"\n"
                        ),
                    ),
                    self.session_variables("dolphin", &dir, ""),
                ]
            }
            ("dolphin", Feature::Menu) => vec![Part::File {
                path: self.data.join("kio/servicemenus/m4ssc0py-paste.desktop"),
                data: format!(
                    "# {MARK}\n[Desktop Entry]\nType=Service\nMimeType=inode/directory;\n\
                     Actions=paste\nX-KDE-Priority=TopLevel\n\n[Desktop Action paste]\n\
                     Name=Paste with m4ssc0py\nIcon=edit-paste\nExec={} %f\n",
                    self.menu_command()
                )
                .into(),
                // KDE ignores the ones that are not.
                executable: true,
            }],
            ("thunar", Feature::Takeover) => {
                let module = self.data.join("m4ssc0py/thunar_paste.so");
                vec![
                    Part::file(module.clone(), THUNAR_PASTE),
                    Part::GtkModule {
                        path: self.config.join("gtk-3.0/settings.ini"),
                        module: module.to_string_lossy().into_owned(),
                    },
                ]
            }
            ("thunar", Feature::Menu) => {
                let command = self.menu_command();
                let command = command.replace('&', "&amp;").replace('<', "&lt;");
                vec![Part::ThunarAction {
                    path: self.config.join("Thunar/uca.xml"),
                    xml: format!(
                        "<action>\n\t<icon>edit-paste</icon>\n\t<name>Paste with m4ssc0py</name>\n\t\
                         <unique-id>{THUNAR_ACTION}</unique-id>\n\t<command>{command} %f</command>\n\t\
                         <description>Copy or move the files on the clipboard here</description>\n\t\
                         <patterns>*</patterns>\n\t<directories/>\n</action>"
                    ),
                }]
            }
            ("pcmanfm-qt", Feature::Takeover) => {
                let dir = self.data.join("m4ssc0py/qt6");
                let path = ini::quote(&dir.to_string_lossy());
                vec![
                    Part::file(dir.join("generic/m4ssc0py.so"), QT6_PASTE),
                    self.session_variables("pcmanfm-qt", &dir, GENERIC_PLUGINS),
                    // LXQt gives these to every program it starts.
                    Part::Ini {
                        path: self.config.join("lxqt/session.conf"),
                        section: "Environment",
                        values: vec![
                            ("QT_PLUGIN_PATH", path),
                            ("QT_QPA_GENERIC_PLUGINS", "m4ssc0py".into()),
                        ],
                    },
                ]
            }
            ("pcmanfm-qt", Feature::Menu) => vec![Part::file(
                self.data
                    .join("file-manager/actions/m4ssc0py-paste.desktop"),
                format!(
                    "# {MARK}\n[Desktop Entry]\nType=Action\nName=Paste with m4ssc0py\n\
                     Icon=edit-paste\nProfiles=paste;\n\n[X-Action-Profile paste]\n\
                     MimeTypes=inode/directory;\nExec={} %f\n",
                    self.menu_command()
                ),
            )],
            _ => vec![],
        }
    }

    /// Variables for programs started by desktops that run under systemd.
    fn session_variables(&self, name: &str, plugins: &Path, more: &str) -> Part {
        Part::file(
            self.config
                .join(format!("environment.d/60-m4ssc0py-{name}.conf")),
            format!(
                "# {MARK}\nQT_PLUGIN_PATH=\"{}${{QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}}\"\n{more}",
                plugins.display()
            ),
        )
    }

    /// Starts Dolphin with our plugin from the menu of applications and for opening folders. The
    /// variables set at login only count after the next one, and only on some desktops. Without
    /// them Dolphin pastes by itself and nothing says why.
    ///
    /// This is not one of the `parts`: Ctrl+V can work without it, and an entry that the user
    /// made is no reason to refuse the switch.
    fn update_dolphin_entry(&self) {
        let entry = self.data.join(DOLPHIN_ENTRY);
        let original = self.system.iter().map(|dir| dir.join(DOLPHIN_ENTRY));
        let original = original
            .filter(|path| *path != entry)
            .find_map(|path| fs::read_to_string(path).ok());
        let on = self.is_on("dolphin", Feature::Takeover);
        // Without the original there is no Dolphin to start.
        let _ = match original.filter(|_| on) {
            Some(text) => {
                let plugins = self.data.join("m4ssc0py/qt6");
                Part::file(entry, with_plugins(&text, &plugins)).add()
            }
            None => Part::file(entry, "").remove(),
        };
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
            self.update_dolphin_entry();
            return Ok(());
        }
        let mut result = Ok(());
        for part in &parts {
            if let Err(e) = part.remove() {
                result = Err(format!("{} was not removed: {e}", part.path().display()));
            }
        }
        self.update_dolphin_entry();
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
        }
        // Each goes only if nothing else is in it.
        for dir in ["qt6/kf6/overlayicon", "qt6/kf6", "qt6/generic", "qt6", ""] {
            let _ = fs::remove_dir(self.data.join("m4ssc0py").join(dir));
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
        // A build without a plugin must not replace the one that another build installed.
        for (id, feature) in on.into_iter().filter(|(id, f)| left_out(id, *f).is_none()) {
            for part in self.parts(id, feature) {
                let _ = part.add();
            }
        }
        self.update_dolphin_entry();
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

/// Features whose plugin could not be built with this app.
fn left_out(id: &str, feature: Feature) -> Option<String> {
    match (id, feature) {
        ("thunar", Feature::Takeover) if cfg!(not(has_thunar_module)) => {
            Some("This build of m4ssc0py was made without the Thunar module.".into())
        }
        ("dolphin" | "pcmanfm-qt", Feature::Takeover) if cfg!(not(has_qt6_plugin)) => {
            Some("This build of m4ssc0py was made without the Qt 6 plugin.".into())
        }
        _ => None,
    }
}

/// What must be installed before a feature can work.
fn blocked(id: &str, feature: Feature, library_exists: impl Fn(&str) -> bool) -> Option<String> {
    let need = |library: &str, package: &str| {
        (!library_exists(library)).then(|| format!("Install the {package} package first."))
    };
    match (id, feature) {
        _ if left_out(id, feature).is_some() => left_out(id, feature),
        ("nemo", Feature::Takeover) => need("nemo/extensions-3.0/libnemo-python.so", "nemo-python"),
        ("nautilus", Feature::Takeover) if library_exists(NAUTILUS_OLD) => None,
        ("nautilus", Feature::Menu) if library_exists(NAUTILUS_OLD) => {
            Some("The menu entry needs Nautilus 43 or newer.".into())
        }
        ("nautilus", _) => need(NAUTILUS_NEW, "python3-nautilus (or nautilus-python)"),
        ("caja", _) => need("caja/extensions-2.0/libcaja-python.so", "python3-caja"),
        // Dolphin's own library, because a system can have Qt 6 and a Dolphin that uses Qt 5.
        ("dolphin", Feature::Takeover) if !library_exists("libdolphinprivate.so.6") => {
            Some("Ctrl+V needs a Dolphin that uses Qt 6 (version 24.02 or newer).".into())
        }
        ("pcmanfm-qt", Feature::Takeover) if !library_exists("qt6/plugins") => {
            Some("Only versions that use Qt 6 are supported.".into())
        }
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
            blocked: blocked(id, feature, library_exists).filter(|_| !on),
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
    if let Some(why) = blocked(id, feature, library_exists).filter(|_| on) {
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
