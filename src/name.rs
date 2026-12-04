//! App names: the rule that turns an AppImage into `{app}`.
//!
//! The name becomes a directory name (`{apps_dir}/{app}`), a command
//! (`{bin_dir}/{app}`), and part of a desktop entry file name, so it must be a
//! safe single path component. Changing [`derive_from_filename`] changes the
//! default name of future installs only; existing installs keep theirs.

use anyhow::{Result, bail};

pub const MAX_LEN: usize = 64;

/// Tokens that mark the end of the app's name in a file name such as
/// `MyApp-1.2.3-x86_64.AppImage`.
const ARCH_TOKENS: &[&str] = &[
    "x86_64", "x86", "amd64", "x64", "aarch64", "arm64", "armhf", "armv7l", "armv7", "i386",
    "i686", "linux", "linux64", "linux32",
];

/// Derives a name from an AppImage file name: keeps the words before the first
/// version or architecture token, joins them with `-`, and lowercases.
///
/// `MyApp-1.2.3-x86_64.AppImage` -> `myapp`,
/// `LM-Studio-0.3.5-2-x64.AppImage` -> `lm-studio`.
pub fn derive_from_filename(file_name: &str) -> Option<String> {
    let stem = strip_suffix_ignore_case(file_name, ".appimage").unwrap_or(file_name);
    let kept: Vec<&str> = stem
        .split(['-', '_', '.', ' '])
        .filter(|token| !token.is_empty())
        .take_while(|token| !is_version(token) && !is_arch(token))
        .collect();
    sanitize(&kept.join("-"))
}

/// Derives a name from the AppImage's embedded desktop entry, for file names
/// that don't contain one (for example `1.0.AppImage`). Prefers the program in
/// `Exec=`, then the desktop file's name (`org.kde.krita.desktop` -> `krita`).
pub fn derive_from_desktop(exec_program: Option<&str>, desktop_file_name: &str) -> Option<String> {
    let from_exec = exec_program
        .map(|program| program.rsplit('/').next().unwrap_or(program))
        .filter(|program| !program.eq_ignore_ascii_case("AppRun"))
        .and_then(sanitize);
    from_exec.or_else(|| {
        let stem = desktop_file_name
            .strip_suffix(".desktop")
            .unwrap_or(desktop_file_name);
        // Reverse-DNS IDs such as org.kde.krita: use the last part.
        let last = if stem.matches('.').count() >= 2 {
            stem.rsplit('.').next().unwrap_or(stem)
        } else {
            stem
        };
        sanitize(last)
    })
}

/// Lowercases and replaces anything outside `[a-z0-9._+-]` with `-`. Returns
/// `None` if nothing usable is left.
pub fn sanitize(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars().flat_map(char::to_lowercase) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+') {
            c
        } else {
            '-'
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim_start_matches(['.', '-']).trim_end_matches('-');
    let mut name: String = trimmed.chars().take(MAX_LEN).collect();
    while name.ends_with(['-', '.']) {
        name.pop();
    }
    (!name.is_empty()).then_some(name)
}

/// Checks a name given with `--name` (or read back from an existing install).
/// Names are checked, not changed, so the user gets exactly what they asked for.
pub fn validate(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("the app name can't be empty");
    }
    if name.len() > MAX_LEN {
        bail!("the app name '{name}' is longer than {MAX_LEN} characters");
    }
    if name.starts_with('.') || name.starts_with('-') {
        bail!("the app name '{name}' can't start with '.' or '-'");
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-')))
    {
        bail!(
            "the app name '{name}' contains '{bad}'; use only letters, digits, '.', '_', '+', and '-'"
        );
    }
    Ok(())
}

fn is_version(token: &str) -> bool {
    let mut chars = token.chars();
    match chars.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('v' | 'V') => chars.next().is_some_and(|c| c.is_ascii_digit()),
        _ => false,
    }
}

fn is_arch(token: &str) -> bool {
    ARCH_TOKENS
        .iter()
        .any(|arch| token.eq_ignore_ascii_case(arch))
}

fn strip_suffix_ignore_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    (s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix)).then(|| &s[..split])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_names_from_common_file_names() {
        let cases = [
            ("MyApp-1.2.3-x86_64.AppImage", "myapp"),
            ("LM-Studio-0.3.5-2-x64.AppImage", "lm-studio"),
            ("nvim.appimage", "nvim"),
            ("krita-5.2.2-x86_64.appimage", "krita"),
            ("Obsidian-1.5.3.AppImage", "obsidian"),
            ("balenaEtcher-1.18.11-x64.AppImage", "balenaetcher"),
            ("Cursor-0.42.3-x86_64.AppImage", "cursor"),
            ("appimagetool-x86_64.AppImage", "appimagetool"),
            ("Unsloth Studio.AppImage", "unsloth-studio"),
            ("Foo_Bar-v2.0-linux-arm64.AppImage", "foo-bar"),
            ("Firefox-Nightly", "firefox-nightly"),
            ("app.AppImage", "app"),
        ];
        for (file, expected) in cases {
            assert_eq!(
                derive_from_filename(file).as_deref(),
                Some(expected),
                "{file}"
            );
        }
    }

    #[test]
    fn file_names_without_a_name_give_none() {
        assert_eq!(derive_from_filename("1.0.AppImage"), None);
        assert_eq!(derive_from_filename("x86_64.AppImage"), None);
        assert_eq!(derive_from_filename(".AppImage"), None);
    }

    #[test]
    fn desktop_fallback() {
        assert_eq!(
            derive_from_desktop(Some("krita"), "org.kde.krita.desktop").as_deref(),
            Some("krita")
        );
        assert_eq!(
            derive_from_desktop(Some("/usr/bin/Foo"), "x.desktop").as_deref(),
            Some("foo")
        );
        assert_eq!(
            derive_from_desktop(Some("AppRun"), "org.kde.krita.desktop").as_deref(),
            Some("krita")
        );
        assert_eq!(
            derive_from_desktop(None, "Unsloth.desktop").as_deref(),
            Some("unsloth")
        );
    }

    #[test]
    fn sanitize_produces_safe_names() {
        assert_eq!(sanitize("My App!!").as_deref(), Some("my-app"));
        assert_eq!(sanitize("..hidden").as_deref(), Some("hidden"));
        assert_eq!(sanitize("a/b").as_deref(), Some("a-b"));
        assert_eq!(sanitize("---"), None);
        assert_eq!(sanitize(""), None);
        let long = "a".repeat(100);
        assert_eq!(sanitize(&long).map(|n| n.len()), Some(MAX_LEN));
        for name in ["My App!!", "..hidden", "a/b", "Ünïcode name"] {
            if let Some(clean) = sanitize(name) {
                validate(&clean).unwrap();
            }
        }
    }

    #[test]
    fn validate_rejects_unsafe_names() {
        for bad in [
            "", ".", "..", ".hidden", "-flag", "a/b", "a b", "a\0b", "naïve",
        ] {
            assert!(validate(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(validate(&"a".repeat(MAX_LEN + 1)).is_err());
    }

    #[test]
    fn validate_accepts_normal_names() {
        for good in [
            "myapp",
            "MyApp",
            "lm-studio",
            "app_2",
            "g++",
            "org.kde.krita",
        ] {
            validate(good).unwrap();
        }
    }
}
