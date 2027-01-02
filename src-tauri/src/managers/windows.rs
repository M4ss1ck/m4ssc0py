//! On Windows a small background process watches for Ctrl+V (see `agent`), started at login
//! from the user's own registry. Nothing is loaded into Explorer.

mod agent;
mod folder;

use super::{Feature, Manager, Switch};
use crate::paste::app_path;
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR},
        System::Registry::{
            RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER,
            REG_SZ, RRF_RT_REG_SZ,
        },
    },
};

pub use agent::{run as run_agent, stop as stop_agent};

const VALUE: &str = "m4ssc0py paste";
const MENU_KEYS: [&str; 2] = [
    r"Directory\Background\shell\m4ssc0py",
    r"DesktopBackground\Shell\m4ssc0py",
];

/// Where settings go under the current user. Tests use a key of their own.
struct Place {
    run: String,
    classes: String,
}

fn check(result: WIN32_ERROR) -> Result<(), String> {
    match result.ok() {
        Ok(()) => Ok(()),
        Err(_) if result == ERROR_FILE_NOT_FOUND => Ok(()),
        Err(e) => Err(format!("The registry was not changed: {}", e.message())),
    }
}

fn write(key: &str, name: &str, text: &str) -> Result<(), String> {
    let data: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the size given is the size of the buffer, in bytes.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    })
}

fn exists(key: &str, name: &str) -> bool {
    // SAFETY: only asks whether the value is there, so no buffer is passed.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

impl Place {
    fn of_user() -> Place {
        Place {
            run: r"Software\Microsoft\Windows\CurrentVersion\Run".into(),
            classes: r"Software\Classes".into(),
        }
    }

    fn is_on(&self, feature: Feature) -> bool {
        match feature {
            Feature::Takeover => exists(&self.run, VALUE),
            Feature::Menu => MENU_KEYS
                .iter()
                .all(|key| exists(&format!(r"{}\{key}\command", self.classes), "")),
        }
    }

    fn add(&self, feature: Feature) -> Result<(), String> {
        let app = app_path();
        let app = app.display();
        match feature {
            Feature::Takeover => write(&self.run, VALUE, &format!("\"{app}\" --paste-agent")),
            Feature::Menu => MENU_KEYS.iter().try_for_each(|key| {
                let key = format!(r"{}\{key}", self.classes);
                write(&key, "", "Paste with m4ssc0py")?;
                write(&key, "Icon", &format!("\"{app}\""))?;
                let command = format!("\"{app}\" --notify --paste-into \"%V\"");
                write(&format!(r"{key}\command"), "", &command)
            }),
        }
    }

    fn remove(&self, feature: Feature) -> Result<(), String> {
        // SAFETY: plain calls with strings that outlive them. Only our own names are deleted.
        unsafe {
            match feature {
                Feature::Takeover => check(RegDeleteKeyValueW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(&self.run),
                    &HSTRING::from(VALUE),
                )),
                Feature::Menu => MENU_KEYS
                    .iter()
                    .map(|key| {
                        let key = HSTRING::from(format!(r"{}\{key}", self.classes));
                        check(RegDeleteTreeW(HKEY_CURRENT_USER, &key))
                    })
                    .fold(Ok(()), Result::and),
            }
        }
    }
}

pub fn list() -> Vec<Manager> {
    let place = Place::of_user();
    let switch = |feature| Switch {
        on: place.is_on(feature),
        blocked: None,
    };
    vec![Manager {
        id: "explorer",
        name: "File Explorer",
        found: true,
        takeover: switch(Feature::Takeover),
        menu: switch(Feature::Menu),
        note: "New, and not tested on a real Windows yet. Ctrl+V covers folder windows, tabs, the \
               desktop and file dialogs. It runs a small helper from login on. Programs run as \
               administrator keep the normal paste. On Windows 11 the menu entry is under Show \
               more options.",
    }]
}

pub fn set(id: &str, feature: Feature, on: bool) -> Result<(), String> {
    if id != "explorer" {
        return Err("m4ssc0py doesn't support that.".into());
    }
    let place = Place::of_user();
    if !on {
        if feature == Feature::Takeover {
            agent::stop();
        }
        return place.remove(feature);
    }
    let result = place.add(feature).and_then(|()| match feature {
        Feature::Takeover => agent::start(),
        Feature::Menu => Ok(()),
    });
    if result.is_err() {
        let _ = place.remove(feature);
    }
    result
}

/// Starts the helper if it should be running, for example after an update stopped it.
pub fn refresh() {
    if Place::of_user().is_on(Feature::Takeover) {
        let _ = agent::start();
    }
}

pub fn remove_all() -> Result<(), String> {
    agent::stop();
    let place = Place::of_user();
    let (a, b) = (place.remove(Feature::Takeover), place.remove(Feature::Menu));
    a.and(b)
}

const STOP_EVENT: PCWSTR = w!("Local\\m4ssc0py-paste-agent-stop");
const AGENT_MUTEX: PCWSTR = w!("Local\\m4ssc0py-paste-agent");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_turn_on_and_off() {
        let root = format!(r"Software\m4ssc0py-test-{}", std::process::id());
        let place = Place {
            run: format!(r"{root}\Run"),
            classes: format!(r"{root}\Classes"),
        };
        write(&place.run, "other program", "kept").unwrap();
        for feature in [Feature::Takeover, Feature::Menu] {
            assert!(!place.is_on(feature));
            place.add(feature).unwrap();
            assert!(place.is_on(feature));
            place.remove(feature).unwrap();
            assert!(!place.is_on(feature));
            // Turning off twice is fine.
            place.remove(feature).unwrap();
        }
        assert!(exists(&place.run, "other program"));
        // SAFETY: the key was made by this test.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root)) };
    }
}
