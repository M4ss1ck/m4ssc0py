use super::*;
use std::collections::BTreeMap;
use std::process::Command;
use tempfile::TempDir;

fn place() -> (TempDir, Place) {
    let dir = tempfile::tempdir().unwrap();
    let place = Place {
        data: dir.path().join("data"),
        config: dir.path().join("config"),
        system: vec![dir.path().join("system")],
    };
    (dir, place)
}

/// Every file under a folder, with its contents.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    found
}

#[test]
fn every_switch_turns_on_and_off_without_leftovers() {
    for (id, feature) in Place::every_feature() {
        let (dir, place) = place();
        assert!(!place.is_on(id, feature));
        place.set(id, feature, true).unwrap();
        assert!(place.is_on(id, feature), "{id} {feature:?}");
        assert!(place.launcher().is_file());
        place.set(id, feature, false).unwrap();
        assert!(!place.is_on(id, feature));
        let mut left = files(dir.path());
        // Thunar's list stays, as it would if the user had added and deleted an action there.
        left.remove(&place.config.join("Thunar/uca.xml"));
        assert_eq!(left, BTreeMap::new(), "{id} {feature:?}");
    }
}

#[test]
fn a_file_the_user_wrote_is_left_alone() {
    let (dir, place) = place();
    let path = place.parts("nemo", Feature::Takeover)[0]
        .path()
        .to_path_buf();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "mine").unwrap();
    assert!(place.set("nemo", Feature::Takeover, true).is_err());
    place.remove_all().unwrap();
    assert_eq!(files(dir.path()).len(), 1);
    assert_eq!(fs::read(&path).unwrap(), b"mine");
}

#[test]
fn the_launcher_goes_only_with_the_last_switch() {
    let (dir, place) = place();
    place.set("nemo", Feature::Takeover, true).unwrap();
    place.set("nemo", Feature::Menu, true).unwrap();
    place.set("nemo", Feature::Takeover, false).unwrap();
    assert!(place.launcher().is_file());
    place.remove_all().unwrap();
    assert_eq!(files(dir.path()), BTreeMap::new());
}

#[test]
fn the_launcher_runs_the_app_and_fails_cleanly_without_it() {
    let (dir, place) = place();
    place.set("nemo", Feature::Menu, true).unwrap();
    let run = || {
        Command::new(place.launcher())
            .arg("--version-of-nothing")
            .env("PATH", "/nowhere")
            .output()
            .unwrap()
    };
    // The app here is this test program, which refuses the argument.
    assert!(!run().status.success());
    let point_at = |app: &Path| {
        let text = format!("#!/bin/sh\n# {MARK}\napp='{}'\n", app.display());
        fs::write(place.launcher(), text).unwrap();
    };
    // An app that still exists is kept. One that was moved is replaced by the running app.
    let other = dir.path().join("other app");
    fs::write(&other, "").unwrap();
    point_at(&other);
    place.refresh();
    let text = || fs::read_to_string(place.launcher()).unwrap();
    assert!(text().contains("other app"));
    fs::remove_file(&other).unwrap();
    place.refresh();
    assert!(text().contains(app_path().to_str().unwrap()));
    let missing = text().replace(app_path().to_str().unwrap(), "/gone");
    fs::write(place.launcher(), missing).unwrap();
    assert_eq!(run().status.code(), Some(127));
}

#[test]
fn refresh_updates_what_is_on_and_installs_nothing_else() {
    let (dir, place) = place();
    place.refresh();
    assert_eq!(files(dir.path()), BTreeMap::new());
    place.set("nemo", Feature::Takeover, true).unwrap();
    let path = place.parts("nemo", Feature::Takeover)[0]
        .path()
        .to_path_buf();
    fs::write(&path, format!("# {MARK}, an old version")).unwrap();
    place.refresh();
    assert!(fs::read_to_string(&path).unwrap().contains("def on_key"));
    assert!(!place.is_on("nemo", Feature::Menu));
}

#[test]
#[cfg(any(not(has_qt6_plugin), not(has_thunar_module)))]
fn a_build_without_a_plugin_keeps_the_installed_one() {
    let (_dir, place) = place();
    for id in ["dolphin", "thunar"] {
        if left_out(id, Feature::Takeover).is_none() {
            continue;
        }
        place.set(id, Feature::Takeover, true).unwrap();
        let parts = place.parts(id, Feature::Takeover);
        let plugin = parts[0].path();
        assert_eq!(plugin.extension().unwrap(), "so");
        let working = format!("a plugin that works, {MARK}");
        fs::write(plugin, &working).unwrap();
        place.refresh();
        assert_eq!(fs::read_to_string(plugin).unwrap(), working);
    }
}

/// The Python extensions have their own tests, which need nothing but Python.
#[test]
fn python_extensions() {
    let test = Path::new(env!("CARGO_MANIFEST_DIR")).join("integrations/test_paste.py");
    match Command::new("python3").arg("-B").arg(test).output() {
        Ok(out) => assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => eprintln!("skipped, no python3: {e}"),
    }
}

#[test]
fn the_session_file_keeps_what_the_user_has() {
    let (_dir, place) = place();
    let path = place.config.join("lxqt/session.conf");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mine = "[General]\nwindow_manager=openbox\n\n[Environment]\nTERM=qterminal\n";
    fs::write(&path, mine).unwrap();
    place.set("pcmanfm-qt", Feature::Takeover, true).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("TERM=qterminal") && text.contains("QT_QPA_GENERIC_PLUGINS=m4ssc0py"));
    place.set("pcmanfm-qt", Feature::Takeover, false).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), mine);

    // A value of the user's is not replaced, and nothing else stays behind.
    let theirs = "[Environment]\nQT_PLUGIN_PATH=/opt/mine\n";
    fs::write(&path, theirs).unwrap();
    assert!(place.set("pcmanfm-qt", Feature::Takeover, true).is_err());
    assert!(!place.data.join("m4ssc0py").exists());
    place.remove_all().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
}

#[test]
fn thunar_keeps_the_users_modules_and_actions() {
    let (_dir, place) = place();
    let mine = [
        (
            place.config.join("gtk-3.0/settings.ini"),
            "[Settings]\ngtk-modules=colorreload:decorations\ngtk-theme-name=X\n",
        ),
        (
            place.config.join("Thunar/uca.xml"),
            "<actions>\n<action>\n\t<unique-id>1</unique-id>\n</action>\n</actions>\n",
        ),
    ];
    for (path, text) in &mine {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    for feature in [Feature::Takeover, Feature::Menu] {
        place.set("thunar", feature, true).unwrap();
        // Turning on twice adds nothing twice.
        place.set("thunar", feature, true).unwrap();
    }
    let text = |i: usize| fs::read_to_string(&mine[i].0).unwrap();
    assert!(text(0).contains("gtk-modules=colorreload:decorations:/"));
    assert_eq!(text(0).matches("thunar_paste.so").count(), 1);
    assert_eq!(text(1).matches(THUNAR_ACTION).count(), 1);
    assert_eq!(text(1).matches("</action>").count(), 2);
    place.remove_all().unwrap();
    assert_eq!((text(0).as_str(), text(1).as_str()), (mine[0].1, mine[1].1));

    fs::write(&mine[1].0, "not a list").unwrap();
    assert!(place.set("thunar", Feature::Menu, true).is_err());
    assert_eq!(text(1), "not a list");
}

/// Dolphin's own menu entry, as distributions ship it, and where ours goes.
fn with_dolphin(place: &Place) -> (PathBuf, PathBuf) {
    let name = "applications/org.kde.dolphin.desktop";
    let system = place.system[0].join(name);
    fs::create_dir_all(system.parent().unwrap()).unwrap();
    let text = "[Desktop Entry]\nName=Dolphin\nName[es]=Delfín\nExec=dolphin %u\n\
                MimeType=inode/directory;\n\n[Desktop Action new]\nExec=dolphin --new-window\n";
    fs::write(&system, text).unwrap();
    (system, place.data.join(name))
}

/// Runs the first command of a menu entry the way desktops do, with `dolphin` replaced by a
/// script that prints what it was given.
fn start_from_menu(entry: &Path, bin: &Path, plugins: Option<&str>) -> String {
    use gtk::glib;
    fs::create_dir_all(bin).unwrap();
    let text = "#!/bin/sh\nprintf '%s|' \"$QT_PLUGIN_PATH\" \"$@\"\n";
    replace(&bin.join("dolphin"), text.as_bytes(), true).unwrap();
    let file = glib::KeyFile::new();
    file.load_from_file(entry, glib::KeyFileFlags::NONE)
        .unwrap();
    let exec = file.string("Desktop Entry", "Exec").unwrap();
    let args = glib::shell_parse_argv(exec.as_str()).unwrap();
    let args = args.iter().map(|a| match a.to_str().unwrap() {
        "%u" => "/a b/$HOME".into(),
        other => other.replace("%%", "%"),
    });
    let args: Vec<_> = args.collect();
    let mut command = Command::new(&args[0]);
    command.args(&args[1..]).env_remove("QT_PLUGIN_PATH");
    command.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    plugins.map(|p| command.env("QT_PLUGIN_PATH", p));
    String::from_utf8(command.output().unwrap().stdout).unwrap()
}

#[test]
fn dolphin_gets_the_plugin_without_a_new_login() {
    // Nothing sets variables at login for someone who has not logged out yet, or whose desktop
    // is neither Plasma nor started by systemd. Dolphin then pasted by itself, silently.
    let (dir, mut place) = place();
    place.data = dir.path().join(r#"it's 100% "my" $HOME `x` \data"#);
    let (_, entry) = with_dolphin(&place);
    place.set("dolphin", Feature::Takeover, true).unwrap();
    let plugins = place.data.join("m4ssc0py/qt6");
    assert!(plugins.join("kf6/overlayicon/m4ssc0py.so").is_file());
    let ours = plugins.to_str().unwrap();
    let bin = dir.path().join("bin");
    assert_eq!(
        start_from_menu(&entry, &bin, None),
        format!("{ours}|/a b/$HOME|")
    );
    assert_eq!(
        start_from_menu(&entry, &bin, Some("/theirs")),
        format!("{ours}:/theirs|/a b/$HOME|")
    );
    let text = fs::read_to_string(&entry).unwrap();
    assert!(text.contains("Name[es]=Delfín") && text.contains("MimeType=inode/directory;"));
    assert_eq!(text.matches("QT_PLUGIN_PATH=").count(), 2, "every action");
    place.set("dolphin", Feature::Takeover, false).unwrap();
    assert!(!entry.exists());
}

#[test]
fn dolphins_menu_entry_follows_the_system_and_the_user() {
    let (_dir, place) = place();
    let (system, entry) = with_dolphin(&place);
    place.set("dolphin", Feature::Takeover, true).unwrap();

    // Turned on by a version without the entry: still on, and gets it at the next start.
    fs::remove_file(&entry).unwrap();
    assert!(place.is_on("dolphin", Feature::Takeover));
    place.refresh();
    assert!(entry.is_file());

    // Dolphin was updated, then uninstalled.
    let newer = fs::read_to_string(&system).unwrap() + "X-New=1\n";
    fs::write(&system, newer).unwrap();
    place.refresh();
    assert!(fs::read_to_string(&entry).unwrap().contains("X-New=1"));
    fs::remove_file(&system).unwrap();
    place.refresh();
    assert!(!entry.exists());

    // An entry of the user's stays as it is, and doesn't stop the switch.
    with_dolphin(&place);
    fs::write(&entry, "mine").unwrap();
    place.refresh();
    place.set("dolphin", Feature::Takeover, true).unwrap();
    place.set("dolphin", Feature::Takeover, false).unwrap();
    assert_eq!(fs::read_to_string(&entry).unwrap(), "mine");
}

#[test]
#[cfg(has_qt6_plugin)]
fn dolphin_with_qt5_is_refused() {
    // Ubuntu 24.04: Qt 6 is installed, and Dolphin 23.08 doesn't use it.
    let ubuntu_24 = |name: &str| ["qt6/plugins", "libdolphinprivate.so.5"].contains(&name);
    assert!(blocked("dolphin", Feature::Takeover, ubuntu_24).is_some());
    assert!(blocked("dolphin", Feature::Menu, ubuntu_24).is_none());
    let newer = |name: &str| ["qt6/plugins", "libdolphinprivate.so.6"].contains(&name);
    assert!(blocked("dolphin", Feature::Takeover, newer).is_none());
}
