//! End-to-end tests: build fake AppImages, run the real binary against a
//! temporary home directory, and run the installed launcher.
//!
//! Linux only. Every test uses its own temporary `HOME`; nothing touches the
//! real `~/.local`.
#![cfg(unix)]

#[path = "../src/fixture.rs"]
mod fixture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

struct Sandbox {
    _tmp: TempDir,
    home: PathBuf,
    downloads: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let downloads = tmp.path().join("downloads");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&downloads).unwrap();
        Self {
            _tmp: tmp,
            home,
            downloads,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_app_image_installer"))
            .args(args)
            .env("HOME", &self.home)
            .env_remove("XDG_DATA_HOME")
            .env(
                "PATH",
                format!("{}:/usr/local/bin:/usr/bin:/bin", self.bin().display()),
            )
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{args:?} failed:\n{text}");
        text
    }

    fn fails(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "{args:?} should fail with exit code 1:\n{text}"
        );
        text
    }

    fn apps(&self) -> PathBuf {
        self.home.join(".local/share/appimages")
    }

    fn bin(&self) -> PathBuf {
        self.home.join(".local/bin")
    }

    fn applications(&self) -> PathBuf {
        self.home.join(".local/share/applications")
    }

    fn appimage(&self, file: &str, version: &str) -> String {
        let path = self.downloads.join(file);
        fixture::standard_app(version).write(&path);
        path.to_str().unwrap().to_string()
    }

    /// Names in the apps directory, including hidden leftovers.
    fn apps_entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.apps())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn run_launcher(path: &Path, arg: &str) -> String {
    let output = Command::new(path).arg(arg).output().unwrap();
    assert!(
        output.status.success(),
        "launcher failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
}

#[test]
fn install_update_uninstall_round_trip() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.bin()).unwrap();
    fs::write(sb.bin().join("unrelated"), "keep me").unwrap();

    // Install.
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    let out = sb.ok(&["install", &v1]);
    assert!(out.contains("Installed testapp (1.0)"), "{out}");

    let app_dir = sb.apps().join("testapp");
    let launcher = sb.bin().join("testapp");
    let desktop = sb.applications().join("appimage-testapp.desktop");

    assert!(app_dir.join("AppRun").is_file());
    assert!(app_dir.join(".app-image-installer").is_file());
    assert_eq!(
        mode(&app_dir.join("usr/bin/suid-helper")),
        0o755,
        "setuid bit dropped"
    );
    assert_eq!(
        fs::read_link(app_dir.join("usr/escape")).unwrap(),
        PathBuf::from("../../../../../../../../etc/passwd"),
        "symlinks are copied, not followed"
    );
    assert_eq!(mode(&launcher), 0o755);
    assert_eq!(run_launcher(&launcher, "arg"), "hello-1.0 arg\n");

    let entry = fs::read_to_string(&desktop).unwrap();
    let l = launcher.display();
    assert!(entry.contains(&format!("\nExec={l} %U\n")), "{entry}");
    assert!(entry.contains(&format!("\nExec={l} --second\n")), "{entry}");
    assert!(
        entry.contains(&format!("\nIcon={}\n", app_dir.join("test.png").display())),
        "{entry}"
    );
    assert!(entry.contains("\nStartupWMClass=test\n"), "{entry}");
    assert!(
        entry.contains("\nX-AppImage-Installer-App=testapp\n"),
        "{entry}"
    );
    assert!(entry.contains("\nName=Test App\n"), "{entry}");

    let out = sb.ok(&["list"]);
    assert!(out.contains("testapp") && out.contains("1.0"), "{out}");

    // Update.
    let v2 = sb.appimage("TestApp-2.0-x86_64.AppImage", "2.0");
    let out = sb.ok(&["update", "testapp", &v2]);
    assert!(out.contains("Updated testapp from 1.0 to 2.0"), "{out}");
    assert_eq!(run_launcher(&launcher, "x"), "hello-2.0 x\n");
    assert_eq!(
        sb.apps_entries(),
        vec!["testapp"],
        "no staging or old directories left"
    );
    assert!(
        fs::read_to_string(&desktop)
            .unwrap()
            .contains("X-AppImage-Version=2.0")
    );
    assert!(sb.ok(&["list"]).contains("2.0"));

    // Uninstall.
    let out = sb.ok(&["uninstall", "testapp", "--yes"]);
    assert!(out.contains("Removed testapp."), "{out}");
    assert!(!app_dir.exists());
    assert!(!launcher.exists());
    assert!(!desktop.exists());
    assert_eq!(sb.apps_entries(), Vec::<String>::new());
    assert_eq!(
        fs::read_to_string(sb.bin().join("unrelated")).unwrap(),
        "keep me"
    );
    assert!(sb.ok(&["list"]).contains("none installed"));
}

#[test]
fn reinstall_needs_force() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", &v1]);
    let out = sb.fails(&["install", &v1]);
    assert!(out.contains("already installed"), "{out}");
    sb.ok(&["install", "--force", &v1]);
    assert_eq!(sb.apps_entries(), vec!["testapp"]);
}

#[test]
fn never_replaces_an_app_directory_it_did_not_create() {
    let sb = Sandbox::new();
    let foreign = sb.apps().join("testapp");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("precious"), "data").unwrap();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");

    let out = sb.fails(&["install", "--force", &v1]);
    assert!(
        out.contains("wasn't installed by app_image_installer"),
        "{out}"
    );
    let out = sb.fails(&["uninstall", "testapp", "--yes"]);
    assert!(
        out.contains("wasn't installed by app_image_installer"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(foreign.join("precious")).unwrap(),
        "data"
    );
}

#[test]
fn foreign_bin_file_needs_force() {
    let sb = Sandbox::new();
    fs::create_dir_all(sb.bin()).unwrap();
    let launcher = sb.bin().join("testapp");
    fs::write(&launcher, "#!/bin/sh\necho mine\n").unwrap();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");

    let out = sb.fails(&["install", &v1]);
    assert!(
        out.contains("wasn't created by app_image_installer"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(&launcher).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
    assert!(
        !sb.apps().join("testapp").exists(),
        "nothing installed after a failed preflight"
    );

    sb.ok(&["install", "--force", &v1]);
    assert_eq!(run_launcher(&launcher, "y"), "hello-1.0 y\n");
}

#[test]
fn uninstall_leaves_files_that_were_replaced_by_the_user() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", &v1]);
    let launcher = sb.bin().join("testapp");
    fs::write(&launcher, "#!/bin/sh\necho user script\n").unwrap();

    let out = sb.ok(&["list"]);
    assert!(out.contains("command replaced"), "{out}");
    let out = sb.ok(&["uninstall", "testapp", "--yes"]);
    assert!(out.contains("leaving it"), "{out}");
    assert_eq!(
        fs::read_to_string(&launcher).unwrap(),
        "#!/bin/sh\necho user script\n"
    );
    assert!(!sb.apps().join("testapp").exists());
}

#[test]
fn dry_run_changes_nothing() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    let out = sb.ok(&["--dry-run", "install", &v1]);
    assert!(
        out.contains("Would install TestApp-1.0-x86_64.AppImage as `testapp`"),
        "{out}"
    );
    assert!(out.contains("Version:    1.0"), "{out}");
    assert!(!sb.home.join(".local").exists());

    sb.ok(&["install", &v1]);
    let launcher_before = fs::read(sb.bin().join("testapp")).unwrap();
    sb.ok(&["uninstall", "testapp", "--dry-run"]);
    assert!(sb.apps().join("testapp").exists());
    assert_eq!(fs::read(sb.bin().join("testapp")).unwrap(), launcher_before);
}

#[test]
fn no_desktop_and_custom_name() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", "--no-desktop", "--name", "my-tool", &v1]);
    assert_eq!(
        run_launcher(&sb.bin().join("my-tool"), "z"),
        "hello-1.0 z\n"
    );
    assert!(!sb.applications().join("appimage-my-tool.desktop").exists());

    // An update keeps the app without a menu entry.
    let v2 = sb.appimage("TestApp-2.0-x86_64.AppImage", "2.0");
    sb.ok(&["update", "my-tool", &v2]);
    assert!(
        !sb.applications().exists() || !sb.applications().join("appimage-my-tool.desktop").exists()
    );
    assert!(
        sb.fails(&["install", "--name", "a/b", &v1])
            .contains("contains '/'")
    );
}

#[test]
fn force_reinstall_without_desktop_removes_the_old_entry() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", &v1]);
    let desktop = sb.applications().join("appimage-testapp.desktop");
    assert!(desktop.exists());
    sb.ok(&["install", "--force", "--no-desktop", &v1]);
    assert!(!desktop.exists());
}

#[test]
fn remove_source_deletes_the_appimage() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", "--remove-source", &v1]);
    assert!(!Path::new(&v1).exists());
}

#[test]
fn uninstall_without_a_terminal_needs_yes() {
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    sb.ok(&["install", &v1]);
    let out = sb.fails(&["uninstall", "testapp"]);
    assert!(out.contains("--yes"), "{out}");
    assert!(sb.apps().join("testapp").exists());
}

#[test]
fn generates_a_desktop_entry_when_the_appimage_has_none() {
    let sb = Sandbox::new();
    let path = sb.downloads.join("Bare-0.1.AppImage");
    fixture::Fixture::new()
        .file("AppRun", "#!/bin/sh\necho bare\n", 0o755)
        .file("bare.png", fixture::PNG, 0o644)
        .symlink(".DirIcon", "bare.png")
        .write(&path);
    let out = sb.ok(&["install", path.to_str().unwrap()]);
    assert!(out.contains("no usable desktop entry"), "{out}");
    let entry = fs::read_to_string(sb.applications().join("appimage-bare.desktop")).unwrap();
    assert!(entry.contains("\nName=bare\n"), "{entry}");
    assert!(
        entry.contains(&format!(
            "\nIcon={}\n",
            sb.apps().join("bare/bare.png").display()
        )),
        "{entry}"
    );
}

#[test]
fn rejects_files_that_are_not_appimages() {
    let sb = Sandbox::new();
    let path = sb.downloads.join("notes.AppImage");
    fs::write(&path, "just text").unwrap();
    let out = sb.fails(&["install", path.to_str().unwrap()]);
    assert!(out.contains("isn't a usable AppImage"), "{out}");
    assert!(!sb.apps().exists() || sb.apps_entries().is_empty());

    let out = sb.fails(&[
        "install",
        sb.downloads.join("missing.AppImage").to_str().unwrap(),
    ]);
    assert!(out.contains("can't open"), "{out}");
}

#[test]
fn appimage_without_apprun_is_rejected_and_cleaned_up() {
    let sb = Sandbox::new();
    let path = sb.downloads.join("Broken-1.0.AppImage");
    fixture::Fixture::new()
        .file("readme", "no entry point", 0o644)
        .write(&path);
    let out = sb.fails(&["install", path.to_str().unwrap()]);
    assert!(out.contains("no AppRun"), "{out}");
    assert_eq!(
        sb.apps_entries(),
        Vec::<String>::new(),
        "staging directory removed"
    );
    assert!(!sb.bin().join("broken").exists());
}

#[test]
fn usage_errors_exit_with_2() {
    let sb = Sandbox::new();
    assert_eq!(sb.run(&["install"]).status.code(), Some(2));
    assert_eq!(sb.run(&["frobnicate"]).status.code(), Some(2));
}

#[test]
fn system_scope_without_root_is_refused() {
    if is_root() {
        return;
    }
    let sb = Sandbox::new();
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");
    let out = sb.fails(&["--system", "install", &v1]);
    assert!(out.contains("needs root"), "{out}");
    // A dry run works without root and writes nothing.
    let out = sb.ok(&["--system", "--dry-run", "install", &v1]);
    assert!(out.contains("/opt/appimages/testapp"), "{out}");
}

#[test]
fn system_scope_install_as_root() {
    if !is_root() {
        return;
    }
    let sb = Sandbox::new();
    let root = sb.home.join("system");
    let apps = root.join("opt/appimages");
    let bin = root.join("usr/local/bin");
    let applications = root.join("usr/local/share/applications");
    let dirs = [
        "--system",
        "--apps-dir",
        apps.to_str().unwrap(),
        "--bin-dir",
        bin.to_str().unwrap(),
        "--applications-dir",
        applications.to_str().unwrap(),
    ];
    let v1 = sb.appimage("TestApp-1.0-x86_64.AppImage", "1.0");

    sb.ok(&[&dirs[..], &["install", &v1]].concat());
    let app_dir = apps.join("testapp");
    assert_eq!(mode(&app_dir.join("usr/share/readonly")), 0o755);
    assert_eq!(mode(&app_dir.join("usr/share/readonly/data")), 0o444);
    assert_eq!(
        mode(&app_dir.join("usr/share/private")),
        0o644,
        "made readable by all users"
    );
    assert_eq!(
        mode(&app_dir.join("usr/bin/suid-helper")),
        0o755,
        "no setuid, even as root"
    );
    assert_eq!(run_launcher(&bin.join("testapp"), "s"), "hello-1.0 s\n");
    assert!(
        sb.ok(&[&dirs[..], &["list"]].concat())
            .contains("System-wide apps")
    );

    // A per-user command can't remove a system install.
    sb.fails(&[
        "uninstall",
        "testapp",
        "--yes",
        "--apps-dir",
        apps.to_str().unwrap(),
    ]);
    sb.ok(&[&dirs[..], &["uninstall", "testapp", "--yes"]].concat());
    assert!(!app_dir.exists());
}
