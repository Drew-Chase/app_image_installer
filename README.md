# App Image Installer

A small command-line tool that installs [AppImages](https://appimage.org/) on
Linux, for the current user or for every user on the machine.

An AppImage is a single self-contained file. That makes it easy to download, but
it doesn't show up on your `PATH` or in your application menu, and it re-mounts
itself every time it runs. App Image Installer unpacks the AppImage once, puts it
in a predictable place, adds a command so you can run it by name, and adds it to
the application menu.

## How it works

Given `~/Downloads/MyApp-1.2.3-x86_64.AppImage`:

1. **Extract.** The AppImage's embedded filesystem is unpacked into a staging
   directory next to the final location. For standard AppImages this is done
   by reading the SquashFS image directly; the AppImage is never run (see
   [Extraction](#extraction)).
2. **Install.** The staging directory is moved into place as
   `~/.local/share/appimages/myapp`.
3. **Command.** A small launcher script is written to `~/.local/bin/myapp`. It
   runs the app's entry point, `AppRun`.
4. **Menu entry.** The AppImage's own `.desktop` entry is copied to
   `~/.local/share/applications/appimage-myapp.desktop`, pointed at the
   launcher and at the app's icon.

```text
~/.local/
├── bin/
│   └── myapp                        launcher script
└── share/
    ├── appimages/
    │   └── myapp/                   the extracted AppImage
    │       ├── .app-image-installer install record
    │       ├── AppRun
    │       ├── myapp.desktop
    │       ├── myapp.png
    │       └── usr/...
    └── applications/
        └── appimage-myapp.desktop   menu entry
```

After installing, run the app from its menu entry or with:

```sh
myapp
```

### Where apps are installed

| | Per user (default) | System-wide (`--system`) |
|---|---|---|
| App files | `~/.local/share/appimages/{app}` | `/opt/appimages/{app}` |
| Command | `~/.local/bin/{app}` | `/usr/local/bin/{app}` |
| Menu entry | `~/.local/share/applications/appimage-{app}.desktop` | `/usr/local/share/applications/appimage-{app}.desktop` |

If `XDG_DATA_HOME` is set to an absolute path, it's used instead of
`~/.local/share`. System-wide installs need root (`sudo`); per-user installs
don't.

Apps live in their own `appimages` directory so they never collide with the
data directories apps create for themselves, such as `~/.local/share/nvim`.

### The app name

The app name `{app}` comes from the AppImage file name: the words before the
first version number or architecture, joined with `-`, in lowercase.

| File | App name |
|---|---|
| `MyApp-1.2.3-x86_64.AppImage` | `myapp` |
| `LM-Studio-0.3.5-2-x64.AppImage` | `lm-studio` |
| `Unsloth-Desktop-Linux.AppImage` | `unsloth-desktop` |

If the file name has no usable name (for example `1.0.AppImage`), the name
comes from the AppImage's desktop entry. Use `--name` to pick a different one.

### The command

`~/.local/bin/{app}` is a short shell script rather than a symlink:

```sh
#!/bin/sh
# Managed by app_image_installer. Reinstall the app to change this file.
# app-image-installer-app: myapp
APPDIR='/home/you/.local/share/appimages/myapp'
export APPDIR
ARGV0="$0"
export ARGV0
exec "$APPDIR/AppRun" "$@"
```

Many `AppRun` scripts locate their files from `dirname "$0"`, which breaks when
started through a symlink in another directory. The script also sets `APPDIR`
and `ARGV0`, which the AppImage runtime normally provides.

### The menu entry

The AppImage's own `.desktop` entry is kept, including translations,
categories, MIME types, and actions. Only these keys are changed:

- `Exec=` (in the entry and in every action) runs the command above; arguments
  such as `%U` are kept.
- `TryExec=` names the command; `Icon=` is the absolute path of the best icon
  in the AppImage (scalable, then the largest PNG, then `.DirIcon`).
- `DBusActivatable` is removed, because D-Bus activation would bypass `Exec`.
- `StartupWMClass` is added if missing, so windows still match the renamed
  entry.
- `X-AppImage-Installer-App` is added so the entry can be recognized later.

If the AppImage has no desktop entry, a basic one is created. If it sets
`X-AppImage-Integrate=false`, no menu entry is added.

## Requirements

- Linux (x86_64 or aarch64)
- For per-user installs, `~/.local/bin` on your `PATH`. Many distributions add
  it at login once the directory exists, so you may need to log out and back
  in after the first install. Otherwise add this to your shell profile:

  ```sh
  export PATH="$HOME/.local/bin:$PATH"
  ```

  The tool warns after installing if the directory isn't on your `PATH`.

## Installation

### Quick install

Download and install the latest release for your machine (x86_64 or aarch64):

```sh
curl -fsSL https://raw.githubusercontent.com/Drew-Chase/app_image_installer/master/install.sh | sh
```

This installs `app_image_installer` into `~/.local/bin`. To install it for all
users into `/usr/local/bin` instead, run the script as root:

```sh
curl -fsSL https://raw.githubusercontent.com/Drew-Chase/app_image_installer/master/install.sh | sudo sh
```

Options go after `sh -s --`:

```sh
curl -fsSL https://raw.githubusercontent.com/Drew-Chase/app_image_installer/master/install.sh | sh -s -- --version v0.1.0 --dir ~/bin
```

| Option | Description |
|---|---|
| `--version <TAG>` | Install this release instead of the latest one. |
| `--dir <DIR>` | Install into this directory. |

The script checks the download against the release's `SHA256SUMS` before
installing, and changes nothing outside the install directory. It works with
`curl` or `wget`.

### Manual download

Each [release](https://github.com/Drew-Chase/app_image_installer/releases) has
a static binary for x86_64 and aarch64 that runs on any distribution:

```sh
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf app_image_installer-v0.1.0-x86_64-linux.tar.gz
install -m 755 app_image_installer-v0.1.0-x86_64-linux/app_image_installer ~/.local/bin/
```

### From source

Build from source with Cargo (needs a C compiler, for the xz and zstd
decompressors):

```sh
cargo install --path .
```

## Usage

```text
app_image_installer [OPTIONS] <COMMAND>
```

### Commands

| Command | Description |
|---|---|
| `install <APPIMAGE>` | Extract an AppImage and install it. |
| `update <APP> <APPIMAGE>` | Replace an installed app with a newer AppImage. |
| `uninstall <APP>` | Remove an installed app, its command, and its menu entry. |
| `list` | List the apps installed by this tool. |
| `help` | Show help for the tool or a command. |

### `install`

```text
app_image_installer install [OPTIONS] <APPIMAGE>
```

| Argument / option | Description |
|---|---|
| `<APPIMAGE>` | Path to the `.AppImage` file to install. |
| `-n, --name <NAME>` | Name for the install directory and the command. Defaults to a name derived from the file name. |
| `-f, --force` | Replace an existing install of the same name, or an existing file at the command's path that this tool didn't create. |
| `--no-desktop` | Don't add an entry to the application menu. |
| `--remove-source` | Delete the `.AppImage` file after a successful install. By default it's left where it is. |
| `--allow-exec` | Allow running the AppImage to extract it when running as root. See [Extraction](#extraction). |

`--force` never replaces an app directory that this tool didn't create.

### `update`

```text
app_image_installer update [OPTIONS] <APP> <APPIMAGE>
```

| Argument / option | Description |
|---|---|
| `<APP>` | Name of the installed app. |
| `<APPIMAGE>` | Path to the new `.AppImage` file. |
| `--remove-source` | Delete the new `.AppImage` file after a successful update. |
| `--allow-exec` | Allow running the AppImage to extract it when running as root. |

The new version is extracted and prepared first. The old version is only
replaced once that succeeds, so a failed update leaves the old version working.
The app keeps a menu entry only if it had one.

### `uninstall`

```text
app_image_installer uninstall [OPTIONS] <APP>
```

| Argument / option | Description |
|---|---|
| `<APP>` | Name of the installed app. |
| `-y, --yes` | Don't ask for confirmation. Required when input isn't a terminal. |

Removes the app's files, its command, and its menu entry. It only removes files
it created: a command or menu entry that has since been replaced by something
else is left alone with a warning.

### `list`

```text
app_image_installer list [--all]
```

Prints each installed app with its version, and flags a missing command or menu
entry. `--all` lists both per-user and system-wide installs. With `-v`, it also
shows paths, the install date, and leftovers from interrupted runs.

### Global options

| Option | Description |
|---|---|
| `--system` | Install for all users, into `/opt/appimages` and `/usr/local/bin`. Needs root. |
| `--apps-dir <DIR>` | Directory that holds the installed apps. |
| `--bin-dir <DIR>` | Directory for the commands. |
| `--applications-dir <DIR>` | Directory for the menu entries. |
| `--dry-run` | Print what would be done without changing anything. Works without root, even with `--system`. |
| `-v, --verbose` | Print more detail. Repeat for more (`-vv`). |
| `-q, --quiet` | Print only errors. |
| `-h, --help` | Print help. |
| `-V, --version` | Print the version. |

If you install with directory options, pass the same options to `list`,
`update`, and `uninstall`.

Exit codes: `0` on success, `1` on an error (including declining the
uninstall prompt), `2` for invalid usage.

### Examples

Install an AppImage under its default name:

```sh
app_image_installer install ~/Downloads/MyApp-1.2.3-x86_64.AppImage
```

Install under a custom name and delete the download afterwards:

```sh
app_image_installer install --name myapp --remove-source ~/Downloads/MyApp-1.2.3-x86_64.AppImage
```

Install for every user on the machine:

```sh
sudo app_image_installer --system install ~/Downloads/MyApp-1.2.3-x86_64.AppImage
```

See what an install would do without doing it:

```sh
app_image_installer --dry-run install ~/Downloads/MyApp-1.2.3-x86_64.AppImage
```

Update to a newer version:

```sh
app_image_installer update myapp ~/Downloads/MyApp-1.3.0-x86_64.AppImage
```

Remove it:

```sh
app_image_installer uninstall myapp
```

## Extraction

Most AppImages (Type 2) are a small program followed by a SquashFS image
compressed with gzip, xz, lz4, or zstd. App Image Installer reads that image
directly and never runs the AppImage.

Other formats (legacy Type 1 ISO images, DwarFS-based AppImages, and LZO or
LZMA compression) can't be read directly. For those, the tool runs a copy of
the AppImage with `--appimage-extract`, the extraction mode every AppImage
supports. Because that runs the third-party program, it's refused when running
as root unless you pass `--allow-exec`.

## Safety

- An app directory, command, or menu entry is only replaced or removed if this
  tool created it: each install keeps a record in its app directory, and the
  command and menu entry carry markers.
- An existing app or command with the same name is never overwritten without
  `--force`, and an app directory this tool didn't create is never replaced.
- Installs and updates are extracted to a staging directory first and moved
  into place at the end. If a later step fails, the earlier ones are undone, so
  an interrupted install doesn't leave a broken app behind.
- Files are extracted without following symlinks, paths that would escape the
  install directory are refused, setuid/setgid bits and group/other write
  permission are dropped, and device files are skipped.
- An AppImage is a program from a third party. Only install AppImages from
  sources you trust.

## Limitations

- The extracted app no longer contains the AppImage's embedded update
  information or signature, and `$APPIMAGE` isn't set, so apps that update
  themselves can't. Use `update` with a newer AppImage instead.
- Some Electron apps need `--no-sandbox` on distributions that restrict
  unprivileged user namespaces (for example Ubuntu 24.04). That is the same
  when running the AppImage directly.
- Changing `XDG_DATA_HOME` after installing hides earlier per-user installs
  from `list`, `update`, and `uninstall`.

## Development

```sh
cargo build
cargo clippy --all-targets
cargo test
```

The tool only runs on Linux. On Windows, the crate builds and its portable unit
tests run, but the file-system and end-to-end tests (`tests/cli.rs`) only run on
Linux. Run them in WSL2, or in a Docker container with Rust installed:

```sh
docker run --rm -v "$PWD:/src:ro" -w /src -e CARGO_TARGET_DIR=/tmp/target rust:1 cargo test --locked
```

The tests never touch your real `~/.local`; they build fake AppImages and use a
temporary home directory. See [AGENTS.md](AGENTS.md) for the design notes and
contributor guidelines.

### Releasing

Bump `version` in `Cargo.toml`, commit, then push a tag named after it:

```sh
git tag v0.2.0
git push origin v0.2.0
```

The [release workflow](.github/workflows/release.yml) runs the tests, builds
static x86_64 and aarch64 binaries, and publishes a GitHub release with the
archives and `SHA256SUMS`. The release notes start empty and are written
afterwards.
