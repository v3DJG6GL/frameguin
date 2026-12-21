# Battery and charging over the EC

The pack is read two ways: the EC's own copy of it in the memory map, and
the pack's registers over I²C passthrough, both routes of
[`ec.md`](ec.md#routes). Charging is set by host command. The EC calls are
`hardware/src/ec.rs`; the pack's registers and their words are
`hardware/src/sbs.rs`; the extender's command is `hardware/src/extender.rs`;
the device is `hardware/src/device/battery.rs`.

Each section holds what the EC tree, `framework_lib`, the gauge's manual or
this code establishes, then under **Observed** what was read on a machine.
Every observation is from the Laptop 13 Pro (Intel Core Ultra Series 3) and
its 74 Wh pack unless its row names another board.

## Contents

Every heading in the file appears here.

- [The EC's battery block](#the-ecs-battery-block)
- [Telling the packs apart](#telling-the-packs-apart)
- [The flag byte](#the-flag-byte)
- [The pack over I²C](#the-pack-over-ic)
- [Cycle count](#cycle-count)
- [Charge percentage](#charge-percentage)
- [Time estimates](#time-estimates)
- [Temperature](#temperature)
- [Status bits](#status-bits)
- [Health verdicts](#health-verdicts)
- [Charge limit](#charge-limit)
- [Charge current limit](#charge-current-limit)
- [Battery extender](#battery-extender)
- [The charger](#the-charger)
- [System draw](#system-draw)
- [Persistence](#persistence)
- [Open](#open)
- [Sources](#sources)

## The EC's battery block

One memory-map region, `0x40` to `0x7f`, in two halves the EC refreshes
differently:

| Offset | Field | Unit | Half |
|---|---|---|---|
| `0x40` | present voltage | mV | dynamic |
| `0x44` | present rate | mA | dynamic |
| `0x48` | remaining capacity | mAh | dynamic |
| `0x4c` | flags | bits, [below](#the-flag-byte) | dynamic |
| `0x4d` | battery count | | |
| `0x4e` | battery index | | |
| `0x50` | design capacity | mAh | static |
| `0x54` | design voltage | mV | static |
| `0x58` | last full charge capacity | mAh | dynamic |
| `0x5c` | cycle count | | static |
| `0x60` | manufacturer | 8 bytes | static |
| `0x68` | model | 8 bytes | static |
| `0x70` | serial | 8 bytes | static |
| `0x78` | type | 8 bytes | static |

- Every charger pass refreshes the dynamic half. The static half is filled
  by `update_static_battery_info` only while the charger task's
  `need_static` flag is set, which happens on a battery presence change and
  on the paths that wake, deep-charge or revive a pack, and the flag clears
  on the first successful read.
- An 8-byte string field holds seven characters and a terminator,
  `EC_MEMMAP_TEXT_MAX`.
- The present rate is the magnitude of the gauge's `Current` (`0x0a`),
  copied by `update_dynamic_battery_info` in `common/battery_v1.c`.
- `AverageCurrent` (`0x0b`) is read beside it and reaches no field of the
  block.

### Observed

| Setup | Reading |
|---|---|
| Model field | `FRANEDA`; the pack's own `DeviceName` register reads the same, and the `FRANEDAC00` on its label exists only there |

## Telling the packs apart

The pack's `DeviceName`, cut to seven characters on its way to the host,
is what separates the packs the EC tree knows:

| `DeviceName` | Seven-character form | Devicetree compatible | Boards declaring it | `board_get_battery_type` |
|---|---|---|---|---|
| `Framework Laptop` | `Framewo` | `atl,framework55w` | `azalea`, `marigold` | `FWK_BATT_NVT_55W` |
| `FRANGWAT01` | `FRANGWA` | `atl,framework61w` | `azalea`, `marigold` | `FWK_BATT_NVT_61W` |
| `FRANEDA` | `FRANEDA` | `atc,framework75w` | `marigold`, and `sakura` through it | `FWK_BATT_ATC_75W` |
| `FRANDBAT01` | `FRANDBA` | `atl,framework85w` | `lotus` | `FWK_BATT_NVT_85W` |
| `FRANDZG` | `FRANDZG` | `atc,framework50w` | `sunflower`, `dahlia` | none; reads `FWK_BATT_UNKNOWN` |

- The firmware itself compares at seven characters:
  `board_get_battery_type` uses `strncmp` with `EC_MEMMAP_TEXT_MAX - 1`.
  Its enum names a maker and a wattage, `ATC_75W` for the 74 Wh pack, and
  the devicetree compatible names the maker differently, `atl` where the
  enum reads `NVT`.
- A fuller name is `EC_CMD_BATTERY_GET_STATIC`: v0 answers the same 8-byte
  fields, v1 adds 12-byte `_ext` fields holding 11 characters, and v2
  widens every string to `SBS_MAX_STR_OBJ_SIZE`, 32 bytes. The command
  exists only on battery API v2; `common/battery_v1.c`, which `hx20` and
  `hx30` build, declares no host command. The 55 Wh pack fits machines on
  both sides of that split, so the seven-character form is the one name
  every machine agrees on, and `modelview::part` keys on it.

## The flag byte

| Bit | Flag |
|---|---|
| `0x01` | `AC_PRESENT` |
| `0x02` | `BATT_PRESENT` |
| `0x04` | `DISCHARGING` |
| `0x08` | `CHARGING` |
| `0x10` | `LEVEL_CRITICAL` |
| `0x20` | `INVALID_DATA` |
| `0x40` | `CUT_OFF` |
| `0x80` | `LIMIT_ACTIVE` |

- `DISCHARGING` is the pack reporting zero charge current, not the pack
  supplying the machine. A full pack on a connected charger sets it, and
  `framework_tool --power` prints "Battery discharging" for it.
- Neither direction flag set is a state the sustainer produces: on reaching
  its ceiling it switches to `CHARGE_CONTROL_IDLE` and clears both, which is
  what ACPI's charge-limiting convention asks so the host stops claiming a
  direction. The charge current then decays for as long as a minute.
- Consequence: the flags alone never settle the direction. `charge_flow` in
  `ec.rs` reads charging where `CHARGING` is set, idle where a charger is
  present and the rate is zero or `DISCHARGING` is clear, and discharging
  otherwise.

- `CHARGING` is set where a charger is attached and the pack's current is not
  negative (`batt_is_charging`, `charge_state.c`), and the block's rate is
  the current without its sign. A charger too weak for the load therefore
  shows as `DISCHARGING` with `AC_PRESENT` and a rate above zero.

## The pack over I²C

- Every pack in the EC's devicetree is `battery-smart` at the same place:
  EC I²C port 3, 7-bit address `0x0b`, the `0x16` the datasheet writes in
  8-bit form.
- `hx20` and `hx30`, with no devicetree, put the pack on port 1
  (`I2C_PORT_BATTERY` is `MCHP_I2C_PORT1` in their `board.h`); their port
  3 is the thermal sensor bus. `battery_i2c_port` in `ec.rs` names those
  boards.
- The Laptop 12's `atc,framework50w` pack is three cells in series, its
  `voltage_max` 13440 mV against the four-cell packs' 17600 and up.
  Consequence: `sbs::cell_millivolts` drops a cell register reading 0.
- The gauge is a TI bq40z50. Its Smart Battery registers are generic; its
  `ManufacturerAccess` map, safety status, permanent-failure status, state of
  health and the lifetime blocks, is that part's alone.

Registers read, all plain word reads:

| Register | Name | Unit | In `sbs.rs` |
|---|---|---|---|
| `0x08` | Temperature | 0.1 K | `TEMPERATURE` |
| `0x16` | BatteryStatus | bits, [below](#status-bits) | `BATTERY_STATUS` |
| `0x17` | CycleCount | | `CYCLE_COUNT` |
| `0x1b` | ManufactureDate | day in bits 0 to 4, month in 5 to 8, years since 1980 above | `MANUFACTURE_DATE` |
| `0x3f`, `0x3e`, `0x3d`, `0x3c` | CellVoltage 1 to 4 | mV; the registers run backwards against the cell numbering | `CELL_VOLTAGES` |

- The gauge's firmware version is a `ManufacturerAccess` block command: a
  write of the subcommand to `0x00`, then a block read from `0x44`. Nothing
  above needs a write.
- A sealed pack answers the generic registers and `StateOfHealth`
  (`0x4f`), and NAKs every extended register from `0x50` up: the safety
  and permanent-failure status, the lifetime data, `DAStatus1` and
  `DAStatus2`. The NAK is the gauge's: a passthrough the EC itself refuses
  answers `EC_RES_ACCESS_DENIED` instead. Unsealing is itself a write.

## Cycle count

- The EC's copy is in the static half of the block, refreshed only when
  `need_static` is set, and the EC outlives host reboots. Consequence: the
  published count is the one taken when the EC last initialized the
  battery, and `Ec::cycle_count` reads the pack's register instead.
- Everything else in the static half is fixed, design capacity and the
  strings, so the cycle count is the one value that both moves and is
  published as static.

### Observed

| Setup | Reading |
|---|---|
| EC block against the gauge's `CycleCount` | 3 against 8 |

## Charge percentage

- The EC's block carries no percentage, only remaining and last full
  charge capacity. `framework_lib`'s `charge_percentage` divides the two
  and truncates, and a pack reporting a last full charge of zero panics
  inside the library. The kernel's ACPI battery `capacity` rounds the same
  two to the nearest percent with `DIV_ROUND_CLOSEST_ULL`, and
  `ec::charge_percent` does likewise.
- The gauge computes its own, `RelativeStateOfCharge` (`0x0d`), which
  `framework_tool --smartbattery` prints beside `RemainingCapacity`
  (`0x0f`) and `FullChargeCapacity` (`0x10`). This code does not read it.
  It rounds up, so it runs up to a percent ahead of a percentage computed
  from the capacities.

### Observed

| Remaining / full, mAh | Exact | Reading |
|---|---|---|
| 2012 / 4730 | 42.54 % | gauge 43, the desktop's battery indicator, which reads the kernel, 43, `charge_percentage` 42 |
| 2002 / 4730 | 42.33 % | gauge 43 |
| 1994 / 4730 | 42.16 % | gauge 43, kernel `capacity` and UPower 42 |
| 1985 / 4730 | 41.97 % | gauge 42 |

## Time estimates

- The gauge's `RunTimeToEmpty` (`0x11`), `AverageTimeToEmpty` (`0x12`) and
  `AverageTimeToFull` (`0x13`) are in minutes, and each reads 65535 while
  the pack is not moving in its direction. This code reads none of them.
- The bq40z50 manual defines both averages as predictions from
  `AverageCurrent()` and says nothing further of how either is computed.
- The charge limit is the EC's sustainer, which the gauge knows nothing of,
  so `AverageTimeToFull` counts to a full charge.

### Observed

| Setup | Reading |
|---|---|
| Discharging, 2871 mAh remaining at an average −234 mA | `AverageTimeToEmpty` 736 min, remaining over average current to the minute |
| Charging at 62 % under a 0.5C limit, 1820 mAh short of full at an average 2040 mA | `AverageTimeToFull` 120 min, where the same division gives 54 |

## Temperature

- Some boards' thermal sensor array carries a `cros-ec,temp-sensor-battery`
  entry at the pack's address, whose binding describes it as the last polled
  battery temperature: the gauge's sensor relayed, not a second one. Its
  index differs per board, and the AMD and Desktop boards have no such entry.
- The array's encoding: Kelvin offset by `EC_TEMP_SENSOR_OFFSET`, 200, with
  the top four byte values reserved:

| Value | Meaning |
|---|---|
| `0xfc` | not calibrated |
| `0xfd` | not powered |
| `0xfe` | error |
| `0xff` | not present |

- Freezing is 73 in that encoding, so a decode is signed; `framework_lib`'s
  `t - 73` underflows below 0 °C.
- Consequence: `sbs::decicelsius` reads the gauge's register, which is in
  tenths of a degree, current rather than last polled, and present on every
  board.

## Status bits

`BatteryStatus`, `0x16`, in the two groups the EC's console prints:

| Bits | Group | Names |
|---|---|---|
| 4 to 7 | states | `FD` fully discharged, `FC` fully charged, `DSG` discharging, `INIT` initialized |
| 8 to 15 | alarms | `RTA`, `RCA`, `TDA`, `OTA`, `TCA`, `OCA` and two reserved |

- `INIT` set is the gauge having finished its power-on self-test and
  calibration, so its readings can be trusted.
- The bq40z50 technical reference gives every alarm's set conditions:

| Alarm | Set by | Fault on its own |
|---|---|---|
| `OCA` overcharged | safety and permanent-failure conditions only | yes |
| `OTA` overtemperature | safety and permanent-failure conditions only | yes |
| `TCA` terminate charge | those, plus a `GaugingStatus` condition at every ordinary full charge | no |
| `TDA` terminate discharge | those, plus a `GaugingStatus` condition at every ordinary empty | no |
| `RCA`, `RTA` remaining capacity and time | thresholds the host sets | no; the OS already warns |

- `TCA` and `TDA` together are a fault: their gauging conditions need charge
  mode and discharge mode respectively, so both at once come only from a
  safety alert, a permanent failure, or the pack reporting itself absent.
  `sbs::alarms` raises `OCA`, `OTA` and that pair, which is the only
  visibility into over-current and cell-undervoltage faults without
  unsealing. `FD` has a `GaugingStatus` condition too.

## Health verdicts

- `framework_tool --smartbattery` ends with a health analysis. On a sealed
  pack its safety-status and permanent-failure reads are refused, and it
  records each refusal as zero and each lifetime block as empty, so it
  cannot tell "nothing wrong" from "could not look": a sealed `HEALTHY`
  rests on the alarm bits, capacity retention and cell balance alone.
- Capacity retention, last full against design capacity, can exceed 100% on
  a new pack and carries nothing about internal resistance or cell balance. The
  EC publishes only the pack total, so cell spread comes from the gauge.
- The gauge's `StateOfHealth` (`0x4f`), a word in percent of design
  capacity, answers on a sealed pack. The bq40z50 computes it from a full
  charge capacity simulated at 25 °C and at the current its `SoH Load
  Rate` sets, so the load and temperature that move the runtime
  `FullChargeCapacity` leave it alone.
- `MaxError` (`0x0c`) is the gauge's expected error in its state of charge,
  in percent, set by what its last learning updated and raised 0.05 per
  cycle after its last `QMax` update:

| Last update | `MaxError` |
|---|---|
| full device reset | 100 % |
| resistance table only | 5 % |
| `QMax` only | 3 % |
| both | 1 % |

- Bit 7 of `BatteryMode` (`0x03`), `CONDITION_FLAG`, is the gauge's request
  for a calibration cycle. This code reads none of these registers.

### Observed

| Setup | Reading |
|---|---|
| 19 cycles, last full 4694 mAh of a design 4640 | `StateOfHealth` 98 % against a retention of 101 %; `MaxError` 3 %; `CONDITION_FLAG` clear |

## Charge limit

| | |
|---|---|
| What | a ceiling on state of charge, held by the EC's battery sustainer |
| Command | `EC_CMD_CHARGE_LIMIT_CONTROL`, `0x3E03`, in `battery_extender.c` |
| Storage | `SYSTEM_BBRAM_IDX_CHARGE_LIMIT_MAX`, battery-backed RAM |
| Window | `battery_sustainer_set(max(20, limit - 5), max(20, limit))` |
| Readback | the BBRAM value; the window held, by `EC_CMD_CHARGE_CONTROL` |

- A ceiling of 0, which `DISABLE` stores and a factory reset for shipping
  leaves, reads back as 0 and behaves as 100: both switch the sustainer
  off while the battery extender is at stage 0, and the extender takes
  either as 100.
- Sitting at the ceiling is what produces the direction the
  [flag byte](#the-flag-byte) cannot express.
- `CHG_LIMIT_OVERRIDE`, bit 7 of the same command's modes, lifts the
  ceiling in RAM without touching BBRAM, and holds through a full pack and
  an unplug until the next `DISABLE`, `SET_LIMIT` or EC restart.
- `CHG_LIMIT_GET_LIMIT` reloads the RAM value from BBRAM before answering,
  so on every Zephyr board a read cancels the override. The old EC's
  handler was fixed not to
  ([EmbeddedController #7](https://github.com/FrameworkComputer/EmbeddedController/pull/7));
  the Zephyr rewrite never took the fix.
- The response carries only the BBRAM percentages, so the override has no
  direct read either.
- `EC_CMD_CHARGE_CONTROL`, `0x0096`: its get sub-command, from version 2,
  answers the sustainer's window as it stands, both bounds -1 while it is
  off, whichever of the charge limit, the battery extender or another
  writer of this command set it, and nothing in the answer says which.
  Every Framework branch carries it.

## Charge current limit

| | |
|---|---|
| What | a ceiling on the current drawn while charging, with no bearing on where charging stops |
| Command | `EC_CMD_CHARGE_CURRENT_LIMIT`, `0x00A1`; v0 takes the limit, v1 the limit and a state-of-charge threshold |
| Storage | `user_current_limit` and its pending value, statics in `common/charge_state.c`, initialized to no limit |
| Readback | none, in any version ([framework-system #180](https://github.com/FrameworkComputer/framework-system/issues/180)) |

- The v1 threshold latches inside the EC: once applied it is never
  re-evaluated, so a later threshold cannot lift it
  ([framework-system #342](https://github.com/FrameworkComputer/framework-system/issues/342)).
  `Ec::set_charge_current_limit` sends the unconditional form.
- A rate in C converts against design capacity: the design capacity in mAh
  is the 1C current in mA, which `framework_lib::set_charge_rate_limit`
  prints as "Design Current".
- Consequence of no readback: the device holds a `Mirror` of the last
  accepted write, with the lifetime of the EC that took it.

## Battery extender

Framework's own addition beside the charge limit, in `battery_extender.c`.

| Stage | Reached | Sustainer window |
|---|---|---|
| 1 | `trigger_days` after the EC starts or the extender last reset; 5 by default | `min(90, lower)` to `min(95, upper)` |
| 2 | two days after stage 1 | `min(85, lower)` to `min(87, upper)` |

- A reset is `reset_minutes` continuously off the charger, 30 by default.
  Being on the charger pushes the reset's deadline forward every second, so
  only an unplugged stretch counts; a reset returns the extender to stage 0
  with its countdown restarted. The countdown runs whether or not a
  charger is attached.
- The disable flag is held in RAM, so an EC restart switches the extender
  back on. While disabled the stage returns to 0 and its deadlines and the
  reset's are cleared. Re-enabling by host command sets neither deadline:
  the read answers zero time left to stage 1 until a reset, a write that
  changes `trigger_days`, or an EC restart sets one.
- Each stage takes the lower of its own window and the charge limit's, so a
  limit at or under 95% leaves stage 1 nothing to change and one at or under
  87% stage 2, except under a limit of 20 to 24%, where the stage's lower
  bound is `limit - 5` without the limit's 20% floor. The charge limit
  command answers the BBRAM value throughout.
- A reset or a disable switches the sustainer off only where the charge limit
  is 100, and the limit's own window is set again only when the limit
  changes. So under a limit below 100 whose own window differs from the
  stage's, above the stage's top or at 20 to 24%, the stage's window stays
  in force after the stage is gone, until the limit is written with another
  value, the next stage fires, or the EC restarts. The
  [readback](#charge-limit) is what shows it.
- The reset's deadline is pushed forward every second a charger is
  attached, and set otherwise only by a host write that changes
  `reset_minutes`.
  Off the charger since the EC started, since a reset fired, or since the
  extender was switched back on, none is pending and the read answers zero
  time left to it.
- `BATTERY_EXTENDER_STAGE1_VOLTAGE` and `STAGE2_VOLTAGE` are defined and
  used by nothing; the charge voltage is not what the extender moves.
- `EC_CMD_BATTERY_EXTENDER`, `0x3E24`: sub-command 1 reads the stage, the
  disable flag, both settings and the time left to stage 1 and to the reset;
  sub-command 0 writes, taking `disable` as given, so an all-zero request
  switches a disabled extender back on. Nothing reports the time left to
  stage 2. `framework_lib` does not implement the command. Every Framework
  branch carries the handler, `hx20` and `hx30` included.

## The charger

| Board | Part | Driver |
|---|---|---|
| `sakura` | RAA489108 | the ISL9238C driver, whose register map it shares; `CONFIG_PLATFORM_EC_CHARGER_ISL9241=n` |
| `azalea`, `marigold`, `sunflower`, `dahlia`, `lotus` | ISL9241 | ISL9241 |
| `tulip` | BQ25770 and RAA489300 | both |

- The `sakura` charger answers the host over `EC_CMD_I2C_PASSTHRU` at EC
  I²C port 3, address `0x09`, the pack's bus. Its Manufacturer ID (`0xFE`)
  reads `0x0049` and its Device ID (`0xFF`) `0x001C`, the RAA489108's in
  its datasheet; the ISL923x driver knows only `0x0A` and `0x0C`, the
  ISL9237's and the ISL9238's.
- No measured input current exists on the Laptop 13 Pro: the ISL923x
  driver reads the charger's AMON pin only through an EC ADC channel named
  `ADC_AMON_BMON`, behind `CONFIG_CMD_CHARGER_ADC_AMON_BMON`, and no
  Framework board's devicetree declares that channel. Consequence: the
  current arriving from the wall is a limit the EC set, never a reading, and
  the four ports feed one adapter node, so even a reading would not name a
  port. The RAA489108 has no ADC of its own: adapter and battery current
  leave it only as the analog AMON/BMON pin and system power as PSYS, so no
  register read stands in for the missing channel.
- The charger's own status is readable over the passthrough, and no host
  command returns it. Information1 (`0x3A`) carries the active control
  loop in bits 14:13 — MaxSystemVoltage, charge current, adapter current
  limit or input voltage — and the three PROCHOT trips; Information2
  (`0x4D`) the operating mode in bits 7:5, the state machine in 11:8,
  BATGONE and ACOK; Information3 (`0x90`) pass-through mode. The
  `RAA489000_INFO2_*` decode in `isl923x.h` does not fit `0x4D` on this
  part: its OTG state is `0111`, not `0x9`.
- The active loop alone does not say what limits the rate: under a supply
  that just keeps up it flips between the adapter current limit and the
  charge current from one read to the next, the pack getting nearly all it
  asks for under both. Consequence: `charger::limiter` compares the pack's
  current with the charge current the charger was told first, and asks the
  loop only where the pack falls short.
- `EC_CMD_CHARGE_STATE`, `0x00A0`: its get-state sub-command copies the
  charge loop's cached values, whether a charger is attached and the pack's
  charge, both already in the block, and three charger registers holding
  what the charger was told rather than anything it measured. Its set-param
  sub-command writes the charger's voltage, current, input limit and options,
  refused only on locked firmware.
- The pack's request is its `ChargingVoltage` (`0x15`) and
  `ChargingCurrent` (`0x14`), which `battery_get_params` in
  `driver/battery/smart.c` reads into `desired_voltage` and
  `desired_current`. `EC_CMD_BATTERY_GET_DYNAMIC` hands both to the host on
  battery API v2 firmware only; `EC_CMD_CHARGE_STATE`'s charger voltage and
  current are what the charger was told, not the request.
- The input current limit is 95% of the negotiated contract's current,
  `charge_ma * 95 / 100` in `sakura/src/charger.c`'s `board_set_charge_limit`. The charge current is what the pack asks for,
  lowered to the charge current limit. The charge voltage is what the pack
  asks for while charging; while the loop asks for nothing, `charge_request`
  sets it to the pack's present voltage plus one charger step, the ISL9238C
  driver selecting `CHARGER_NARROW_VDC`, which keeps the system rail above
  the pack.

### Observed

| Setup | Reading |
|---|---|
| Charge current over seconds, pack near full | moves between 1C, 0.5C and nothing as the pack changes its request |
| The pack's request idle at the charge limit, charging at 62 % and discharging | 18040 mV and 4640 mA in all three: the `voltage_max` of `atc,framework75w.yaml`, and 1C |
| Charger registers while charging, uncapped and at a 50 % charge current limit | state CHARGE under the charge current loop; MaxSystemVoltage 18040 mV, ChargeCurrentLimit 4640 mA uncapped and 2320 mA capped: the pack's request, and the cap's share of it |
| Charger registers below the charge limit | as with no limit |
| Charger registers held at the charge limit | state VSYS under the MaxSystemVoltage loop, ChargeCurrentLimit 0, MaxSystemVoltage 7 to 10 mV above the pack and no current; just after the stop it sits at the pack's still-raised voltage, 113 mV above, and follows the pack down |
| Charging near 70 % under a 2 A contract | state CHARGE under the adapter current limit loop, at 1900 mA; the pack gets 1624 to 1798 mA whether the charger is told 2320 mA or 4640 mA |
| Charging near 70 % under a 20 V 5 A contract, uncapped | state CHARGE, the loop flipping between the adapter current limit, at 4748 mA, and the charge current; the pack gets 4344 to 4564 mA of the 4640 mA it asks for |
| Under a changing processor load, by contract | 20 V 1.1 A: the pack's current swings between −2524 and +828 mA; 2 A: from about +1900 mA down to −1395 mA; 20 V 5 A at a 50 % cap: +2293 mA, dipping to +876 mA. Below zero the state stays CHARGE under the adapter current limit loop |

## System draw

- The Laptop 13 Pro has no sensor for its total power draw. On battery the
  draw can be computed as the pack's voltage times its current. On AC
  nothing reads it ([the charger](#the-charger)).
- `psys`, a RAPL zone under `/sys/class/powercap` on Intel processors,
  covers the whole platform. Its `energy_uj` is a counter in microjoules,
  readable by root only.

### Observed

Under one steady load:

| Setup | Reading |
|---|---|
| The kernel's `current_now` times `voltage_now` after unplugging | 27.8 W at 10 s rising to about 37.4 W from 50 s on |
| `current_now` over the 5 s after plugging back in | 1.42 A rising to 1.64 A |
| `psys` beside the pack's settled draw | 59 to 60.6 W against 37.4 W |

- Consequence: a draw computed from the pack's current reads low for the
  first 40 to 50 s after a load or source change.
- Consequence: `psys` reads about 22 W over the measured draw, so it is no
  stand-in for system power.

## Persistence

| Control | Suspend | Reboot | EC restart | Source |
|---|---|---|---|---|
| Charge limit | kept | lost | kept | BBRAM survives the EC; UEFI setup re-sends its own stored value at every POST, so the standing value is setup's |
| Charge current limit | kept | kept | lost | plain statics that `charger_init` leaves alone, re-initialized on every EC boot; setup has no option for it, so nothing re-asserts one at POST |

- The EC runs straight through a host reboot and a suspend, so neither
  costs it anything of its own.
- The old EC on `hx20` and `hx30` lifts the charge current limit in
  `reset_current_limit`, hooked to `HOOK_CHIPSET_SUSPEND` and
  `HOOK_CHIPSET_SHUTDOWN` in `common/charge_state_v2.c`; the Zephyr
  `common/charge_state.c` has no such hook. Consequence: on those boards
  the device's mirror lasts only while the host stays awake.

### Observed

| Setup | Reading |
|---|---|
| One reboot with a charge limit, a power LED level and a charge current limit set from the OS, the EC surviving | the charge limit came back at setup's value and the LED level at setup's; the current limit was still the one written and the pack still charged at it |
| Watching for `HC 0x00a1` in `framework_tool --console recent` through a boot | not possible: the ring is about 4 KB and POST fills it with paired `event set` and `PORT80:` lines at roughly fifty a second, so it holds some two seconds of boot against a POST that ended ten seconds before the earliest userspace read |

- Consequence: the reboot row for the current limit rests on the contrast
  with the two controls setup owns, the control having no readback. The
  console still shows a write landing while the machine is up, as
  `HC 0x00a1` with the `charge_request(<mV>, <mA>)` it produces, and its
  timestamps are EC uptime, so a dump spanning two host boots is itself
  proof the EC did not restart.

## Open

- Why `AverageTimeToFull` read more than twice the remaining capacity
  over average current, when the manual defines it from `AverageCurrent()`
  alone.
- Whether `FRANDZG`'s absence from `board_get_battery_type` matters on
  `sunflower` and `dahlia`, the boards declaring it.
- Where the lag in `current_now` comes from: the gauge's `Current`, or the
  path from the block to the kernel's ACPI battery. The block's present rate
  was not read beside it.
- Whether `psys`'s excess is an offset or a gain.
- What sets the charger's VIN voltage loop to 2048 mV, half its 4096 mV
  default: `sakura/src/charger.c` does not write it.
- Whether the MaxSystemVoltage loop is the active one while a pack near full
  still charges, and what brings the input voltage loop up: neither has been
  seen while charging.

## Sources

- [FrameworkComputer/EmbeddedController](https://github.com/FrameworkComputer/EmbeddedController)
  — `include/ec_commands.h` for the memory map, the flag bits,
  `EC_CMD_BATTERY_GET_STATIC`, `EC_CMD_CHARGE_CURRENT_LIMIT`,
  `EC_CMD_CHARGE_STATE` and the thermal encoding; `common/charge_state.c`
  for `need_static`, the sustainer and `user_current_limit`;
  `common/battery_v1.c` and `battery_v2.c` for the API split, the present
  rate and `EC_CMD_BATTERY_GET_DYNAMIC`; `driver/battery/smart.c` for
  `battery_get_params`;
  `common/i2c_passthru.c` for the passthrough's own refusals;
  `zephyr/program/framework/src/battery_extender.c` for the extender and
  the charge limit command, `src/board_function.c` for the battery types,
  each board's `battery.dtsi` for the packs and
  `zephyr/dts/bindings/battery/` for their profiles, `sakura/src/charger.c` for
  the input current limit, `driver/charger/isl923x.c` for the AMON read;
  `zephyr/dts/bindings/temp/`
  for the battery sensor binding.
- [FrameworkComputer/framework-system](https://github.com/FrameworkComputer/framework-system)
  — `framework_lib/src/power.rs` for the percentage and the temperature
  decode, `chromium_ec/mod.rs` for `set_charge_rate_limit` and
  `set_charge_current_limit`, `smart_battery.rs` for the health analysis
  and the gauge's percentage, and issues #180 and #342.
- [torvalds/linux](https://github.com/torvalds/linux) —
  `drivers/acpi/battery.c` for the kernel's `capacity`, `current_now` and
  `voltage_now`; `drivers/powercap/intel_rapl_common.c` for `psys` and
  `drivers/powercap/powercap_sys.c` for `energy_uj`.
- TI bq40z50 technical reference manual — the register map and every
  status bit's set conditions. SLUUA43A covers the R2 revision and SLUUBU5A
  the R3, which differ in their `ManufacturerAccess` status bits. The
  datasheet, SLUSBS8, is the electrical specification and defers to the
  manual for registers.
- Smart Battery Data Specification — the generic register set the gauge
  implements.
- Renesas RAA489108 datasheet, R16DS0159EU0105 Rev.1.05 — Table 1 for the
  register map and the IDs, Tables 22 to 24 for the Information registers;
  it describes no ADC.
