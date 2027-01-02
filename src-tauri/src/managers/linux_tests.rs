use super::*;
use std::collections::BTreeMap;
use std::process::Command;
use tempfile::TempDir;

fn place() -> (TempDir, Place) {
    let dir = tempfile::tempdir().unwrap();
    let place = Place {
        data: dir.path().join("data"),
        config: dir.path().join("config"),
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
        assert_eq!(files(dir.path()), BTreeMap::new(), "{id} {feature:?}");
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
