# App Image Installer

A small command-line tool that installs [AppImages](https://appimage.org/) on
Linux for the current user.

An AppImage is a single self-contained file. That makes it easy to download, but
it doesn't show up on your `PATH` and it re-mounts itself every time it runs.
App Image Installer unpacks the AppImage once, puts it in a predictable place,
and links it so you can run it by name from any terminal.

> **Status:** early development. The CLI below is the planned interface and may
> change before the first release.

## How it works

Given `~/Downloads/MyApp-1.2.3-x86_64.AppImage`:

1. **Extract.** The AppImage's embedded filesystem is unpacked into a temporary
   directory.
2. **Install.** The extracted files are moved to `~/.local/share/{app}`, for
   example `~/.local/share/myapp`.
3. **Link.** A symlink is created at `~/.local/bin/{app}` that points to the
   app's entry point, `~/.local/share/{app}/AppRun`.

```text
~/.local/
├── bin/
│   └── myapp -> ~/.local/share/myapp/AppRun
└── share/
    └── myapp/
        ├── AppRun
        ├── myapp.desktop
        ├── myapp.png
        └── usr/...
```

After installing, run the app with:

```sh
myapp
```

The app name `{app}` comes from the AppImage file name with the version,
architecture, and `.AppImage` extension removed, in lowercase. Use `--name` to
pick a different one.

Everything is installed per user. No root access or `sudo` is needed.

## Requirements

- Linux (x86_64 or aarch64)
- `~/.local/bin` on your `PATH`. Most distributions add it automatically once
  the directory exists. If not, add this to your shell profile:

  ```sh
  export PATH="$HOME/.local/bin:$PATH"
  ```

## Installation

Build from source with Cargo:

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
| `uninstall <APP>` | Remove an installed app and its symlink. |
| `update <APP> <APPIMAGE>` | Replace an installed app with a newer AppImage. |
| `list` | List the apps installed by this tool. |
| `help` | Show help for the tool or a command. |

### `install`

```text
app_image_installer install [OPTIONS] <APPIMAGE>
```

| Argument / option | Description |
|---|---|
| `<APPIMAGE>` | Path to the `.AppImage` file to install. |
| `-n, --name <NAME>` | App name to use for the install directory and command. Defaults to a name derived from the file name. |
| `-f, --force` | Replace an existing install or an existing file in `~/.local/bin` with the same name. |
| `--no-desktop` | Don't install the `.desktop` entry and icon into the application menu. |
| `--remove-source` | Delete the original `.AppImage` file after a successful install. By default it is left where it is. |

### `uninstall`

```text
app_image_installer uninstall [OPTIONS] <APP>
```

| Argument / option | Description |
|---|---|
| `<APP>` | Name of the installed app. |
| `-y, --yes` | Don't ask for confirmation. |

Removes `~/.local/share/{app}`, the `~/.local/bin/{app}` symlink, and any desktop
entry and icon created at install time. It only removes files it installed.

### `update`

```text
app_image_installer update [OPTIONS] <APP> <APPIMAGE>
```

| Argument / option | Description |
|---|---|
| `<APP>` | Name of the installed app. |
| `<APPIMAGE>` | Path to the new `.AppImage` file. |
| `--remove-source` | Delete the new `.AppImage` file after a successful update. |

The new version is extracted first. The old version is only replaced once
extraction succeeds, so a failed update leaves the old version working.

### `list`

```text
app_image_installer list
```

Prints each installed app with its install path.

### Global options

| Option | Description |
|---|---|
| `--data-dir <DIR>` | Where apps are installed. Default: `~/.local/share`. |
| `--bin-dir <DIR>` | Where symlinks are created. Default: `~/.local/bin`. |
| `--dry-run` | Print what would be done without changing anything. |
| `-v, --verbose` | Print more detail. Repeat for more (`-vv`). |
| `-q, --quiet` | Print only errors. |
| `-h, --help` | Print help. |
| `-V, --version` | Print the version. |

### Examples

Install an AppImage under its default name:

```sh
app_image_installer install ~/Downloads/MyApp-1.2.3-x86_64.AppImage
```

Install under a custom name and delete the download afterwards:

```sh
app_image_installer install --name myapp --remove-source ~/Downloads/MyApp-1.2.3-x86_64.AppImage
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

## Safety

- Nothing is written outside the data and bin directories, plus the desktop
  entry and icon locations under `~/.local/share` unless `--no-desktop` is used.
- An existing app or command with the same name is never overwritten without
  `--force`.
- Installs are extracted to a temporary directory first and moved into place at
  the end, so an interrupted install doesn't leave a broken app behind.
- An AppImage is a program from a third party. Only install AppImages from
  sources you trust.

## Development

```sh
cargo build
cargo clippy --all-targets
cargo test
```

The tool only runs on Linux. On Windows, build and test it in WSL2. See
[AGENTS.md](AGENTS.md) for the design notes and contributor guidelines.
