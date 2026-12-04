//! Application-menu integration: the `.desktop` entry and its icon.
//!
//! The AppImage's own desktop entry is rewritten rather than generated, so
//! translations, categories, MIME types, and actions are kept. Only the keys
//! that must point at the installed copy are changed (see [`rewrite`]). The
//! file is parsed line by line and every other line is written back unchanged.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};

use crate::fsutil::{resolve_within, utf8};
use crate::output::{detail, warning};

/// Key added to every entry this tool writes; its value is the app name.
pub const MARKER_KEY: &str = "X-AppImage-Installer-App";
pub const MAIN_GROUP: &str = "Desktop Entry";
const ACTION_GROUP_PREFIX: &str = "Desktop Action ";
const MAX_SIZE: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    lines: Vec<String>,
}

impl DesktopEntry {
    pub fn parse(text: &str) -> Self {
        Self {
            lines: text
                .lines()
                .map(|line| line.trim_end_matches('\r').to_string())
                .collect(),
        }
    }

    pub fn render(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }

    pub fn groups(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter_map(|line| group_header(line))
            .map(str::to_string)
            .collect()
    }

    pub fn has_group(&self, group: &str) -> bool {
        self.lines
            .iter()
            .any(|line| group_header(line) == Some(group))
    }

    /// The raw (still escaped) value of `key` in `group`. Localized keys such
    /// as `Name[de]` are separate keys and don't match `Name`.
    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        let mut current = None;
        for line in &self.lines {
            if let Some(header) = group_header(line) {
                current = Some(header);
            } else if current == Some(group)
                && let Some((k, v)) = key_value(line)
                && k == key
            {
                return Some(v);
            }
        }
        None
    }

    /// Sets `key` in `group` to the raw `value`, replacing the first existing
    /// line for that key (and dropping duplicates), or adding a line at the end
    /// of the group. Adds the group if it's missing.
    pub fn set(&mut self, group: &str, key: &str, value: &str) {
        let new_line = format!("{key}={value}");
        let mut current: Option<String> = None;
        let mut insert_after = None;
        let mut replaced = false;
        let mut i = 0;
        while i < self.lines.len() {
            if let Some(header) = group_header(&self.lines[i]) {
                if header == group {
                    insert_after = Some(i);
                }
                current = Some(header.to_string());
            } else if current.as_deref() == Some(group) {
                if key_value(&self.lines[i]).is_some_and(|(k, _)| k == key) {
                    if replaced {
                        self.lines.remove(i);
                        continue;
                    }
                    self.lines[i] = new_line.clone();
                    replaced = true;
                }
                if !self.lines[i].trim().is_empty() {
                    insert_after = Some(i);
                }
            }
            i += 1;
        }
        if replaced {
            return;
        }
        match insert_after {
            Some(at) => self.lines.insert(at + 1, new_line),
            None => {
                if self
                    .lines
                    .last()
                    .is_some_and(|line| !line.trim().is_empty())
                {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{group}]"));
                self.lines.push(new_line);
            }
        }
    }

    pub fn remove(&mut self, group: &str, key: &str) {
        let mut current: Option<String> = None;
        self.lines.retain(|line| {
            if let Some(header) = group_header(line) {
                current = Some(header.to_string());
                return true;
            }
            !(current.as_deref() == Some(group) && key_value(line).is_some_and(|(k, _)| k == key))
        });
    }

    /// False if the AppImage asks not to be added to menus
    /// (`X-AppImage-Integrate=false`).
    pub fn wants_integration(&self) -> bool {
        self.get(MAIN_GROUP, "X-AppImage-Integrate")
            .is_none_or(|v| !v.eq_ignore_ascii_case("false"))
    }

    /// `X-AppImage-Version`, if set.
    pub fn version(&self) -> Option<String> {
        self.get(MAIN_GROUP, "X-AppImage-Version")
            .map(unescape_value)
            .filter(|v| !v.is_empty())
    }

    /// The program named in the main group's `Exec=` (after any `env VAR=x`).
    pub fn exec_program(&self) -> Option<String> {
        let exec = self.get(MAIN_GROUP, "Exec")?;
        let args = exec_args(exec);
        let index = program_index(&args)?;
        Some(args[index].text.clone())
    }

    /// The main group's `Icon=` as an icon name: a path is reduced to its file
    /// name and a `.png`, `.svg`, or `.xpm` extension is dropped.
    pub fn icon_name(&self) -> Option<String> {
        let raw = unescape_value(self.get(MAIN_GROUP, "Icon")?);
        let file = raw.rsplit('/').next().unwrap_or(&raw);
        let name = [".png", ".svg", ".xpm"]
            .iter()
            .find_map(|ext| file.strip_suffix(ext))
            .unwrap_or(file);
        (!name.is_empty()).then(|| name.to_string())
    }
}

/// What the rewritten entry must point at.
pub struct Integration<'a> {
    pub app: &'a str,
    pub launcher: &'a Path,
    /// Absolute path of the icon in the installed app directory.
    pub icon: Option<&'a Path>,
    /// Desktop file ID of the AppImage's own entry, without `.desktop`.
    pub original_id: &'a str,
}

/// Points the AppImage's desktop entry at the installed copy:
/// - `Exec=` in the main group and in every action runs the launcher, keeping
///   the arguments and field codes such as `%U`;
/// - `TryExec=` names the launcher; `Icon=` is the icon's absolute path;
/// - `DBusActivatable` is removed, because D-Bus activation would bypass
///   `Exec` and needs a service file this tool doesn't install;
/// - `StartupWMClass` is set to the original ID if missing, because the entry
///   is renamed `appimage-{app}.desktop` and desktops otherwise match windows
///   to entries by file name;
/// - the [`MARKER_KEY`] is added so uninstall can recognize the file.
pub fn rewrite(entry: &mut DesktopEntry, integration: &Integration) -> Result<()> {
    if !entry.has_group(MAIN_GROUP) {
        bail!("the desktop entry has no [{MAIN_GROUP}] group");
    }
    let launcher = utf8(integration.launcher)?;
    for group in entry.groups() {
        if (group == MAIN_GROUP || group.starts_with(ACTION_GROUP_PREFIX))
            && let Some(exec) = entry.get(&group, "Exec").map(str::to_string)
        {
            entry.set(&group, "Exec", &replace_program(&exec, launcher));
        }
    }
    if entry.get(MAIN_GROUP, "Exec").is_none() {
        entry.set(MAIN_GROUP, "Exec", &format!("{} %U", quote_exec(launcher)));
    }
    if entry.get(MAIN_GROUP, "TryExec").is_some() {
        entry.set(MAIN_GROUP, "TryExec", &escape_value(launcher));
    }
    if let Some(icon) = integration.icon {
        entry.set(MAIN_GROUP, "Icon", &escape_value(utf8(icon)?));
    }
    entry.remove(MAIN_GROUP, "DBusActivatable");
    if entry.get(MAIN_GROUP, "Type").is_none() {
        entry.set(MAIN_GROUP, "Type", "Application");
    }
    if entry.get(MAIN_GROUP, "Name").is_none() {
        entry.set(MAIN_GROUP, "Name", integration.app);
    }
    if entry.get(MAIN_GROUP, "StartupWMClass").is_none() && !integration.original_id.is_empty() {
        entry.set(
            MAIN_GROUP,
            "StartupWMClass",
            &escape_value(integration.original_id),
        );
    }
    entry.set(MAIN_GROUP, MARKER_KEY, integration.app);
    Ok(())
}

/// A minimal entry for AppImages that don't ship a usable one.
pub fn generate(integration: &Integration) -> Result<DesktopEntry> {
    let mut entry = DesktopEntry::parse(&format!("[{MAIN_GROUP}]"));
    entry.set(MAIN_GROUP, "Type", "Application");
    entry.set(MAIN_GROUP, "Name", integration.app);
    entry.set(
        MAIN_GROUP,
        "Exec",
        &format!("{} %U", quote_exec(utf8(integration.launcher)?)),
    );
    if let Some(icon) = integration.icon {
        entry.set(MAIN_GROUP, "Icon", &escape_value(utf8(icon)?));
    }
    entry.set(MAIN_GROUP, "Terminal", "false");
    entry.set(MAIN_GROUP, "Categories", "Utility;");
    entry.set(MAIN_GROUP, MARKER_KEY, integration.app);
    Ok(entry)
}

/// True if `path` is a regular file written by this tool for `app`.
pub fn is_ours(path: &Path, app: &str) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_SIZE {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    DesktopEntry::parse(&String::from_utf8_lossy(&bytes)).get(MAIN_GROUP, MARKER_KEY) == Some(app)
}

/// Finds the desktop entry at the root of an extracted AppImage. Returns its
/// file name and contents. The AppImage spec requires exactly one; if there
/// are several, the first by name is used.
pub fn find_root_entry(tree: &Path) -> Result<Option<(String, DesktopEntry)>> {
    let mut names: Vec<String> = fs::read_dir(tree)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".desktop") && !name.starts_with('.'))
        .collect();
    names.sort();
    if names.len() > 1 {
        warning!(
            "the AppImage has several desktop entries ({}); using {}",
            names.join(", "),
            names[0]
        );
    }
    for name in names {
        let Some(rel) = resolve_within(tree, Path::new(&name)) else {
            continue;
        };
        if let Some(text) = read_small_text(&tree.join(rel)) {
            return Ok(Some((name, DesktopEntry::parse(&text))));
        }
    }
    Ok(None)
}

/// Finds the best icon in an extracted AppImage, as a path relative to the
/// tree. Looks for `icon_name` in the hicolor theme inside the AppImage
/// (scalable first, then the largest PNG), then at the root, then falls back
/// to `.DirIcon`.
pub fn find_icon(tree: &Path, icon_name: Option<&str>) -> Option<PathBuf> {
    let is_file = |rel: &Path| -> Option<PathBuf> {
        let resolved = resolve_within(tree, rel)?;
        fs::metadata(tree.join(&resolved))
            .ok()?
            .is_file()
            .then_some(resolved)
    };
    if let Some(name) = icon_name {
        let hicolor = Path::new("usr/share/icons/hicolor");
        if let Some(found) = is_file(&hicolor.join("scalable/apps").join(format!("{name}.svg"))) {
            return Some(found);
        }
        if let Some(hicolor_dir) = resolve_within(tree, hicolor) {
            let mut sizes: Vec<(u32, String)> = fs::read_dir(tree.join(&hicolor_dir))
                .into_iter()
                .flatten()
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter_map(|dir| Some((icon_size(&dir)?, dir)))
                .collect();
            sizes.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
            for (_, dir) in sizes {
                if let Some(found) = is_file(
                    &hicolor_dir
                        .join(dir)
                        .join("apps")
                        .join(format!("{name}.png")),
                ) {
                    return Some(found);
                }
            }
        }
        for ext in ["png", "svg", "xpm"] {
            if let Some(found) = is_file(Path::new(&format!("{name}.{ext}"))) {
                return Some(found);
            }
        }
    }
    is_file(Path::new(".DirIcon"))
}

/// Refreshes the MIME cache for `dir` if `update-desktop-database` is
/// installed. Desktops also watch the directory, so failure doesn't matter.
pub fn refresh_database(dir: &Path) {
    let status = Command::new("update-desktop-database")
        .arg("-q")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if status.is_ok_and(|s| s.success()) {
        detail!("Updated the desktop database in {}", dir.display());
    }
}

/// `48x48` -> 48, `256x256@2` -> 512.
fn icon_size(dir: &str) -> Option<u32> {
    let (size, scale) = match dir.split_once('@') {
        Some((size, scale)) => (size, scale.parse().ok()?),
        None => (dir, 1),
    };
    let (w, h) = size.split_once('x')?;
    let w: u32 = w.parse().ok()?;
    (w == h.parse().ok()?).then_some(w.saturating_mul(scale))
}

fn read_small_text(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SIZE {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_SIZE)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn group_header(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    if line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim_end(), value.trim_start()))
}

/// Escapes a string for a desktop entry value.
pub fn escape_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// One argument of an `Exec=` value: its byte range in the raw (escaped)
/// value and its unescaped text.
#[derive(Debug)]
struct ExecArg {
    start: usize,
    end: usize,
    text: String,
}

/// Splits a raw `Exec=` value into arguments per the Desktop Entry spec: the
/// value is unescaped first, then split on spaces, with double-quoted
/// arguments in which `\` escapes the next character.
fn exec_args(raw: &str) -> Vec<ExecArg> {
    // (unescaped char, raw start, raw end)
    let mut chars: Vec<(char, usize, usize)> = Vec::new();
    let mut iter = raw.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if c == '\\'
            && let Some((j, next)) = iter.next()
        {
            let unescaped = match next {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            };
            chars.push((unescaped, i, j + next.len_utf8()));
            continue;
        }
        chars.push((c, i, i + c.len_utf8()));
    }

    let mut args = Vec::new();
    let mut k = 0;
    while k < chars.len() {
        while k < chars.len() && matches!(chars[k].0, ' ' | '\t') {
            k += 1;
        }
        if k >= chars.len() {
            break;
        }
        let start = chars[k].1;
        let mut text = String::new();
        let mut end;
        if chars[k].0 == '"' {
            end = raw.len();
            k += 1;
            while k < chars.len() {
                let (c, _, char_end) = chars[k];
                if c == '\\' && k + 1 < chars.len() {
                    text.push(chars[k + 1].0);
                    k += 2;
                } else if c == '"' {
                    end = char_end;
                    k += 1;
                    break;
                } else {
                    text.push(c);
                    k += 1;
                }
            }
        } else {
            end = start;
            while k < chars.len() && !matches!(chars[k].0, ' ' | '\t') {
                text.push(chars[k].0);
                end = chars[k].2;
                k += 1;
            }
        }
        args.push(ExecArg { start, end, text });
    }
    args
}

/// Index of the program in `args`, skipping a leading `env NAME=value ...`.
fn program_index(args: &[ExecArg]) -> Option<usize> {
    let mut index = 0;
    if args
        .first()
        .is_some_and(|arg| arg.text == "env" || arg.text.ends_with("/env"))
    {
        index = 1;
        while args
            .get(index)
            .is_some_and(|arg| is_env_assignment(&arg.text))
        {
            index += 1;
        }
    }
    (index < args.len()).then_some(index)
}

fn is_env_assignment(arg: &str) -> bool {
    let Some((name, _)) = arg.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Replaces the program in a raw `Exec=` value with `launcher`, keeping
/// everything else byte for byte.
fn replace_program(raw: &str, launcher: &str) -> String {
    let args = exec_args(raw);
    match program_index(&args) {
        Some(index) => {
            let arg = &args[index];
            format!(
                "{}{}{}",
                &raw[..arg.start],
                quote_exec(launcher),
                &raw[arg.end..]
            )
        }
        None => format!("{} %U", quote_exec(launcher)),
    }
}

/// Formats a path as one `Exec=` argument: quoted if it has reserved
/// characters, `%` doubled, then escaped as a desktop entry value.
fn quote_exec(path: &str) -> String {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";
    let mut arg = String::with_capacity(path.len() + 2);
    if path.chars().any(|c| RESERVED.contains(c)) {
        arg.push('"');
        for c in path.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                arg.push('\\');
            }
            arg.push(c);
        }
        arg.push('"');
    } else {
        arg.push_str(path);
    }
    escape_value(&arg.replace('%', "%%"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNSLOTH_LIKE: &str = "[Desktop Entry]\r\n\
        Name=Unsloth Studio\r\n\
        Name[de]=Unsloth Studio DE\r\n\
        Exec=unsloth-studio --no-sandbox %U\r\n\
        TryExec=unsloth-studio\r\n\
        Icon=unsloth-studio\r\n\
        DBusActivatable=true\r\n\
        Categories=Development;\r\n\
        X-AppImage-Version=1.4.0\r\n\
        Actions=new-window;\r\n\
        \r\n\
        [Desktop Action new-window]\r\n\
        Name=New Window\r\n\
        Exec=unsloth-studio --new-window\r\n";

    fn integration<'a>(launcher: &'a Path, icon: Option<&'a Path>) -> Integration<'a> {
        Integration {
            app: "unsloth-studio",
            launcher,
            icon,
            original_id: "Unsloth",
        }
    }

    #[test]
    fn get_set_remove() {
        let mut entry = DesktopEntry::parse(UNSLOTH_LIKE);
        assert_eq!(entry.get(MAIN_GROUP, "Name"), Some("Unsloth Studio"));
        assert_eq!(
            entry.get("Desktop Action new-window", "Name"),
            Some("New Window")
        );
        assert_eq!(entry.get(MAIN_GROUP, "Missing"), None);

        entry.set(MAIN_GROUP, "Name", "Renamed");
        assert_eq!(entry.get(MAIN_GROUP, "Name"), Some("Renamed"));
        assert_eq!(entry.get(MAIN_GROUP, "Name[de]"), Some("Unsloth Studio DE"));
        assert_eq!(
            entry.get("Desktop Action new-window", "Name"),
            Some("New Window")
        );

        entry.set(MAIN_GROUP, "NewKey", "v");
        let text = entry.render();
        let new_key = text.find("NewKey=v").unwrap();
        assert!(
            new_key < text.find("[Desktop Action").unwrap(),
            "added to the end of its own group"
        );

        entry.remove(MAIN_GROUP, "DBusActivatable");
        assert_eq!(entry.get(MAIN_GROUP, "DBusActivatable"), None);

        entry.set("New Group", "K", "V");
        assert_eq!(entry.get("New Group", "K"), Some("V"));
    }

    #[test]
    fn set_drops_duplicate_keys() {
        let mut entry = DesktopEntry::parse("[Desktop Entry]\nExec=a\nExec=b\n");
        entry.set(MAIN_GROUP, "Exec", "c");
        assert_eq!(entry.render(), "[Desktop Entry]\nExec=c\n");
    }

    #[test]
    fn metadata_accessors() {
        let entry = DesktopEntry::parse(UNSLOTH_LIKE);
        assert_eq!(entry.version().as_deref(), Some("1.4.0"));
        assert_eq!(entry.exec_program().as_deref(), Some("unsloth-studio"));
        assert_eq!(entry.icon_name().as_deref(), Some("unsloth-studio"));
        assert!(entry.wants_integration());
        let entry = DesktopEntry::parse(
            "[Desktop Entry]\nIcon=/opt/x/icons/org.kde.krita.png\nX-AppImage-Integrate=false\n",
        );
        assert_eq!(entry.icon_name().as_deref(), Some("org.kde.krita"));
        assert!(!entry.wants_integration());
    }

    #[test]
    fn rewrite_points_everything_at_the_install() {
        let mut entry = DesktopEntry::parse(UNSLOTH_LIKE);
        let launcher = Path::new("/home/u/.local/bin/unsloth-studio");
        let icon = Path::new("/home/u/.local/share/appimages/unsloth-studio/Unsloth.png");
        rewrite(&mut entry, &integration(launcher, Some(icon))).unwrap();

        assert_eq!(
            entry.get(MAIN_GROUP, "Exec"),
            Some("/home/u/.local/bin/unsloth-studio --no-sandbox %U")
        );
        assert_eq!(
            entry.get("Desktop Action new-window", "Exec"),
            Some("/home/u/.local/bin/unsloth-studio --new-window")
        );
        assert_eq!(
            entry.get(MAIN_GROUP, "TryExec"),
            Some("/home/u/.local/bin/unsloth-studio")
        );
        assert_eq!(entry.get(MAIN_GROUP, "Icon"), Some(icon.to_str().unwrap()));
        assert_eq!(entry.get(MAIN_GROUP, "DBusActivatable"), None);
        assert_eq!(entry.get(MAIN_GROUP, "StartupWMClass"), Some("Unsloth"));
        assert_eq!(entry.get(MAIN_GROUP, MARKER_KEY), Some("unsloth-studio"));
        assert_eq!(
            entry.get(MAIN_GROUP, "Name[de]"),
            Some("Unsloth Studio DE"),
            "translations kept"
        );
        assert_eq!(entry.get(MAIN_GROUP, "Categories"), Some("Development;"));
    }

    #[test]
    fn rewrite_keeps_an_existing_startup_wm_class_and_icon_without_one_found() {
        let mut entry =
            DesktopEntry::parse("[Desktop Entry]\nName=X\nExec=x\nIcon=x\nStartupWMClass=XApp\n");
        rewrite(&mut entry, &integration(Path::new("/b/x"), None)).unwrap();
        assert_eq!(entry.get(MAIN_GROUP, "StartupWMClass"), Some("XApp"));
        assert_eq!(entry.get(MAIN_GROUP, "Icon"), Some("x"));
        assert_eq!(entry.get(MAIN_GROUP, "Type"), Some("Application"));
    }

    #[test]
    fn rewrite_requires_a_main_group() {
        let mut entry = DesktopEntry::parse("[Something Else]\nExec=x\n");
        assert!(rewrite(&mut entry, &integration(Path::new("/b/x"), None)).is_err());
    }

    #[test]
    fn exec_program_replacement() {
        let l = "/b/app";
        assert_eq!(replace_program("app %U", l), "/b/app %U");
        assert_eq!(replace_program("AppRun", l), "/b/app");
        assert_eq!(
            replace_program("\"/opt/My App/app\" --flag %F", l),
            "/b/app --flag %F"
        );
        assert_eq!(
            replace_program("env FOO=1 BAR=2 app %u", l),
            "env FOO=1 BAR=2 /b/app %u"
        );
        assert_eq!(replace_program("  app", l), "  /b/app");
        assert_eq!(replace_program("", l), "/b/app %U");
        assert_eq!(replace_program("env", l), "/b/app %U");
        assert_eq!(replace_program("\"unterminated", l), "/b/app");
        // `\\"` in the file is an escaped quote inside the quoted argument.
        assert_eq!(replace_program(r#""a\\"b" x"#, l), "/b/app x");
    }

    #[test]
    fn exec_quoting_of_unusual_paths() {
        assert_eq!(
            quote_exec("/home/u/.local/bin/app"),
            "/home/u/.local/bin/app"
        );
        assert_eq!(
            quote_exec("/home/my user/bin/app"),
            "\"/home/my user/bin/app\""
        );
        assert_eq!(quote_exec("/home/100%/app"), "/home/100%%/app");
        // A backslash is escaped for Exec quoting, then again as a value.
        assert_eq!(quote_exec(r"/a\b"), r#""/a\\\\b""#);
        // Round trip: the tokenizer reads back the original path.
        for path in [
            "/home/my user/bin/app",
            r"/a\b",
            "/q\"uote/app",
            "/d$llar/app",
        ] {
            let args = exec_args(&quote_exec(path));
            assert_eq!(args.len(), 1);
            assert_eq!(args[0].text, path);
        }
    }

    #[test]
    fn generate_minimal_entry() {
        let entry = generate(&integration(
            Path::new("/b/x"),
            Some(Path::new("/a/x/icon.png")),
        ))
        .unwrap();
        assert_eq!(entry.get(MAIN_GROUP, "Exec"), Some("/b/x %U"));
        assert_eq!(entry.get(MAIN_GROUP, "Icon"), Some("/a/x/icon.png"));
        assert_eq!(entry.get(MAIN_GROUP, "Type"), Some("Application"));
        assert_eq!(entry.get(MAIN_GROUP, MARKER_KEY), Some("unsloth-studio"));
    }

    #[test]
    fn is_ours_checks_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("appimage-x.desktop");
        fs::write(&path, "[Desktop Entry]\nName=x\n").unwrap();
        assert!(!is_ours(&path, "x"));
        fs::write(&path, format!("[Desktop Entry]\nName=x\n{MARKER_KEY}=x\n")).unwrap();
        assert!(is_ours(&path, "x"));
        assert!(!is_ours(&path, "y"));
        assert!(!is_ours(&dir.path().join("missing.desktop"), "x"));
    }

    #[test]
    fn icon_sizes() {
        assert_eq!(icon_size("48x48"), Some(48));
        assert_eq!(icon_size("256x256@2"), Some(512));
        assert_eq!(icon_size("scalable"), None);
        assert_eq!(icon_size("32x16"), None);
    }

    #[test]
    fn finds_root_entry_and_best_icon() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path();
        fs::write(tree.join("b.desktop"), "[Desktop Entry]\nName=B\n").unwrap();
        fs::write(
            tree.join("a.desktop"),
            "[Desktop Entry]\nName=A\nIcon=app\n",
        )
        .unwrap();
        let (name, entry) = find_root_entry(tree).unwrap().unwrap();
        assert_eq!(name, "a.desktop");
        assert_eq!(entry.get(MAIN_GROUP, "Name"), Some("A"));

        assert_eq!(find_icon(tree, Some("app")), None);
        fs::write(tree.join("app.png"), "png").unwrap();
        assert_eq!(find_icon(tree, Some("app")), Some(PathBuf::from("app.png")));
        for size in ["32x32", "256x256", "64x64"] {
            let apps = tree.join("usr/share/icons/hicolor").join(size).join("apps");
            fs::create_dir_all(&apps).unwrap();
            fs::write(apps.join("app.png"), "png").unwrap();
        }
        assert_eq!(
            find_icon(tree, Some("app")),
            Some(PathBuf::from_iter([
                "usr", "share", "icons", "hicolor", "256x256", "apps", "app.png"
            ]))
        );
        let scalable = tree.join("usr/share/icons/hicolor/scalable/apps");
        fs::create_dir_all(&scalable).unwrap();
        fs::write(scalable.join("app.svg"), "<svg/>").unwrap();
        assert_eq!(
            find_icon(tree, Some("app")),
            Some(PathBuf::from_iter([
                "usr", "share", "icons", "hicolor", "scalable", "apps", "app.svg"
            ]))
        );
        fs::write(tree.join(".DirIcon"), "png").unwrap();
        assert_eq!(
            find_icon(tree, Some("other")),
            Some(PathBuf::from(".DirIcon"))
        );
        assert_eq!(find_icon(tree, None), Some(PathBuf::from(".DirIcon")));
    }
}
