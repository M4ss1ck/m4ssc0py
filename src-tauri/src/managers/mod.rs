//! Turns the file manager integrations on and off.
//!
//! Everything is installed for the current user only, and turning a switch off removes exactly
//! what turning it on added.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as system;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as system;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    /// Ctrl+V goes to m4ssc0py.
    Takeover,
    /// An extra entry in the folder's right-click menu.
    Menu,
}

#[derive(Serialize)]
pub struct Switch {
    on: bool,
    /// Why it can't be turned on here, such as a missing package.
    blocked: Option<String>,
}

#[derive(Serialize)]
pub struct Manager {
    id: &'static str,
    name: &'static str,
    /// It is installed on this computer.
    found: bool,
    takeover: Switch,
    menu: Switch,
    /// What to know before using it: limits, and how to restart the file manager.
    note: &'static str,
}

#[cfg(windows)]
pub use self::windows::{run_agent, stop_agent};
#[cfg(any(target_os = "linux", windows))]
pub use system::{list, refresh, remove_all, set};

#[cfg(not(any(target_os = "linux", windows)))]
mod none {
    use super::{Feature, Manager};
    pub fn list() -> Vec<Manager> {
        vec![]
    }
    pub fn set(_: &str, _: Feature, _: bool) -> Result<(), String> {
        Err("No file manager is supported on this system.".into())
    }
    pub fn refresh() {}
    pub fn remove_all() -> Result<(), String> {
        Ok(())
    }
}
#[cfg(not(any(target_os = "linux", windows)))]
pub use none::{list, refresh, remove_all, set};
