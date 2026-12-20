# Controls

Every control the daemon sets, and what each survives. The mechanism behind
each row is in the file the row links to; [`parts.md`](parts.md) is the
matching index by part, and [`boards.md`](boards.md) the index by board.

## Contents

Every heading in the file appears here.

- [What survives what](#what-survives-what)

## What survives what

Every control's persistence in one grid. Each row links to the file that
carries the mechanism and how it was established; nothing here is stronger
than the section it points at, so a row reading Unknown, or one whose
section marks its finding untested, means exactly that.

| Control | Suspend | Reboot | EC restart |
|---|---|---|---|
| [Charge limit](battery.md#persistence) | Kept | **Lost** | Kept |
| [Charge current limit](battery.md#persistence) | Kept | Kept | **Lost** |
| [Power button LED level](led.md#persistence) | Kept | **Lost** | Kept |
| [Power button LED darkness](led.md#persistence) | Kept | **Lost** | **Lost** |
| [Power button fingerprint blink](led.md#power-led-blink) | Kept | Kept | Kept |
| [Charging LED color](led.md#persistence) | Kept | **Lost** | **Lost** |
| [Keyboard backlight](keyboard-backlight.md#persistence) | Kept | Kept | Kept |
| [Haptic touchpad](touchpad.md#persistence) | Kept | Kept | Kept |
| [Touchscreen, pad route](touchscreen.md#persistence) | **Lost** | **Lost** | not a case |
| [Touchscreen, panel route](touchscreen.md#persistence) | Unknown | Unknown | Unknown |
| [USB-C port enable](usb-c.md#persistence) | Kept | Kept | **Lost** |
| [Input deck mode](chassis.md#persistence) | Kept | Kept | **Lost** |
| [Fixed fan duty](thermal.md#persistence) | **Lost** | **Lost** | **Lost** |
| [Fan curve](thermal.md#persistence) | Kept | **Lost** | **Lost** |

On `hx20` and `hx30` the charge current limit is also lost at every
suspend and shutdown.

The USB-C port enable's EC-restart cell is the Laptop 13 Pro's, the one
board that resets its PD controllers on the EC's way into a reboot.

The input deck mode's EC-restart cell is the Laptop 13's; a Laptop 16 saves
the mode to flash. Every cell of that row is from the source, untested.

The pad route loses its setting to a fourth event the columns cannot carry —
the lid opening — and the panel route is the Laptop 12's, where none of the
pad's findings apply.

The fingerprint blink is the daemon's rather than the EC's: its switch is in
the daemon's state file, and the daemon carries it out while it runs, ending
a blink before a sleep and handing the LED back as it found it. Every cell of
that row is from the source, untested.

The fan curve is the daemon's rather than the EC's: the daemon hands the
fans back before a sleep, as it does a fixed duty, and takes them again on
the resume, so its Suspend cell holds while the daemon runs. Every cell of
the two fan rows is from the source, untested.
