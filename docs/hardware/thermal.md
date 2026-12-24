# Temperature sensors and fans over the EC

The temperature sensors, fans and their thresholds, and the two things set:
[where the fan starts](#where-the-fan-starts) under the EC's own logic, and
[a curve the daemon runs the fan along](#a-frameguin-fan-curve) in its
place. The EC calls are `hardware/src/ec.rs`; the decoding is
`hardware/src/thermal.rs`, the rules for moving a start
`hardware/src/fan_start.rs` and what speed a curve asks for and the step a
tick takes toward it `hardware/src/fan_curve.rs`, apart from `ec.rs` so they
are testable without an EC; the device is `hardware/src/device/thermal.rs`,
and the thread a curve is followed on `daemon/src/curve.rs`.
[Fan control](#fan-control) is what the EC does with them on its own.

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
- [A Frameguin fan curve](#a-frameguin-fan-curve)
  - [A target speed rather than a duty](#a-target-speed-rather-than-a-duty)
  - [What a curve follows](#what-a-curve-follows)
  - [Handing the fan back](#handing-the-fan-back)
- [Sensor names](#sensor-names)
- [The processor die's ceiling](#the-processor-dies-ceiling)
- [Thresholds](#thresholds)
- [Where the fan starts](#where-the-fan-starts)
  - [Persistence](#persistence)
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

## A Frameguin fan curve

A curve is the user's percentage at each temperature in place of the stock
logic's, put through the same mapping: the daemon sends every fan the
target speed `fan_percent_to_rpm` would give the percentage, with the
board's limits from the [table above](#fan-limits-by-board). It is offered
where the [fan start](#where-the-fan-starts) is, which is the boards with
the stock logic, and where the firmware offers version 1 of both commands
below (`Ec::offers`, the probe for a write-only control). The start stays in
the EC while a curve runs, for the EC's logic to start from once the fan is
handed back.

A curve reaches 100 % by 100 °C, which the daemon refuses a curve without:
the processor die, the hottest sensor on these boards,
[reads no higher](#the-processor-dies-ceiling) on `sakura`, and a curve
whose top sits above the hottest a sensor reads never runs the fan at full
speed.
The app's Constant shape keeps to this rather than holding one speed
throughout: the speed picked up to 94 °C, at least 75 % at 95 °C and full
speed at 100 °C (`constant_curve` in `modelview`).

### A target speed rather than a duty

Two host commands take a fan from the EC's own logic and hand it back, both
handled in `common/fan.c`:

| Command | Handler | Versions |
|---|---|---|
| `EC_CMD_PWM_SET_FAN_TARGET_RPM` (`0x0021`) | `hc_pwm_set_fan_target_rpm` | 0 for every fan, 1 for the one `fan_idx` names |
| `EC_CMD_THERMAL_AUTO_FAN_CTRL` (`0x0052`) | `hc_thermal_auto_fan_ctrl` | 0 for every fan, 1 for one, 2 adding a get of `is_auto` |

- The target handler turns thermal control off for the fan
  (`set_thermal_control_enabled(fan, 0)`), enables it for a nonzero target,
  puts it in RPM mode and sets the target. The same closed loop the stock
  logic drives then holds the fan at it, starting a stopped fan by itself,
  and a target of 0 stops the fan.
- `fan_set_rpm_target` in `zephyr/shim/src/fan.c` holds a nonzero target to
  `rpm_min` and `rpm_max`. `chip/mchp/fan.c`, which `hx20` and `hx30` build,
  holds it to neither, so the daemon holds the target to the board's limits
  itself.
- `thermal_control` in `common/thermal.c` still applies warn, high and halt
  to a fan out of thermal control; what it skips for that fan is the
  percentage alone. Consequence: the [thresholds](#thresholds) throttle and
  shut the machine down whatever runs the fan.
- `EC_CMD_PWM_SET_FAN_DUTY` (`0x0024`) takes the fan out of RPM mode and
  sets the PWM duty with no loop behind it, below `rpm_min` as readily as
  above, and with nothing to start a stopped fan. Consequence: a duty is
  the wrong unit for a curve, what stops a fan at a low one differing by
  board, fan and temperature (see below), where a target speed means the
  same on every board.
- `framework_lib` 0.6.7's version 1 request for the target lacks
  `repr(C, packed)`, so the daemon sends the five bytes itself, the speed
  as a little-endian `u32` and then the fan's index.

### What a curve follows

A curve is followed on the hottest reading among the sensors the EC's own
logic weighs, those whose [thresholds](#thresholds) hold both
`temp_fan_off` and `temp_fan_max`, and on the hottest of all where no
sensor holds both (`curve_input` in `contract`). The EC weighs each
sensor's share of its own ramp rather than its temperature, so the two can
pick different sensors.

- On `sakura` all five sensors hold both, so the input is the hottest of
  the five, which is `peci-temp`, the processor die, under any load.
- The die is not what the stock logic answers to there: its ramp is 103 to
  105 °C, above the 100 °C it reads, so the thermistors run the fan. A
  curve on the die answers to the processor itself.
- The die jumps with short bursts of work, where the thermistors on the
  board around it move over minutes. The step toward a new speed is
  limited in both directions and held on a fall of under 3 °C, so a burst
  does not swing the fan; the numbers are `fan_curve.rs`'s.
- With no sensor that counts reading, the fan goes back to the EC's logic
  until one reads, the EC's ramp being safer than a speed held blind. A
  tick the EC refuses hands every fan back too, and the next one tries
  again. A tick that panics hands them back and no tick follows until the
  curve is set again, a `Restore` or the daemon's next start, so a panic
  that comes back every pass neither repeats in the journal every two
  seconds nor swings the fan between the curve and the EC.
- The daemon writes every fan every two seconds while a curve is followed.

### Handing the fan back

The EC holds a target until something else is written, so whatever ends a
curve hands the fan back with the auto command:

| Event | What hands the fan back |
|---|---|
| The switch turned off | the setter |
| A sleep | `PrepareSleep`, from `frameguin-sleep.service` before `sleep.target`; the curve is paused and taken up by the next `Restore`, or after 60 s of the monotonic clock |
| The daemon told to stop, idle or by systemd | the daemon, before it exits |
| The daemon killed or crashed | `ExecStopPost=` in `frameguin-daemon.service`, running the daemon's binary with `--hand-back-fans` |
| The daemon hung without exiting | `WatchdogSec=` in the same unit: the curve's thread pets the watchdog after each tick, and systemd kills a daemon that misses 30 s of them, after which `ExecStopPost=` runs as above |

- `pwm_fan_stop`, on `HOOK_CHIPSET_SUSPEND`, returns early in S0ix under
  `CONFIG_POWER_S0IX`, which is on in `sakura`'s tree and most branches, so
  a target set before modern standby would hold through it.
- `--hand-back-fans` opens no bus and reads the state file: only where the
  switch says a curve ran does it open the EC, behind the vendor check, and
  write auto to every fan the memmap shows. So the switch is synced to
  disk before a curve's first write, and a curve is refused where it
  cannot be.
- The switch is the daemon's own policy, kept in the state file rather than
  as a wanted value, so the restore switch has no say over it. A daemon
  starting with it on takes the curve up at once, the EC holding nothing of
  it after a boot, a resume or the hand-back above, and a daemon is started
  at boot and on resume by `frameguin-restore.service`.
- An EC restart takes the host down with it, and with it the daemon.

### Observed

A fixed duty on `sakura`, the machine idle on the charger, its hottest
sensor at 52 to 60 °C, each step held 15 s:

| Setup | Reading |
|---|---|
| Fan turning, lowered to 10 % | still turning, 947 RPM |
| Fan turning, lowered to 8 % | 0; 9 % not tried |
| Fan stopped, set to 6, 8 or 10 % | did not start |
| Fan stopped, set to 11 % or any step above | started within 1 s |
| 11, 15, 20, 25 % | about 1060, 1550, 2080, 2540 RPM |

- Every duty under about 17 % ran the fan below the 1800 RPM `rpm_min`
  the EC's own logic never goes under.
- No target speed has been measured yet; the hand-back paths are from the
  source.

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

## Where the fan starts

Moving a sensor's `temp_fan_off` moves where the
[stock fan logic](#fan-control) starts the fan for it. The rest of that
sensor's thresholds go back with it as read, `EC_CMD_THERMAL_SET_THRESHOLD`
version 1 taking the whole structure.

- The handler, `thermal_command_set_threshold` in `common/thermal.c`, checks
  the sensor's index and none of the temperatures.
- The fan follows the highest percentage across the sensors, so a quieter
  fan needs every sensor that leads it moved. Under a long load that is more
  than the processor's: see below.
- `temp_fan_max` is written at its factory value, which moves it only where
  another tool had. Moving a whole ramp down with its start puts a
  narrow one, as memory's 40 to 50 °C, at full speed under an ordinary load.
- The battery's sensor stays put, heat being what ages the pack, and so does
  a ramp starting at 100 °C or above, which the firmware put out of reach.
- A board whose fan logic is its own does not read the ramps the stock way:
  `marigold`, `lotus`, `tulip` and `dogwood`.
- While [a curve](#a-frameguin-fan-curve) runs the fan the ramps start and
  stop nothing, and the start is kept for the EC's logic to take up again.

### Persistence

The thresholds are in the EC's RAM, set from the devicetree as it boots.
They outlive a suspend and a host reboot, and an EC restart resets them,
[waking from hibernation](ec.md) included. The suspend is observed; the rest
is from the source.

The factory temperatures are compiled into the firmware and no command gives
them back, so the daemon keeps them beside the EC's build string before the
first write. The string carries the build's time and builder, which tells two
builds of one version apart unless both were made with `--repro`.

### Observed

`local_f75397@4c`'s start set from 40 to 30 °C with the machine idle and the
fan stopped:

| Read | Fan | By the formula |
|---|---|---|
| At 38 °C, seconds after the write | about 2470 RPM | about 2500 |
| At 35 °C, after a 30 second suspend | 2250 RPM | 2234 |
| Start set back to 40 °C | stopped | 0 |

Ten minutes with every processor thread loaded, then five of cooling, at the
factory thresholds and with every start moved 5 °C later, each sensor as it
began and at its highest:

| Sensor | Factory | 5 °C later |
|---|---|---|
| `cpu_f75303@4d` | 34, 63 °C | 43, 68 °C |
| `ddr_f75303@4d` | 31, 50 °C | 36, 52 °C |
| `local_f75397@4c` | 33, 60 °C | 43, 63 °C |
| `battery_temp@b` | 30, 35 °C | 32, 37 °C |

- `cpu_f75303@4d` leads the fan from the start and `ddr_f75303@4d` takes over,
  after five and a half minutes at the factory thresholds and four with the
  later start.
- With the later start memory reached 50 °C, its full speed, after five
  minutes, and the fan ran at about 6200 RPM from then on. At the factory
  thresholds it ended the load at about 5200 RPM.
- The second run began up to 10 °C warmer, so the difference between the two
  cannot be put down to the later start. It does show that a later start need
  not be quieter under a long load.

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
- Whether the target loop holds a fan through modern standby where nothing
  hands it back, and how closely a fan follows a target below its stock
  logic's lowest percentage on any board but `sakura`.

## Sources

- [FrameworkComputer/EmbeddedController](https://github.com/FrameworkComputer/EmbeddedController)
  — `include/ec_commands.h` for the memmap offsets, the reserved sensor
  bytes, the fan words, the threshold structures and the fan duty and
  target requests and responses; `common/thermal.c` for what warn, high and
  halt each do and for `thermal_fan_percent`; `common/fan.c` for the fan
  duty and target handlers, `fan_set_percent_needed` and
  `fan_percent_to_rpm`, and for `hc_pwm_set_fan_target_rpm`,
  `hc_pwm_set_fan_duty`, `hc_thermal_auto_fan_ctrl` and `pwm_fan_stop`;
  `zephyr/shim/src/fan.c` for `fan_adjust_duty` and `fan_set_rpm_target`,
  and `chip/mchp/fan.c` on `fwk-hx20-hx30-4410` for the latter there;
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
  `zephyr/program/framework/Kconfig` for the junction maximum.
- [FrameworkComputer/framework-system](https://github.com/FrameworkComputer/framework-system)
  0.6.6 — `framework_lib/src/chromium_ec/commands.rs` for the version 1
  threshold struct and the throttle status response, `power.rs` for
  `print_thermal`; 0.6.7 — `chromium_ec/commands.rs` for the version 1
  target request, and `chromium_ec/mod.rs` for `autofanctrl`.
- [ozturkkl/framework-control](https://github.com/ozturkkl/framework-control)
  — `service/src/tasks/fan_curve.rs`, which the curve's stepping is ported
  from.
