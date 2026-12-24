# Contributing to Frameguin

Issues and pull requests are welcome at
<https://github.com/valeronm/frameguin/issues>.

Frameguin is developed and tested on the Laptop 13 Pro (Intel Core Ultra
Series 3). Other Framework boards should work, and
[`docs/hardware/boards.md`](hardware/boards.md) lists what each is
expected to offer and read (on the Desktop, that is no controls yet — only the
Hardware and Readings windows). Reports from other boards are especially useful:
include the output of `frameguin --debug-info`, which is also available behind a
copy button in main menu → **About Frameguin** → **Troubleshooting**.

## Build from source

`mise install` provides the pinned Rust toolchain; without
[mise](https://mise.jdx.dev), install the Rust version pinned in `mise.toml`.
Then install the system libraries:

```sh
# Debian and Ubuntu
sudo apt install libgtk-4-dev libadwaita-1-dev libudev-dev libglib2.0-dev-bin pkg-config build-essential
# Fedora
sudo dnf install gtk4-devel libadwaita-devel systemd-devel glib2-devel pkgconf-pkg-config gcc
```

Build and install under `/usr/local`:

```sh
dev/install.sh
```

Running `git pull` and `dev/install.sh` again updates the installation in place.
`dev/install.sh` runs `dev/build.sh` (`cargo build --release` stamped with the
current commit) followed by `sudo ./install.sh`. The commit stamp lets the About
window and bug reports distinguish a checkout build from a release.

A debug build (`target/debug/frameguin`) talks to whichever daemon is installed,
so daemon changes need `sudo ./install.sh` first. The app runs as a single
instance: quit the resident one before launching a new build.

The checks below also need [Node.js](https://nodejs.org), which tests the
script the app loads into KWin on Plasma.

## Checks

CI rejects pull requests that fail any of these:

```sh
cargo fmt --all --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
node --test app/src/kwin/script.test.js   # the script KWin runs
shellcheck install.sh packaging/*.sh
```

## Documentation

- [`docs/architecture.md`](architecture.md) — codebase layout and layer
  boundaries; start here before changing code.
- [`docs/hardware/`](hardware/) — hardware behavior and firmware quirks.
- [`docs/release.md`](release.md) — cutting a release.
