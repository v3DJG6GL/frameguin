# Architecture

How the code is arranged, and why. `CLAUDE.md` covers how to work on it;
[`hardware/`](hardware/) covers what the machine does. This is the shape the code is
moving to, one device at a time — the last section says how far it has got.

## Vocabulary

One meaning per word, and each word names one place in the tree.

- **Transport** — how the machine is reached: the EC, HID, a GPIO pad, the
  kernel's LED class, the firmware's SMBIOS table. `hardware/src/<name>.rs`.
- **Role** — what a device, or the mirror beneath it, needs of a transport,
  as a trait a stub can stand in for: `HapticPad`, `TouchSwitch`, `Store`. Declared beside the transport
  that fulfills it — or, where two transports can, beside the arbitration
  that picks one.
- **Device** — a thing detection finds on the machine: the haptic touchpad,
  a memory module, the battery. `hardware/src/device/<name>.rs`, one module
  each, a control's being a struct holding its roles and the mirror for what
  it cannot read back. A
  device is what is *found*; what it *offers* is which of the two facets
  below it has.
- **Part** — the facet "something a person bought and can replace as a
  unit": an `Identity`. The inventory is a `Vec<Identity>`. A device that is
  a part and no control is a module whose `detect` answers its identities
  alone, memory being one per slot.
- **Control** — the facet "something that can be read, and usually set": one
  trait per device in `contract` — `BatteryControl`, `TouchpadControl`,
  `TouchscreenControl`, `PowerLedControl`, `ChargingLedControl`, `PortsControl`,
  `ChassisControl`, `PrivacySwitchesControl`, `ThermalControl`, `UsbControl` — with one async fn per
  operation and three implementations, the device itself, the bus, and a
  stub. A trait with only getters is a control all the same:
  `UsbControl` sets nothing, the devices on the root ports being only read. `DeviceError` is the one error every control and every
  detection raises.
- **Board** — what the firmware reports about the machine, vendor and
  product, beside the `Platform` those two settle: `contract::Board`, answered
  through `BoardControl` — by the root interface over the bus — and kept in
  `Controls` beside the controls detected on it.
- **Platform** — which Framework board this is, as one enum variant:
  `contract::Platform`. The DMI product strings behind it are matched in
  `hardware/src/dmi.rs` and go no further, so every table keyed on a board —
  the port layout, the mainboard's catalog entry, the touchscreen's pad —
  keys on the variant rather than on a string. `Platform::Unknown` covers a
  machine that is not this hardware and a board newer than the build alike,
  which is why the vendor, not the platform, answers whether this is
  Framework hardware.
- **Series** — the machine a board is a generation of: `contract::Series`,
  derived from a `Platform` and never carried over the bus.
- **Interface** — the D-Bus surface for one device's control, on
  `Served<Device>`. `daemon/src/interface/<name>.rs`. The root interface,
  for what belongs to no device, is `Daemon`'s own.
- **Bus** — the implementation of every control trait over the daemon's
  interfaces, and of `BoardControl` over its root interface, each operation
  a call on the daemon. `wire/src/bus.rs`, `Bus`.
- **Daemon**, on the app side — its end of the daemon: the connection and
  the controls detection registered, with the board they run on, dialled
  and asked for on first use.
  `app/src/daemon.rs`, `Daemon`.
- **Client control** — the app's side of one control: its read and its
  commands. `model/src/control/`, registered in `Controls`.
- **Words and presets** — how the app shows a control: every word for a
  value, the presets a control offers with the row each one sits on, the
  names for `model`'s curated facts, where a reading's marks sit along the
  line it is drawn on, and the catalog of what a part is sold as.
  `modelview/src/`.
- **Reading** — one pass over the controls for what a `Request` asks,
  every extra arriving or not: `model/src/reading.rs`. The app's feed
  (`app/src/reading.rs`) decides when to take one and who is shown it.
- **Group** — the window's widgets for one control. `app/src/window/`.

Nothing on the app side is called a device; "device" is reserved for the
real thing, and `GetDevices` is the inventory of devices as parts.

## One interface, three implementations

`contract` declares one control trait per device — `TouchpadControl`, and the
rest as they move — with one async fn per operation, and one error,
`DeviceError`, whose variants are the kinds a D-Bus error comes in plus the
two only the bus raises: `Absent` and `Unreachable`. Everything that talks to a control talks through those traits, and
there are three implementations:

- **Device** — `frameguin-hardware`, the library that links the hardware
  libraries. Its `device::<name>` types implement the traits by touching the
  machine, argument checks included, so a caller linking the crate gets the
  same refusals the bus would give.
- **Bus** — `wire`'s `Bus`, implementing every trait by calling the daemon,
  which runs the device.
- **Stub** — a test's, answering on the spot.

The bridge is therefore optional by construction: a process that links
`frameguin-hardware` needs no daemon. What ships keeps the bridge, because
the split is the security model: `frameguin-daemon` runs as root, links the
hardware crate and serves it over `io.github.valeronm.Frameguin`; `frameguin`
is the GTK app, links no hardware code, and is the only process a user
interacts with. The interface is private to the pair — they are built,
installed and upgraded together — so renaming, dropping or regrouping a
method is a free change.

What the daemon adds over the device is the idle clock, the polkit check
every setter makes before anything else, and for the power LED and the fan
the threads a blink and a curve are driven on, with the hand-back before a
sleep. The argument check and the skip of
a write already in place are the device's, inside its setter, so a caller
that came straight to it gets the same answers.

## Rows are layers, columns are devices

A device — the battery, the power button LED, the haptic touchpad, the
touch panel, the USB-C ports, the USB devices on the root ports, the
chassis, the privacy switches, the temperature sensors and fans, the EC's
log of its restarts and the power-offs it forced — is one column that
crosses every layer the same way. A layer is one row that every device
crosses. What a device must not know lives in another column; what a layer
must not link lives in another row.

A column need not reach every row: a USB-C port is switched off rarely and
kept that way, so the ports have no tray item and no group of their own in
the main window — a column stops where it runs out of things to be. Their
switches sit on the ports' page in Readings, and they put one row in the
Charging State group, that being the question it answers: what is coming
in, beside what the pack is doing about it — which is why that group is
named for the subject rather than for the battery whose control it otherwise
holds. The chassis, the privacy switches and the EC's log put nothing in the
main window at all; their columns end at the Readings window. The
temperature sensors and fans are read there too, and put a tab in the main
window, the Fans tab: the cooling state over the one Fan group, where the
fan starts under the EC's logic or which curve Frameguin runs it along. The EC's log is not in the reading
either: an EC restart takes the host down, so it is fixed for the app's run
and its page reads it when shown. The USB devices end at the Readings window
too, and are placed under their port by `model::port` rather than by the
daemon, which knows the board's name but not where its sockets are.
The battery extender is a feature of the
battery's column rather than a column of its own, and still takes a Readings
page beside the pack's: a page is drawn for what a reader looks for, not
for the column behind it. By the same measure the input deck, a feature of
the chassis, is a group on the Chassis page, its mode and its reset
included.

| Layer | Crate | Links | Owns | Must not know | Tested against |
|---|---|---|---|---|---|
| Groups, tray | `app` | GTK, libadwaita, ksni, `model`, `modelview` | Widgets, toasts, the sync guard, timers, the tray thread's copy of each value | Which daemon operation a command becomes; any preset's value | Kept thin; the widgets not at all, a pure function beside them in place |
| Client controls | `model` | `contract` | One object per control: its read, and what a read leaves that its presets derive from; its commands | GTK, the bus, another control's trait | A stub of the control trait |
| Words and presets | `modelview` | `model`, `contract` | Every word for a value, the preset tables with their rows, the names for `model`'s curated facts, where a reading's marks sit along its line, the catalog of what a part is sold as | GTK, the bus | Plain unit tests over fixture values |
| Control traits | `contract` | serde, zvariant | One trait per device, one async fn per operation; the values they carry and the encoding those cross the bus in; `DeviceError` | How an operation is reached; the bus | Its own encodings, round-tripped |
| Bus | `wire`, `daemon` | zbus, polkit | One proxy per interface, `Bus` implementing the traits over them, and how `DeviceError` crosses (`wire`); `Served<Device>`, authorizing every write attempt before anything else (`daemon`) | Anything that touches hardware (`wire`); which EC command a role sends (`daemon`) | Its own `wire` proxies over a socket pair, the devices on the same stubs |
| Devices | `hardware` | `contract` | `detect()`, the control impl with its argument checks and skips, the part's `Identity`, mirrors under a declared lifetime, arbitrations | The bus, polkit | The stub per role and the store in memory, in `hardware::testing` |
| Roles | `hardware` | — | One trait per hardware need: `Charger`, `Pack`, `PowerLedEc`, `LedClass`, `SideEnables`, `HapticPad`, `TouchSwitch`, `PdPorts`, `Outputs`, `ChassisEc`, `PrivacyEc`, `EcLogEc`, `ThermalEc`, `Store`, `UsbTree` | Who calls them | — |
| Transports | `hardware` | `framework_lib`, hidapi, libc | `Ec` and its lock, the sysfs LED node, the GPIO pad, the panel and touchpad HID, the SMBIOS table, the state file, the sysfs USB tree, the net, DRM and SCSI classes | Devices, policy, the bus | The machine |

The two trait rows are the seams. A stub replaces the real thing at either,
which is what makes the logic on both sides testable: the skip rule, a mirror's
lifetime and the power LED's release order on the device side, the
snapshot's movement under a refused write on the app's.

### One device, top to bottom

- **`hardware/src/device/<name>.rs`** — `detect()` answering whether the
  device is there and which of its operations work (the probe rule, beside
  the operations it vouches for), keeping the identity detection saw; the
  mirror for what cannot be read back, cut from `Mirrors` under the
  device's own key and the lifetime of whatever holds the value; the
  `Wanted` beside it for what firmware moves back, recorded by the setter
  and written back by its `Restorable` impl;
  `impl <Name>Control` with the argument checks inside it; its `Identity`
  where it is a part. The
  device holds its transport as a `dyn` role, and `Mirror`s whose store is a
  `dyn` role beneath them — so it is constructible without hardware — and
  nothing of the
  bus, so it is constructible without a connection.
- **`daemon/src/interface/<name>.rs`** — the
  `#[interface(name = "io.github.valeronm.Frameguin1.<Name>")]` impl on
  `Served<Device>`, forwarding through the control trait with the bus's
  order around it.
- **`contract`** — `<Name>Control` and the vocabulary its values travel in,
  beside the strings both binaries must spell alike.
- **`wire`** — `<Name>Proxy` for that interface, and `Bus` answering
  `<Name>Control` through it.
- **`model/src/control/<name>.rs`**, or `<name>/` where it outgrows one
  file — `<Name><H: <Name>Control>` holding an
  `Rc<H>`; `detect()` by its features where its interface carries them, and
  otherwise by its own first read; a `read()` answering what the
  device reports — the `contract` type it travels in, or a `Snapshot` of its own
  where the settings read together are plain values (`Copy`, `Send`, so the
  tray can hold one where it shows the control); commands that call the
  hardware; its defaults.
- **`modelview/src/<name>.rs`** — the presets, rows and labels the
  front-ends showing it draw from.
- **`app/src/window/<name>.rs`** — the `PreferencesGroup`, `gate(control)`
  showing it where the device is, the functions moving its widgets to a
  read under the sync guard, and handlers dispatching to the control's
  commands; `window/mod.rs` places the group on a tab with `add_tab`.
- **`app/src/tray.rs`** — for a control the menu offers, one item, drawn
  from its snapshot and labels.

### The daemon's side

Every interface is registered at the one object path, and only where
`detect()` found the device. The interfaces present at the path are the
inventory of controls: `busctl introspect` shows exactly what was detected,
and a call to an absent device fails at the bus rather than in a
`NotSupported` every method spells. Detection runs at startup, before the
name is claimed, since registration needs its answer.

Presence therefore gates acceptance, where the probe rule used to gate only
the offer. A device whose detection fails transiently is off the bus until
the daemon's next start. The rule's stronger case is kept: a *feature* — the
power LED's custom levels, the pack's condition — is offer-only, and no
method refuses a call on the strength of one.

The power LED's column reaches further into the daemon than its
interface. Its blink while the fingerprint reader waits is the daemon's
own policy, switched by a setting in its state file, so it runs only while
the daemon does: `daemon/src/fingerprint.rs` listens to fprintd on a
connection of its own and drives the device's `Blink` on a thread,
stamping the idle clock while the switch is on so the daemon does not exit
from under it. When a run starts, lights and ends is
`hardware/src/blink.rs`'s, apart from the device so the schedule is tested
without an LED or a clock; who the LED is handed back to is the device's,
under the same lock as its setters. `daemon/src/stop.rs` takes the stop
signals and hands a blinking LED back before the daemon exits.

The fan's column reaches as far. A curve is the daemon's own policy too,
its switch and its curve kept in the state file, so it runs only while the
daemon does: `daemon/src/curve.rs` ticks the device's `Fans` on a thread
every two seconds, stamping the idle clock while a curve is followed. What
speed a curve asks for and how far a tick moves toward it is
`hardware/src/fan_curve.rs`'s; that the EC holds a speed until told
otherwise is why every end of the daemon hands the fan back — the stop
signal through `stop.rs`, and a daemon that was killed or crashed through
its service's `ExecStopPost=`, which runs the binary with
`--hand-back-fans` and no bus. A daemon hung without exiting is killed by
systemd's watchdog, which `daemon/src/watchdog.rs` answers from the curve's
thread after each tick, so the same stop runs.

The logic that protects hardware stays on the root side, in the device:
validating arguments, ordering a level write before the LED is handed back,
believing a mirror only for the lifetime of whatever holds the state it
claims. Any client gets
that, which is why it cannot live in the app.

### The app's side

The app takes every control trait from `wire`'s `Bus`, on one connection
dialled once per run. A client control is one object shared by
every window and the tray, and the pack's reading is taken once and fed to
every view showing it — a window and a report showing one pack must show one
reading. A command returns what happened, and one place in the window turns
that into a toast, a push to the tray and a move of the group; the tray
holds an `Option` per value in `TrayValues` and merges value-wise, a push
carrying only what the write moved.

`model` and `modelview` link neither GTK nor the bus — `model` links only
`contract`, which reaches no D-Bus, and `modelview` those two — and Cargo
enforces it: the tray draws from both on ksni's own thread, and theirs are the no-GTK rules
here the compiler checks. `model` is single-threaded by design: `Rc`, `Cell`,
`async fn` in traits without `Send`, because the app has one thread and a
stub answers on the spot.

## Parts and controls

A machine built from modules has two things to say about a device, and they
are asked differently.

A **control** is asked through its own trait — `TouchpadControl` and the
rest — because a caller of a control has to know which device it is talking
to. There is no common trait over controls, and none is wanted: nothing
loops over controls without knowing which one it holds. The restore is the
one loop that does not need to — every device with a wanted value writes it
back the same way — and `hardware::restore::Restorable` is its trait,
implemented by those devices alone.

A **part** is what it is through one common type, an `Identity` — kind,
vendor, the name a registry gives that vendor, model, part
number, serial, the identifier it announces itself by, prefixed with its space
(`hid:093a:1343`, `dmi-slot:LPCAMM2_0`, `dmi-board:FRANMJCP07`), every
firmware it would report, and whatever else it announced as typed details
— a capacity in bytes, a resolution in pixels, a speed in MT/s — because its caller iterates the
machine's bill of materials without caring what any entry does. `Identity`
lives in `contract`, being what that caller receives: the daemon collects one
per part at startup, `GetDevices` answers with the list, and the app's parts
window draws it with the words `modelview::part` gives. Those words include
every detail, label and value alike, and every firmware's name, so `hardware` sends numbers
rather than sentences, and the debug report's listing, spelled by the same
module, names every detail and firmware as the window does, its own field
keys aside. Detection sees the identity
anyway, so a device keeps it rather than reducing it to a bool. A device
that is a part and nothing else — the mainboard, a memory module — has
nothing to hold beyond that identity, so its module answers the `Identity`
itself rather than a struct wrapping one; a control that is also a part,
the battery or the touchpad, keeps its identity beside its roles.

The two facets are not one list. A memory module or an expansion card is a
part with no control; the power button LED is a control that is no part, and
so is the touch controller, whose version is firmware on the panel it sits
in front of; the mainboard is a part the daemon reads and never sets, and
its BIOS, its EC, its USB-C power delivery controllers, its USB4 retimers
and its Management Engine are firmware it runs rather than parts of
their own — what is soldered to the board is not a part, there being no such
thing to order. So the inventory is its own
list, a control's device is on it only where it happens to be a part, and
the bus carries it as one method on the root interface —
`GetDevices -> Vec<Identity>` — beside the per-device control interfaces. Where a part maps to
something purchasable — the pad's descriptor names nothing, the part a
person buys is Framework's — that is `modelview::part::catalog`, a curated
table keyed per kind on whichever of a part's announcements is guaranteed
to be there, and on the machine's series where what a part announces does
not say which machine it is listed for:
one sensor is sold as a kit per machine, and only the series tells the kits
apart. Words about values, beside the labels; the device keeps what
detection saw, not the word.

## Adding a control

One edit per row: a variant or method in `contract`, and for a new
interface its proxy in `wire::Proxies` and its trait in `wire::Bus`; the
device module in `hardware`, or a method
in one that exists, with a stub in `hardware::testing` for any role it
adds; its interface in the daemon, and its field in `device::Devices` with
the line in `device::detect()` that fills it, which is what puts it on the
bus and in front of the proxies in `interface/tests.rs`; the client control
in `model`; its words and presets in `modelview`; the group, or for a
control rarely needed its place on its part's Readings page; the tray item,
where the menu offers it; its rows
in `docs/hardware/controls.md` and `docs/hardware/boards.md`, and its
cell in `docs/comparison.md`. What another device shares is a line in a struct or a fan-out — the
`Devices`, `Proxies` and `Controls` fields, the window's `gate`, `watch`,
`load_values` and `connect_handlers` arms, the daemon's `each_restorable` line
for a device with a wanted value — never a body. Adding a part with
no control is one device module whose
`detect` answers its `Identity`, and its line where `device::detect()`
collects the inventory.

## Migration

Devices move one at a time, each as one commit carrying that device through
every layer. The first carried the scaffolding the rest reuse: the keyed
`Store`, the shared `Service`, `Served`, the `model` crate and its traits.

Order: touchpad, touchscreen, power LED, battery. Smallest column first, the
one with the most shared state last.

Every control has moved: **touchpad, touchscreen, power LED, battery**.
Parts with no control: **mainboard, memory, storage, Wi-Fi, display, camera,
fingerprint reader**.
The keyboard
backlight, which the app never showed — the desktop already carries it on
its own keys — was dropped rather than moved.

A device detects itself at both ends — in `hardware` by its own probe, in
`model` by its own first read (the feature list, where its interface carries
one), which an unregistered interface answers with
`DeviceError::Absent`, which only the bus raises, so a present device's own
`NotSupported` cannot read as absence. There is no capability
list: presence is the interface being on the bus, and the features a device
offers beyond presence travel on its own interface. The root interface
carries only what belongs to no device — the board, the inventory, the
daemon's build, and the restore switch with the `Restore` call that
`frameguin-restore.service` makes after a boot, a resume and an install,
and the `PrepareSleep` call `frameguin-sleep.service` makes before a sleep,
which ends a blink and pauses a curve.
