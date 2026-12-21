# Temperature sensors and fans over the EC

The temperature sensors, fans and their thresholds, read, and the fans
driven at a duty of the user's in place of the EC's own. The EC calls are
`hardware/src/ec.rs`; the decoding is `hardware/src/thermal.rs`, apart from
`ec.rs` so it is testable without an EC; what a curve asks of the fans and
the step toward it is `hardware/src/fan_curve.rs`; the device is
`hardware/src/device/thermal.rs`, and the thread a curve is followed on
`daemon/src/curve.rs`. [Fan control](#fan-control) is what the EC does with
the fans on its own; [Setting the fans](#setting-the-fans) is taking them
from it.

Each section holds what the EC tree or this code establishes, then under
**Observed** what was read on a machine. Every observation is from the
Laptop 13 Pro (Intel Core Ultra Series 3), `sakura`.

## Contents

Every heading in the file appears here.

- [The memmap sensors](#the-memmap-sensors)
- [The fans](#the-fans)
- [Fan duty](#fan-duty)
- [Fan control](#fan-control)
  - [Fan limits by board](#fan-limits-by-board)
- [Setting the fans](#setting-the-fans)
- [What a curve follows](#what-a-curve-follows)
- [Persistence](#persistence)
- [Sensor names](#sensor-names)
- [The processor die's ceiling](#the-processor-dies-ceiling)
- [Thresholds](#thresholds)
- [Throttle status](#throttle-status)
- [Open](#open)
- [Sources](#sources)

## The memmap sensors

The sensors are in the EC's memory map, a [route](ec.md#routes) that costs
no host command, at offsets `EC_MEMMAP_TEMP_SENSOR` and, past
`EC_MEMMAP_THERMAL_VERSION`, `EC_MEMMAP_TEMP_SENSOR_B`.

| Range | Entries | Valid when |
|---|---|---|
| `0x00`–`0x0f` | 16 | always |
| `0x18`–`0x1f` | 8 | `EC_MEMMAP_THERMAL_VERSION` (`0x23`) is 2 or more |

Each byte holds kelvin less 200 (`EC_TEMP_SENSOR_OFFSET`), except for four
reserved values:

| Byte | Meaning |
|---|---|
| `0xff` | sensor not present |
| `0xfe` | sensor error |
| `0xfd` | sensor not powered |
| `0xfc` | sensor not calibrated |

## The fans

`EC_MEMMAP_FAN` (`0x10`) holds four little-endian words, one per fan slot.
`0xffff` (`EC_FAN_SPEED_NOT_PRESENT`) means the slot is empty. A stalled fan
reads 0 (`EC_FAN_SPEED_STALLED`) on current firmware; `0xfffe`
(`EC_FAN_SPEED_STALLED_DEPRECATED`) is the same condition on older firmware
and is read the same way.

The EC exposes no fan names or positions. The Laptop 16's two fans are
placed as `framework_tool` names them, left and right.

## Fan duty

`EC_CMD_PWM_GET_FAN_DUTY` (`0x0027`) takes a fan's index in one byte and
answers that fan's duty as a `u32` percentage, 0 to 100. The handler is
`hc_pwm_get_fan_duty` in `common/fan.c`. `framework_lib` 0.6.6 has no
request for it, so the daemon sends it by number.

Two of the board branches declare the command: `fwk-sakura-20260429` and
`fwk-sunflower-dahlia-2026-09-30`. `sunflower` is also built from
`fwk-sunflower-26784`, which does not declare it
([`ec.md`](ec.md#which-board-the-ec-tree-calls-this-machine)).

### Observed

| Setup | Reading |
|---|---|
| Fan stopped | 0 |
| Fan at 2357 RPM | 23 |
| Fan at 2943 RPM | 32 |

## Fan control

`sakura` builds with `CONFIG_PLATFORM_EC_CUSTOM_FAN_CONTROL=n` and
`CONFIG_PLATFORM_EC_FAN_RPM_CUSTOM=n`, which is the stock fan logic:

- `thermal_fan_percent` in `common/thermal.c` gives each sensor that holds
  both `temp_fan_off` and `temp_fan_max` a percentage:
  `100 * (t - off) / (max - off)` in whole numbers, held to 0 and 100.
- The highest percentage across the sensors goes to every fan, through
  `fan_set_percent_needed`.
- `fan_percent_to_rpm` in `common/fan.c` turns it into a target speed: 0
  for 0%, otherwise `((p - 1) * rpm_max + (100 - p) * rpm_min) / 99`, so
  1% is `rpm_min` and 100% is `rpm_max`.
- `fan_set_percent_needed` raises a target below `rpm_start` to it while
  the measured speed is under nine tenths of `rpm_min`.
- `fan_adjust_duty` in `zephyr/shim/src/fan.c` moves the PWM duty toward
  the target once the measured speed is off it by more than `rpm_deviation`
  percent. The step is 20, 10, 5, 3 or 1, larger the further off it is.
- `EC_CMD_PWM_GET_FAN_TARGET_RPM` (`0x0020`) answers the target as a
  `u32`, for fan 0 only: `hc_pwm_get_fan_target_rpm` takes no index.
- Consequence: the duty is the PWM value that holds the fan at its target
  speed. It is not the percentage a sensor was given, and a running fan
  does not read below the duty that gives `rpm_min`.

### Fan limits by board

The speed limits each board gives its fans and whose fan logic it builds,
on the branches [`boards.md`](boards.md#controls) lists. Only `sakura`'s
row is observed.

| Board | `rpm_min` | `rpm_start` | `rpm_max` | From | Fan logic |
|---|---|---|---|---|---|
| `sakura` | 1800 | 1800 | 6100 | `sakura/project.overlay` | stock |
| `marigold` | 2100 | 2100 | 6100 | `marigold/fan.dtsi` | its own |
| `azalea` | 2100 | 2100 | 6800 | `azalea/fan.dtsi` | stock |
| `lilac` | 2100 | 2100 | 6200 | `azalea/fan.dtsi` on its branch | stock |
| `sunflower` | 2000 | 2100 | 5600 | `laptop12/fan.dtsi`, or `sunflower/fan.dtsi` on its older branch | stock |
| `dahlia` | 2000 | 2100 | 5400 | `laptop12/fan.dtsi`, `rpm_max` set in `dahlia/project.overlay` | stock |
| `lotus` | 1000 | 1000 | 4000 and 3700 | `lotus/fan.dtsi`, two fans | its own |
| `tulip` | 1000 | 1000 | 3400 and 3100 | `lotus/fan.dtsi`, `rpm_max` set in `tulip/project.overlay` | `lotus`'s |
| `dogwood` | 600 | 600 | 2300 | `dogwood/fan.dtsi`, three fans alike | its own percentage |
| `hx20`, `hx30` | 1800 | 1800 | 6800 | `board/hx20/board.c`, `board/hx30/board.c` | stock |

- A board's own logic is `CONFIG_PLATFORM_EC_CUSTOM_FAN_CONTROL=y` for the
  percentage and `CONFIG_PLATFORM_EC_FAN_RPM_CUSTOM=y` for its mapping to a
  speed, both from the board's `src/thermal.c`. `marigold`, `lotus` and
  `tulip` set both; `dogwood` sets the first alone.
- `lotus` and `tulip` also set
  `CONFIG_PLATFORM_EC_CUSTOM_FAN_DUTY_CONTROL=y`, which replaces
  `fan_adjust_duty` with `lotus/src/fan.c`.
- `azalea`, and `lilac` as its variant, set none of the options, which
  default to off.
- `sunflower/src/thermal.c` and `dahlia/src/thermal.c` are not built: no
  source list in `zephyr/program/framework/CMakeLists.txt` names them, on
  either `sunflower` branch.
- `hx20` and `hx30` define neither option in `board.h`.
- `baseboard/fwk/build.mk` builds `baseboard/fwk/thermal.c` only under
  `CONFIG_FAN_VIRTUAL_TEMP`, which neither `hx20` nor `hx30` defines.
- `lotus/src/thermal.c` fills `board_fan_max` and `board_fan_min` from the
  expansion bay module. Where they are nonzero they replace the devicetree
  limits.
- `marigold/src/thermal.c` declares and reads the same tables, and nothing
  in its build assigns them. Consequence: they stay zero and the devicetree
  limits apply.

### Observed

The target by `EC_CMD_PWM_GET_FAN_TARGET_RPM` and the memmap, read
together under load:

| Read | Value |
|---|---|
| Target | 2885 |
| `cpu_f75303@4d` | 50 °C, 26% of its ramp |
| `local_f75397@4c` | 41 °C, 2% of its ramp |
| Every other sensor | below its `temp_fan_off` |
| Fan | 2917 RPM |

- 2885 is `fan_percent_to_rpm` of 26% with `sakura`'s limits.
- Consequence: the target is the highest percentage put through the stock
  mapping, and the fan runs close to it.

## Setting the fans

Two host commands take a fan from the EC's own logic and hand it back, both
handled in `common/fan.c`:

| Command | Handler | Versions |
|---|---|---|
| `EC_CMD_PWM_SET_FAN_DUTY` (`0x0024`) | `hc_pwm_set_fan_duty` | 0 for every fan, 1 for the one `fan_idx` names |
| `EC_CMD_THERMAL_AUTO_FAN_CTRL` (`0x0052`) | `hc_thermal_auto_fan_ctrl` | 0 for every fan, 1 for one, 2 adding a get of `is_auto` |

- `set_duty_cycle` takes the fan out of RPM mode, enables it for a nonzero
  duty, turns thermal control off for it
  (`set_thermal_control_enabled(fan, 0)`) and sets the duty.
- `thermal_control` in `common/thermal.c` still applies warn, high and halt
  with a fan out of thermal control; what it skips for that fan is the
  percentage alone, behind `is_thermal_control_enabled`. Consequence: the
  [thresholds](#thresholds) throttle and shut the machine down whatever
  drives the fans.
- `fan_set_percent_needed` is that skipped percentage's path, so its
  raise to `rpm_start` does not reach a fan out of thermal control.
  Consequence: a low enough duty may leave a fan stopped, and where that
  starts is the fan's own rather than anything the EC states; the one run
  measured is under Observed below.
- Version 2 of the auto command is on two branches alone,
  `fwk-sakura-20260429` and `fwk-sunflower-dahlia-2026-09-30`; every other
  branch [`boards.md`](boards.md#controls) lists takes versions 0 and 1 of
  both commands. Consequence: on most boards nothing answers whether a fan
  is under the EC's logic or a duty, so the daemon mirrors a fixed duty
  rather than reading it.
- `framework_lib` 0.6.7 sends version 1 of each where a fan is named,
  `fan_set_duty` and `autofanctrl`.

This code offers fan control where the memmap shows a fan and the firmware
offers version 1 of both commands (`Ec::offers`, the probe for a
write-only control), and writes every fan alike: a fixed duty, a curve's
duty, or the EC's own logic back.

### Observed

One run on `sakura`: a fixed duty set through the daemon, the machine idle
on the charger, its hottest sensor at 52 to 60 °C, each step held 15 s.

| Setup | Reading |
|---|---|
| Fan turning, lowered to 10 % | still turning, 947 RPM |
| Fan turning, lowered to 8 % | 0; 9 % not tried |
| Fan stopped, set to 6, 8 or 10 % | did not start |
| Fan stopped, set to 11 % or any step above | started within 1 s |
| 11, 15, 20, 25 % | about 1060, 1550, 2080, 2540 RPM |

- The speed is close to linear in the duty over that range.
- The EC's own logic never asks for less than `rpm_min`, 1800 on
  `sakura`, so it never runs a fan in that range.
- These are one fan on one board at one temperature. Other boards, other
  temperatures and older fans are unmeasured, and the app relies on none
  of these numbers: it asks first only before a fixed duty of 0 %.

## What a curve follows

A curve is followed on the hottest reading among the sensors the EC's own
logic weighs, those whose [thresholds](#thresholds) hold both
`temp_fan_off` and `temp_fan_max`, and on the hottest of all where no
sensor holds both (`curve_input` in `contract`). The EC weighs each
sensor's share of its own ramp rather than its temperature, so the two can
pick different sensors.

- On `sakura` all five sensors hold both, so the input is the hottest of
  the five. `peci-temp` is among them, which
  [reads no higher than 100 °C](#the-processor-dies-ceiling).
  Under a sustained compile it read 95 to 100 °C, as the kernel's
  `coretemp` package reading did, while the four thermistors read 39 to
  73 °C, so a curve there is followed on the die, and a die at its ceiling
  asks for the top of the curve.
- With no sensor that counts reading, the fans go back to the EC's logic
  until one reads, the EC's curve being safer than a duty held blind.
- A tick whose read or write the EC refuses hands every fan back too, and
  the next one tries again.
- The daemon writes every fan every two seconds while a curve is followed,
  and the write is what takes the fans back after the EC
  [handed them back](#persistence).
- A curve ends at 100 %, which the daemon refuses a curve without, so the
  hottest stretch of any curve takes the fans to full whatever it asks
  lower down.
- A stretch at 0 % stops the fans, which is how a curve keeps them off
  below a temperature.
- The step toward a new duty is limited in both directions and held on a
  small fall, so a sensor hovering at a point does not hunt; the numbers
  are `fan_curve.rs`'s, ported from framework-control.

## Persistence

| Value | Suspend | Reboot | EC restart | Source |
|---|---|---|---|---|
| Fixed duty | lost | lost | lost | handed back before the sleep by `PrepareSleep`, and `pwm_fan_start` re-enables thermal control for every fan on `HOOK_CHIPSET_RESUME` and `HOOK_CHIPSET_RESET`; an EC restart takes the host down with it |
| Curve | kept | lost | lost | paused before the sleep and taken up again by `Restore` on the way back; a reboot or an EC restart ends the daemon's run |

- `pwm_fan_stop`, on `HOOK_CHIPSET_SUSPEND` and `HOOK_CHIPSET_SHUTDOWN`,
  turns fan control off, except under `CONFIG_POWER_S0IX`, where it returns
  early in S0ix and S0S0ix.
- `CONFIG_POWER_S0IX` is on in `sakura`'s tree and on the `dogwood`,
  `hx20-hx30`, `lilac`, `sunflower-26784`, `sunflower-dahlia` and `tulip`
  branches, and off on `fwk-marigold-22606` and `fwk-lotus-azalea-19573`.
- `sakura`'s `power_sequence.c` notifies `HOOK_CHIPSET_SUSPEND` on S0 to
  S0ix and `HOOK_CHIPSET_RESUME` on S0ix to S0.
- Consequence: where `CONFIG_POWER_S0IX` is on, a manual duty outlives the
  entry into modern standby, so the fans would run at it through the
  sleep, while under the EC's logic they are managed through S0ix; it never
  outlives a resume, a reboot or a shutdown — exactly the host's boot
  together with its sleep, so the fixed duty's mirror is declared
  `HostAwake`. On `marigold` and `lotus`, `pwm_fan_stop` stops the fans on
  S0ix entry whatever drives them.
- So the fans are handed back before every sleep: `frameguin-sleep.service`,
  wanted by and ordered before `sleep.target`, which every suspend and
  hibernate pulls in on the way down, calls `PrepareSleep`, which writes auto to
  every fan whatever is recorded — a duty another tool set included —
  withdraws the fixed duty's mirror, and pauses a followed curve. The bus
  starts a daemon where none is up, a fixed duty outliving the one that
  set it.
- A paused curve is taken up again by the next `Restore`, whether or not
  Restore settings is on, the curve being the daemon's own rather than a
  wanted value; or after 60 s of the monotonic clock, which does not count
  time asleep, so a suspend called off does not leave the curve stopped and
  a tick between the call and the sleep cannot take the fans back.
- A fixed duty comes back after a resume or a boot only with Restore
  settings on, through `frameguin-restore.service` and its wanted value, as
  a curve does after a boot; the EC's own logic, being what every event
  leaves the fans on, is never written back.
- A daemon told to stop hands a followed curve's fans back to the EC and
  leaves a fixed duty in place, which is why uninstalling writes auto
  through `PrepareSleep` before the daemon goes. One that crashes leaves
  the last duty it wrote until the next sleep, whose `PrepareSleep` starts a
  fresh daemon and writes auto whatever is recorded, or the next reboot.
- Every cell is from the source, untested.

### Observed

Nothing about fan control's persistence has been observed on a machine yet.

## Sensor names

`EC_CMD_TEMP_SENSOR_GET_INFO` (`0x0070`) answers a sensor's name as a
32-byte NUL-terminated string. The name is the sensor's devicetree node — a
prefix for where it sits, the chip, then `@` and its bus address — and the
same prefixes recur across every board's devicetree.

## The processor die's ceiling

The processor die's sensor reads over PECI, which answers a margin below
the junction maximum; `peci_get_cpu_temp` subtracts that margin from a
maximum the firmware is built with, so the sensor reads no higher than it:

| Board | Junction maximum | Set by |
|---|---|---|
| `sakura` | 100 °C | `CONFIG_PLATFORM_EC_PECI_TJMAX` in its `project.conf` |
| `dahlia` | 110 °C | the same option's default in `zephyr/program/framework/Kconfig` |
| `marigold`, `sunflower` | 110 °C | `CONFIG_PECI_TJMAX`, defined beside `peci_get_cpu_temp` |

No maximum is established here for a board the table leaves out.

## Thresholds

`EC_CMD_THERMAL_GET_THRESHOLD` (`0x0051`) version 1 answers, per sensor, the
warn, high and halt levels and their release temperatures, plus
`temp_fan_off` and `temp_fan_max`, the two ends of the EC's linear fan
ramp — all in kelvin, and a zero disables the threshold it sits on. Release
temperatures are not read.

Warn asks the host to throttle, high asserts PROCHOT, and halt shuts the
machine down (`common/thermal.c`). `EC_CMD_THERMAL_SET_THRESHOLD`
(`0x0050`) can rewrite any of them at any time, and there is no command
that restores the compiled-in defaults.

### Observed

The five sensors, as high, halt, fan off and fan max in °C:

| Sensor | High | Halt | Fan off | Fan max |
|---|---|---|---|---|
| `local_f75397@4c` | 88 | 98 | 40 | 75 |
| `cpu_f75303@4d` | 88 | 98 | 40 | 78 |
| `battery_temp@b` | 50 | 60 | 40 | 50 |
| `ddr_f75303@4d` | 87 | 97 | 40 | 50 |
| `peci-temp` | 120 | 127 | 103 | 105 |

None of the five carries a warn threshold. Every threshold of `peci-temp`
sits above the 100 °C
[that sensor can read](#the-processor-dies-ceiling), so neither its fan
ramp nor its trip points engage on PECI's own reading — the thermistors
drive the fan instead.

## Throttle status

`EC_CMD_GET_AP_THROTTLE_STATUS` (`0x3E22`) answers two bytes, the EC's soft
throttle and its hard one, each a bitmask of the sources asking for it
(`throttle_get_state`, `common/throttle_ap.c`):

| Bit | Source | Raised by |
|---|---|---|
| 0 | `THROTTLE_SRC_THERMAL` | a sensor past its warn threshold (soft) or its high one (hard), `common/thermal.c` |
| 1 | `THROTTLE_SRC_BAT_DISCHG_CURRENT` | the pack's discharge current past its limit, `common/charge_state.c` (soft); `lotus/src/cpu_power.c` (hard) |
| 2 | `THROTTLE_SRC_BAT_VOLTAGE` | the pack's voltage under its limit, `common/charge_state.c` (soft) |
| 3 | `THROTTLE_SRC_AC` | the charger asserting PROCHOT, `lotus/src/charger.c` (hard) |
| 4 | `THROTTLE_SRC_UPDATE_POWER_LIMIT` | the EC while it writes new power limits to the processor, `cpu_power/` (hard) |

A throttle is in force while any bit of its byte is set.

| Throttle | What the EC does |
|---|---|
| soft | sends the host `EC_HOST_EVENT_THROTTLE_START`, and `EC_HOST_EVENT_THROTTLE_STOP` once no source asks |
| hard | drives the processor's PROCHOT line through `chipset_throttle_cpu` |

- On `azalea` and `lotus` a thermal warn also lowers the power limits the
  EC computes (`thermal_warn_trigger` in their `cpu_power.c`); on the Intel
  boards the soft throttle is the host event and nothing else.
- `framework_lib` 0.6.6's `print_thermal` tests each byte against 1, so
  `framework_tool --thermal` reports a throttle only where temperature
  alone asks for it. `get_ap_throttle_status` returns the bytes untouched.
- The handler is not in every board's EC branch;
  [`boards.md`](boards.md#readings) lists which have it.

### Observed

On `sakura`, on the charger, both bytes read 0 at idle and at every one of
120 reads half a second apart with all 16 processor threads loaded. No byte
has been seen set.

## Open

- Whether `EC_CMD_PWM_GET_FAN_DUTY` answers on `sunflower` and `dahlia`:
  their branch declares it, and no reading from either exists.
- What a host does with the soft throttle's event on any board.
- Whether a duty holds on the boards with their own fan logic, `marigold`,
  `lotus`, `tulip` and `dogwood`: the handlers are common, and what runs
  around them is the board's. `lotus` and `tulip` replace
  `fan_adjust_duty` too.
- Every claim about setting the fans beyond the fixed duty
  [observed](#setting-the-fans) on `sakura`, every claim about its
  persistence, and whether a fan held at a duty would run through modern
  standby without the hand-back.

## Sources

- [FrameworkComputer/EmbeddedController](https://github.com/FrameworkComputer/EmbeddedController)
  — `include/ec_commands.h` for the memmap offsets, the reserved sensor
  bytes, the fan words, the threshold structures and the fan duty and
  target requests and responses; `common/thermal.c` for what warn, high and
  halt each do and for `thermal_fan_percent`; `common/fan.c` for the fan
  duty and target handlers, `fan_set_percent_needed` and
  `fan_percent_to_rpm`, and for `hc_pwm_set_fan_duty`,
  `hc_thermal_auto_fan_ctrl`, `set_duty_cycle`, `pwm_fan_start` and
  `pwm_fan_stop`; `zephyr/shim/src/fan.c` for `fan_adjust_duty`;
  `common/throttle_ap.c`, `include/throttle_ap.h` and
  `common/host_event_commands.c` for the two throttles and their sources,
  `zephyr/program/framework/src/board_host_command.c` for the status
  command.
  Under `zephyr/program/framework/`, each board's `project.conf`,
  `fan.dtsi` or overlay and `src/thermal.c`, with `CMakeLists.txt`, for its
  fan limits, build options and sources. `board/hx20/` and `board/hx30/`
  with `baseboard/fwk/build.mk` for the `hx20` and `hx30` fan limits, build
  options and sources.
  `zephyr/program/framework/src/cpu_power/intel_cpu_power_interface.c` for
  `peci_get_cpu_temp`, and each board's `project.conf` with
  `zephyr/program/framework/Kconfig` for the junction maximum. Each
  branch's `include/ec_commands.h` and command handlers for the versions
  it takes of the two fan commands, and its build for
  `CONFIG_POWER_S0IX`; `sakura/src/power_sequence.c` for the hooks its
  S0ix transitions notify, under `zephyr/program/framework/`.
- [FrameworkComputer/framework-system](https://github.com/FrameworkComputer/framework-system)
  0.6.6 — `framework_lib/src/chromium_ec/commands.rs` for the version 1
  threshold struct and the throttle status response, `power.rs` for
  `print_thermal`; 0.6.7 — `chromium_ec/mod.rs` for `fan_set_duty` and
  `autofanctrl`.
- [ozturkkl/framework-control](https://github.com/ozturkkl/framework-control)
  — `service/src/tasks/fan_curve.rs`, which the curve's stepping is ported
  from.
