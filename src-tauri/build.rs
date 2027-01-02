use std::{env, path::Path, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        native_plugins();
    }
    tauri_build::build()
}

/// Builds the plugins that go inside file managers. They are part of the app's own file, so an
/// AppImage can install them too.
fn native_plugins() {
    println!("cargo:rustc-check-cfg=cfg(has_qt6_plugin, has_thunar_module)");
    println!("cargo:rerun-if-env-changed=M4SSC0PY_REQUIRE_PLUGINS");
    println!("cargo:rerun-if-changed=integrations");
    println!("cargo:rerun-if-changed=build.rs");
    include(
        "has_thunar_module",
        "Thunar",
        "libgtk-3-dev",
        thunar_module(),
    );
    include(
        "has_qt6_plugin",
        "Dolphin and PCManFM-Qt",
        "qt6-base-dev",
        qt6_plugin(),
    );
}

fn include(cfg: &str, managers: &str, package: &str, result: Result<(), String>) {
    match result {
        Ok(()) => println!("cargo:rustc-cfg={cfg}"),
        // Most people who build the app don't have Qt, so only releases insist.
        Err(why) if env::var_os("M4SSC0PY_REQUIRE_PLUGINS").is_some() => {
            panic!("Ctrl+V for {managers} was not built: {why}")
        }
        Err(why) => println!(
            "cargo:warning=Built without Ctrl+V for {managers}: {}. Install {package} to include it.",
            why.lines().next().unwrap_or_default()
        ),
    }
}

fn run(command: &mut Command) -> Result<String, String> {
    let out = command
        .output()
        .map_err(|e| format!("{:?}: {e}", command.get_program()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().into())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into())
    }
}

fn check_target() -> Result<(), String> {
    if env::var("HOST") == env::var("TARGET") {
        Ok(())
    } else {
        Err("it can't be cross-compiled".into())
    }
}

fn thunar_module() -> Result<(), String> {
    check_target()?;
    let flags =
        run(Command::new("pkg-config").args(["--cflags", "--libs", "gtk+-3.0", "gmodule-2.0"]))?;
    run(Command::new("cc")
        .args(["-std=gnu11", "-O2", "-fPIC", "-shared", "-Wall", "-Wextra"])
        .arg("-fvisibility=hidden")
        .arg("integrations/thunar_paste.c")
        .arg("-o")
        .arg(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("thunar_paste.so"))
        .args(flags.split_whitespace())
        .arg("-ldl"))
    .map(drop)
}

fn qt6_plugin() -> Result<(), String> {
    check_target()?;
    let ask = |what: &str| run(Command::new("qmake6").args(["-query", what])).map(PathBuf::from);
    let headers = ask("QT_INSTALL_HEADERS")?;
    let source = Path::new("integrations/qt6_paste.cpp");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    run(Command::new(ask("QT_HOST_LIBEXECS")?.join("moc"))
        .arg(source)
        .arg("-o")
        .arg(out.join("qt6_paste.moc")))?;
    let mut build = Command::new("c++");
    build
        .args(["-std=c++17", "-O2", "-fPIC", "-shared", "-Wall", "-Wextra"])
        .args(["-fvisibility=hidden", "-DQT_NO_DEBUG", "-DQT_PLUGIN"])
        .arg("-I")
        .arg(&out)
        .arg("-I")
        .arg(&headers);
    for module in ["QtCore", "QtGui", "QtWidgets"] {
        build.arg("-I").arg(headers.join(module));
    }
    build
        .arg(source)
        .arg("-o")
        .arg(out.join("qt6_paste.so"))
        .arg("-L")
        .arg(ask("QT_INSTALL_LIBS")?)
        .args(["-lQt6Widgets", "-lQt6Gui", "-lQt6Core", "-ldl"]);
    run(&mut build).map(drop)
}
