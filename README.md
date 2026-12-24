# Frameguin

Control your Framework laptop's hardware from a desktop app or tray icon —
charge limits, haptic touchpad, LEDs, live readings, and part details, without
running terminal commands as root.

[**Install**](#install) · [**Latest release**](https://github.com/valeronm/frameguin/releases/latest) · [**Report a bug**](https://github.com/valeronm/frameguin/issues)

<p align="center">
  <img src="docs/screenshots/power.png" alt="The Frameguin window on its Power tab: the charger and battery, and the charge limit and charge speed" width="30%">
  <img src="docs/screenshots/input.png" alt="The Input tab: the touchpad's haptic intensity and click force, and the touchscreen switch" width="30%">
  <img src="docs/screenshots/lights.png" alt="The Lights tab: the power button LED's level, and the charging LED's lit side and switch" width="30%">
</p>

## What it does

The main window adapts to your board and shows only the controls it supports:

- **Power** — charger and battery status, charge limit, and charge speed.
- **Fans** — the temperature and fan speed, how early the fan starts, or a
  fan curve Frameguin runs the fan along in place of the firmware, picked as
  a shape, set as a constant speed that still rises to full speed near the
  processor's limit, or drawn point by point.
- **Input** — haptic touchpad intensity and click force, plus a touchscreen toggle.
- **Lights** — power button LED brightness, a fingerprint indicator that blinks
  the power button while the fingerprint reader waits for a finger, and
  charging LED controls.

Two companion windows show what your machine is doing and what is inside it:

- **Readings** — live battery health and power draw, USB-C port attachments and
  negotiated power (with per-port switches), battery extender, chassis and input
  deck state, privacy switches, temperatures and fans, and the embedded
  controller's last restart and forced power-offs.
- **Hardware** — detected parts with their identity and firmware versions.

<p align="center">
  <img src="docs/screenshots/port.png" alt="The Readings window's USB-C ports page: an outline of the machine with what each port carries, and the charging port's contract, measured voltage and cable" width="40%">
  <img src="docs/screenshots/hardware.png" alt="The Hardware window on the mainboard: its part number, BIOS and EC versions" width="48%">
</p>

### Tray menu

Everyday controls — charger and battery status, charge limit, charge speed, the
fan's start or curve shape, and the touchscreen — live in the tray menu. Clicking the icon (double-clicking on
GNOME) shows the window, or hides it when it is the one in use. Closing the
window hides it to the tray; **Quit** exits. Enable **Start at login** in
Preferences to start directly in the tray. The tray icon takes the panel's
text color; enable **Colored tray icon** to show it in orange instead.

On KDE Plasma with Wayland, the window opens where you last moved it to, also
after a new login. Until you move it, a click on the icon opens it next to the
icon.

<p align="center">
  <img src="docs/screenshots/tray.png" alt="The Frameguin tray menu: the charger and battery, the charge limit and charge speed, and the touchscreen" width="280">
</p>

> **After a restart or sleep:** Firmware resets the charge limit and power
> button LED to BIOS defaults at boot, and turns the touchscreen back on after a
> lid open, suspend, or restart. The fan setting is lost when the embedded
> controller restarts, as it does after a power-off on battery. Enable **Restore settings** in Preferences to
> reapply the charge limit, charge speed, power button LED level, fan setting,
> and touchscreen state automatically after boot or resume. (Switched-off LEDs still
> re-enable at restart.) A fan curve needs none of that: Frameguin keeps
> following it after a sleep or a restart until you turn it off, and hands
> the fan back to the firmware whenever its service stops.

## Install

Requires x86_64 Linux with GTK 4, libadwaita 1.5+, systemd, and polkit (Ubuntu
24.04+, Fedora 40+, Debian 13+, Arch, etc.) on a Framework computer. On other
architectures, [build from source](docs/CONTRIBUTING.md#build-from-source).

> **GNOME users:** Stock GNOME needs the
> [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/)
> for the tray icon (preinstalled on Ubuntu). KDE and Xfce work out of the box.

### Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/valeronm/frameguin/main/packaging/get.sh | sh
```

The script downloads as your user and uses `sudo` only for the installer
([packaging/get.sh](packaging/get.sh)). Re-run it to update. To remove:

```sh
sudo /usr/local/libexec/frameguin-uninstall.sh
```

### Homebrew

With Homebrew 7+:

```sh
brew tap valeronm/frameguin https://github.com/valeronm/frameguin
brew trust --cask valeronm/frameguin/frameguin
brew install --cask valeronm/frameguin/frameguin
```

Update or remove with `brew upgrade --cask frameguin` and
`brew uninstall --cask frameguin`. Relaunch the app after upgrading; saved
settings in `/var/lib/frameguin` are preserved.

<details>
<summary>Manual install from release tarball</summary>

Download `frameguin-<version>-x86_64-linux.tar.xz` and its `.sha256` file from
the [latest release](https://github.com/valeronm/frameguin/releases/latest),
then run:

```sh
sha256sum -c frameguin-*-x86_64-linux.tar.xz.sha256
tar -xJf frameguin-*-x86_64-linux.tar.xz
sudo ./frameguin-*-x86_64-linux/install.sh
```

</details>

Once installed, launch Frameguin from your app grid or by running `frameguin`.

## How it works

The GUI runs unprivileged and talks over D-Bus to a small system service
(`frameguin-daemon`) that starts on demand and exits when idle — unless it is
watching the fingerprint reader for the power button's blink, which only a
running daemon can do.

- **Root isolation:** Only the daemon touches the hardware, accepting a fixed,
  validated set of operations.
- **Polkit authorization:** Changes need no password in an active local session,
  are refused in inactive sessions, and prompt for admin authentication over SSH
  or similar. Reading hardware state is open to local users.
- **Hardware detection:** Controls are probed at runtime, so boards get every
  control they support.

Hardware behavior and firmware quirks are documented in
[`docs/hardware/`](docs/hardware/).

## Troubleshooting

- **"No Framework hardware detected"** — the machine is not a Framework computer
  (third-party mainboards are not supported).
- **"No controls for this board"** or **missing controls** — only controls your
  board supports are shown. If something your hardware supports is missing, open
  an issue with `frameguin --debug-info`.
- **"frameguin-daemon isn't answering"** — check the daemon log with
  `sudo journalctl -u frameguin-daemon.service`.
- **No tray icon on GNOME** — install the
  [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/).
- **Password prompt on every change** — polkit requires authentication outside
  an active local session.

## Alternatives

Other community tools target the same hardware (see
[`docs/comparison.md`](docs/comparison.md) for a feature-by-feature comparison):

- **[framework_tool](https://github.com/FrameworkComputer/framework-system)** — Framework's official CLI (uses `sudo`).
- **[YAFI](https://github.com/Steve-Tech/YAFI)** — GTK4/libadwaita GUI that talks to the EC directly.
- **[framework-tool-tui](https://github.com/grouzen/framework-tool-tui)** — terminal dashboard run under `sudo`.
- **[framework-control](https://github.com/ozturkkl/framework-control)** — background service with a browser UI.

## Contributing & License

Contributions, bug reports, and reports from other Framework boards are welcome
— see [docs/CONTRIBUTING.md](docs/CONTRIBUTING.md) for building from source, running
checks, and codebase docs.

Frameguin is pre-1.0 and licensed under the [MIT License](LICENSE). This is a
community project, not affiliated with or endorsed by Framework Computer Inc.
"Framework" and the gear logo are trademarks of Framework Computer Inc.
