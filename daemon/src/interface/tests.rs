//! The interfaces served to the `wire` proxies over a socket pair, polkit
//! answering as told.

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use async_io::Async;
use frameguin_contract::{
    BatteryFeature, Board, ChargeCurrentLimit, ChargeLimiter, ChargingLedFeature, ChargingLedSide,
    ChassisFeature, ClickForce, CurvePoint, DeckMode, DeckState, DeviceError, FanControl, FanCurve,
    OffRefusal, Platform, PortMask, PortPartner, PowerLedFeature, PowerLedLevel, PowerOffCause,
    ResetReason, Temperature, ThermalFeature, Throttle, VENDOR,
};
use frameguin_hardware::blink::{Event, PHASE, Schedule};
use frameguin_hardware::device::Devices;
use frameguin_hardware::device::battery::Battery;
use frameguin_hardware::device::charging_led::ChargingLed;
use frameguin_hardware::device::chassis::Chassis;
use frameguin_hardware::device::ec_log::EcLogDevice;
use frameguin_hardware::device::ports::Ports;
use frameguin_hardware::device::power_led::PowerLed;
use frameguin_hardware::device::privacy_switches::PrivacySwitches;
use frameguin_hardware::device::thermal::Thermal;
use frameguin_hardware::device::touchpad::Touchpad;
use frameguin_hardware::device::touchscreen::Touchscreen;
use frameguin_hardware::device::usb::Usb;
use frameguin_hardware::mirror::Mirrors;
use frameguin_hardware::part::Identity;
use frameguin_hardware::restore::Restore;
use frameguin_hardware::testing::{
    Connectors, Cover, EC_BOOT, EXTENDER, EcCharger, FanWrite, Gauge, HOST_BOOT, Haptic, Hub,
    LedEc, Leds, Log, Memory, ONE_MONITOR, OTHER_SYSTEMS, Route, Screens, Sides, Sliders, Uptime,
    Vents, battery_identity, block, cap, display_identity, mirrors, product, touchpad_identity,
    writes,
};
use frameguin_wire::{FrameguinProxy, Proxies, from_bus_error, proxy};
use futures_lite::future::{block_on, or};
use zbus::{Connection, Guid, connection};

use crate::root::Daemon;
use crate::service::Service;

/// The stubs a machine's devices are built over, kept so a test can read
/// what the devices wrote into them.
struct Machine {
    store: Arc<Memory>,
    charger: Arc<EcCharger>,
    led: Arc<LedEc>,
    haptic: Arc<Haptic>,
    vents: Arc<Vents>,
}

impl Machine {
    fn new() -> Self {
        Self {
            store: Arc::new(Memory::default()),
            charger: Arc::new(EcCharger::default()),
            led: Arc::new(LedEc::default()),
            haptic: Arc::new(Haptic::default()),
            vents: Arc::new(Vents::default()),
        }
    }

    fn mirrors(&self) -> Mirrors {
        mirrors(&self.store, Some(EC_BOOT), Some(HOST_BOOT))
    }

    fn post_resends_its_own(&self) {
        *self.charger.limit.lock().unwrap() = 100;
        self.led.level.lock().unwrap().1 = PowerLedLevel::High;
    }

    /// The restore switch cut from the same mirrors as the devices.
    fn serve(&self, authorized: bool) -> Peer {
        let mirrors = self.mirrors();
        serve_restoring(authorized, self.devices(&mirrors), mirrors.restore())
    }

    fn devices(&self, mirrors: &Mirrors) -> Devices {
        Devices {
            battery: Some(Battery::new(
                Arc::new(Gauge::default()),
                self.charger.clone(),
                mirrors,
                battery_identity(),
            )),
            touchpad: Some(Touchpad::new(
                self.haptic.clone(),
                mirrors,
                touchpad_identity(),
            )),
            touchscreen: Some(Touchscreen::new(Box::new(Route::default()), mirrors)),
            power_led: Some(PowerLed::new(
                self.led.clone(),
                Box::new(Leds::default()),
                true,
                mirrors,
            )),
            charging_led: ChargingLed::new(Box::new(Leds::default()), Arc::new(Sides::default())),
            ports: Ports::new(
                Arc::new(Connectors::default()),
                Arc::new(Screens::default()),
                Platform::Laptop13ProUltra3,
            ),
            chassis: Chassis::new(Arc::new(Cover::default())),
            privacy_switches: PrivacySwitches::new(Arc::new(Sliders::default())),
            thermal: Thermal::new(self.vents.clone(), mirrors),
            usb: Usb::new(Arc::new(Hub::default())),
            ec_log: EcLogDevice::new(Arc::new(Uptime::default())),
        }
    }
}

fn devices() -> Devices {
    let machine = Machine::new();
    machine.devices(&machine.mirrors())
}

fn board() -> Board {
    Board::new(
        VENDOR.to_owned(),
        product(Platform::Laptop13AmdAi300).to_owned(),
        Platform::Laptop13AmdAi300,
    )
}

/// An inventory for the root interface to answer, which it holds verbatim.
fn parts() -> Vec<Identity> {
    vec![battery_identity(), touchpad_identity(), display_identity()]
}

/// The proxies dialled over one end of a socket pair, the other serving
/// every device.
struct Peer {
    proxies: Proxies,
    client: Connection,
}

/// A call over the pair unanswered for this long fails its test.
const CALL_DEADLINE: Duration = Duration::from_secs(10);

/// Runs `future` on `conn`'s own executor and waits for it over a channel:
/// a call polled on any other thread goes unanswered.
fn on_executor<T: Send + 'static>(
    conn: &Connection,
    future: impl Future<Output = T> + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let _task = conn.executor().spawn(
        async move {
            let _ = tx.send(future.await);
        },
        "interface test",
    );
    match rx.recv_timeout(CALL_DEADLINE) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("a call over the pair went unanswered for {CALL_DEADLINE:?}")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the body panicked"),
    }
}

impl Peer {
    fn run<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        body: impl FnOnce(Proxies) -> F,
    ) -> T {
        on_executor(&self.client, body(self.proxies.clone()))
    }
}

fn serve(authorized: bool) -> Peer {
    Machine::new().serve(authorized)
}

/// A switch over a store of its own, for devices built around an absence
/// rather than a machine.
fn serve_devices(authorized: bool, devices: Devices) -> Peer {
    let restore = mirrors(&Arc::new(Memory::default()), None, None).restore();
    serve_restoring(authorized, devices, restore)
}

fn serve_restoring(authorized: bool, devices: Devices, restore: Restore) -> Peer {
    let (server_end, client_end) = UnixStream::pair().unwrap();
    let guid = Guid::generate();
    let end = |stream| {
        let stream = Async::new(stream).unwrap();
        connection::Builder::authenticated_socket(stream, guid.clone())
            .unwrap()
            .p2p()
            .internal_executor(false)
    };
    let server = block_on(end(server_end).build()).unwrap();
    let client = block_on(end(client_end).build()).unwrap();
    // zbus's own executor thread runs under async-io's `block_on`, which
    // contending with a second for the reactor misses the wakeup for a
    // message just written; this one parks on nothing but its waker.
    let (driven_server, driven_client) = (server.clone(), client.clone());
    std::thread::spawn(move || {
        block_on(async {
            loop {
                or(
                    driven_server.executor().tick(),
                    driven_client.executor().tick(),
                )
                .await;
            }
        });
    });
    let service = Arc::new(Service::answering(authorized));
    let serving = server.clone();
    let root = Daemon {
        service: service.clone(),
        board: board(),
        parts: parts(),
        restore,
    };
    on_executor(&server, async move {
        super::serve_all(serving.object_server(), root, devices).await
    })
    .unwrap();
    let dialling = client.clone();
    let proxies = on_executor(&client, async move { Proxies::dial(&dialling).await }).unwrap();
    Peer { proxies, client }
}

fn curve() -> FanControl {
    FanControl::Curve(FanCurve {
        points: vec![
            CurvePoint {
                celsius: 40,
                percent: 0,
            },
            CurvePoint {
                celsius: 80,
                percent: 100,
            },
        ],
    })
}

fn backwards_curve() -> FanControl {
    FanControl::Curve(FanCurve {
        points: vec![
            CurvePoint {
                celsius: 80,
                percent: 0,
            },
            CurvePoint {
                celsius: 40,
                percent: 100,
            },
        ],
    })
}

fn denied<T>(reply: zbus::Result<T>) -> bool {
    reply.is_err_and(|e| matches!(from_bus_error(e), DeviceError::AccessDenied(_)))
}

fn invalid<T>(reply: zbus::Result<T>) -> bool {
    reply.is_err_and(|e| matches!(from_bus_error(e), DeviceError::InvalidArgs(_)))
}

fn absent<T>(reply: zbus::Result<T>) -> bool {
    reply.is_err_and(|e| matches!(from_bus_error(e), DeviceError::Absent(_)))
}

#[test]
fn every_getter_answers_through_its_proxy() {
    let peer = serve(true);
    peer.run(|p| async move {
        assert_eq!(p.battery.get_info().await.unwrap(), block());
        assert_eq!(p.battery.get_condition().await.unwrap().decicelsius, 301);
        assert_eq!(
            p.battery.get_features().await.unwrap(),
            [
                BatteryFeature::Condition,
                BatteryFeature::ChargeLimit,
                BatteryFeature::ChargeCurrentLimit,
                BatteryFeature::Extender,
                BatteryFeature::ChargeLimiter
            ]
        );
        assert_eq!(p.battery.get_charge_limit().await.unwrap(), 100);
        assert_eq!(
            p.battery.get_charge_current_limit().await.unwrap(),
            ChargeCurrentLimit::NoLimit
        );
        assert_eq!(p.battery.get_extender().await.unwrap(), EXTENDER);
        assert_eq!(
            p.battery.get_charge_limiter().await.unwrap(),
            ChargeLimiter::Charger
        );
        assert_eq!(
            p.power_led.get_brightness().await.unwrap(),
            (55, PowerLedLevel::High)
        );
        assert_eq!(p.power_led.get_levels().await.unwrap(), PowerLedLevel::ALL);
        assert_eq!(
            p.power_led.get_features().await.unwrap(),
            [PowerLedFeature::FingerprintBlink]
        );
        assert!(!p.power_led.get_fingerprint_blink().await.unwrap());
        assert!(p.charging_led.get_enabled().await.unwrap());
        assert_eq!(
            p.charging_led.get_features().await.unwrap(),
            [ChargingLedFeature::Side]
        );
        assert_eq!(
            p.charging_led.get_side().await.unwrap(),
            ChargingLedSide::Left
        );
        assert_eq!(p.touchpad.get_haptic_intensity().await.unwrap(), 75);
        assert_eq!(
            p.touchpad.get_click_force().await.unwrap(),
            ClickForce::Medium
        );
        assert!(p.touchscreen.get_enabled().await.unwrap());
        let ports = p.ports.get_ports().await.unwrap();
        assert_eq!(ports.len(), 4);
        assert_eq!(ports[0].index, 0);
        assert!(matches!(
            &ports[0].mask,
            PortMask::On(reading, _) if reading.charging && reading.partner == PortPartner::Source
        ));
        assert!(matches!(
            &ports[1].mask,
            PortMask::On(reading, _) if !reading.charging && reading.partner == PortPartner::Nothing
        ));
        let switchable = p.ports.get_switchable().await.unwrap();
        assert!((0..4).all(|port| switchable.contains(port)));
        assert_eq!(p.chassis.get_state().await.unwrap(), Cover::default().state);
        assert_eq!(
            p.chassis.get_features().await.unwrap(),
            [ChassisFeature::Deck]
        );
        assert_eq!(p.chassis.get_deck_state().await.unwrap(), DeckState::On);
        assert_eq!(
            p.privacy_switches.get_switches().await.unwrap(),
            Sliders::default().switches
        );
        let log = p.ec_log.get_log().await.unwrap();
        assert_eq!(log.reset, Some(ResetReason::Hibernate));
        assert_eq!(log.crashed, Some(false));
        assert_eq!(log.power_offs[0].cause, PowerOffCause::Overheating);
        assert_eq!(log.power_offs[0].at - log.started, 300);
        let layout = p.thermal.get_layout().await.unwrap();
        assert_eq!(layout.fans, [0]);
        assert_eq!(
            p.thermal.get_features().await.unwrap(),
            [
                ThermalFeature::Thresholds,
                ThermalFeature::FanDuty,
                ThermalFeature::Throttle,
                ThermalFeature::FanControl
            ]
        );
        let state = p.thermal.get_state().await.unwrap();
        assert_eq!(state.sensors[0].temperature, Temperature::Kelvin(340));
        assert_eq!(p.thermal.get_thresholds().await.unwrap().len(), 2);
        assert_eq!(p.thermal.get_fan_duties().await.unwrap()[0].percent, 45);
        assert_eq!(p.thermal.get_throttle().await.unwrap(), Throttle::default());
        assert_eq!(p.usb.get_attached().await.unwrap(), Hub::default().devices);
    });
}

#[test]
fn every_setter_writes_when_polkit_allows() {
    let peer = serve(true);
    peer.run(|p| async move {
        assert!(p.battery.set_charge_limit(80).await.unwrap());
        assert_eq!(p.battery.get_charge_limit().await.unwrap(), 80);
        assert!(!p.battery.set_charge_limit(80).await.unwrap());
        assert!(
            p.battery
                .set_charge_current_limit(cap(1_500))
                .await
                .unwrap()
        );
        assert_eq!(
            p.battery.get_charge_current_limit().await.unwrap(),
            cap(1_500)
        );
        p.power_led.set_level(PowerLedLevel::Low).await.unwrap();
        assert_eq!(
            p.power_led.get_brightness().await.unwrap().1,
            PowerLedLevel::Low
        );
        p.power_led.set_brightness(20).await.unwrap();
        assert_eq!(
            p.power_led.get_brightness().await.unwrap(),
            (20, PowerLedLevel::Custom)
        );
        p.power_led.set_level(PowerLedLevel::Off).await.unwrap();
        assert_eq!(
            p.power_led.get_brightness().await.unwrap().1,
            PowerLedLevel::Off
        );
        p.power_led.set_fingerprint_blink(true).await.unwrap();
        assert!(p.power_led.get_fingerprint_blink().await.unwrap());
        p.charging_led.set_enabled(false).await.unwrap();
        assert!(!p.charging_led.get_enabled().await.unwrap());
        assert_eq!(
            p.charging_led.get_side().await.unwrap(),
            ChargingLedSide::Neither
        );
        p.charging_led.set_enabled(true).await.unwrap();
        assert!(p.charging_led.get_enabled().await.unwrap());
        p.touchpad.set_haptic_intensity(25).await.unwrap();
        assert_eq!(p.touchpad.get_haptic_intensity().await.unwrap(), 25);
        p.touchpad.set_click_force(ClickForce::High).await.unwrap();
        assert_eq!(
            p.touchpad.get_click_force().await.unwrap(),
            ClickForce::High
        );
        p.touchscreen.set_enabled(false).await.unwrap();
        assert!(!p.touchscreen.get_enabled().await.unwrap());
        p.ports.set_enabled(3, false).await.unwrap();
        let ports = p.ports.get_ports().await.unwrap();
        assert_eq!(ports[3].mask, PortMask::Off);
        p.chassis.set_deck_mode(DeckMode::ForceOn).await.unwrap();
        assert_eq!(
            p.chassis.get_deck_state().await.unwrap(),
            DeckState::ForceOn
        );
        p.chassis.reset_deck().await.unwrap();
        assert_eq!(p.chassis.get_deck_state().await.unwrap(), DeckState::On);
    });
}

#[test]
fn a_refused_write_leaves_the_device_untouched() {
    let peer = serve(false);
    peer.run(|p| async move {
        assert!(denied(p.battery.set_charge_limit(80).await));
        assert!(denied(p.battery.set_charge_current_limit(cap(1_500)).await));
        assert_eq!(p.battery.get_charge_limit().await.unwrap(), 100);
        assert_eq!(
            p.battery.get_charge_current_limit().await.unwrap(),
            ChargeCurrentLimit::NoLimit
        );
        assert!(denied(p.power_led.set_level(PowerLedLevel::Low).await));
        assert!(denied(p.power_led.set_brightness(20).await));
        assert!(denied(p.power_led.set_level(PowerLedLevel::Off).await));
        assert!(denied(p.power_led.set_fingerprint_blink(true).await));
        assert_eq!(
            p.power_led.get_brightness().await.unwrap(),
            (55, PowerLedLevel::High)
        );
        assert!(!p.power_led.get_fingerprint_blink().await.unwrap());
        assert!(denied(p.charging_led.set_enabled(false).await));
        assert!(p.charging_led.get_enabled().await.unwrap());
        assert!(denied(p.touchpad.set_haptic_intensity(25).await));
        assert!(denied(p.touchpad.set_click_force(ClickForce::High).await));
        assert_eq!(p.touchpad.get_haptic_intensity().await.unwrap(), 75);
        assert_eq!(
            p.touchpad.get_click_force().await.unwrap(),
            ClickForce::Medium
        );
        assert!(denied(p.touchscreen.set_enabled(false).await));
        assert!(p.touchscreen.get_enabled().await.unwrap());
        assert!(denied(p.ports.set_enabled(3, false).await));
        let ports = p.ports.get_ports().await.unwrap();
        assert!(matches!(ports[3].mask, PortMask::On(..)));
        assert!(denied(p.chassis.set_deck_mode(DeckMode::ForceOff).await));
        assert!(denied(p.chassis.reset_deck().await));
        assert_eq!(p.chassis.get_deck_state().await.unwrap(), DeckState::On);
    });
}

#[test]
fn a_bad_argument_and_a_write_in_place_are_refused_where_polkit_refuses() {
    let peer = serve(false);
    peer.run(|p| async move {
        assert!(denied(p.battery.set_charge_limit(5).await));
        assert!(denied(p.battery.set_charge_limit(100).await));
        assert!(denied(
            p.battery
                .set_charge_current_limit(ChargeCurrentLimit::NoLimit)
                .await
        ));
        assert!(denied(p.power_led.set_brightness(0).await));
        assert!(denied(p.power_led.set_level(PowerLedLevel::Custom).await));
        assert!(denied(p.power_led.set_fingerprint_blink(false).await));
        assert!(denied(p.touchpad.set_haptic_intensity(33).await));
        assert!(denied(p.touchscreen.set_enabled(true).await));
        assert!(denied(p.charging_led.set_enabled(true).await));
        assert!(denied(p.ports.set_enabled(9, false).await));
        assert!(denied(p.ports.set_enabled(0, true).await));
        assert!(denied(p.chassis.set_deck_mode(DeckMode::Automatic).await));
    });
}

#[test]
fn a_bad_argument_is_refused_once_authorized() {
    let peer = serve(true);
    peer.run(|p| async move {
        assert!(invalid(p.battery.set_charge_limit(5).await));
        assert!(invalid(
            p.battery.set_charge_current_limit(cap(u32::MAX)).await
        ));
        assert!(invalid(p.power_led.set_brightness(0).await));
        assert!(invalid(p.power_led.set_level(PowerLedLevel::Custom).await));
        assert!(invalid(p.touchpad.set_haptic_intensity(33).await));
        assert!(invalid(p.ports.set_enabled(9, false).await));
    });
}

#[test]
fn the_last_port_on_is_refused_its_switch() {
    let peer = serve(true);
    peer.run(|p| async move {
        for port in 0..3 {
            p.ports.set_enabled(port, false).await.unwrap();
        }
        assert!(invalid(p.ports.set_enabled(3, false).await));
        let ports = p.ports.get_ports().await.unwrap();
        assert!(matches!(ports[3].mask, PortMask::On(..)));
    });
}

#[test]
fn the_port_driving_the_only_lit_display_is_refused_its_switch() {
    let peer = serve_devices(
        true,
        Devices {
            ports: Ports::new(
                Arc::new(Connectors {
                    video: vec![1],
                    ..Connectors::default()
                }),
                Arc::new(Screens {
                    displays: ONE_MONITOR,
                    ..Screens::default()
                }),
                Platform::Laptop13ProUltra3,
            ),
            ..devices()
        },
    );
    peer.run(|p| async move {
        let ports = p.ports.get_ports().await.unwrap();
        assert_eq!(ports[1].mask.refusal(), Some(OffRefusal::LastDisplay));
        assert!(invalid(p.ports.set_enabled(1, false).await));
        let ports = p.ports.get_ports().await.unwrap();
        assert!(matches!(&ports[1].mask, PortMask::On(reading, _) if reading.video));
    });
}

#[test]
fn the_root_interface_answers_the_board_the_inventory_and_the_build() {
    let peer = serve(true);
    peer.run(|p| async move {
        let daemon = root(&p).await;
        assert_eq!(daemon.get_board().await.unwrap(), board());
        assert_eq!(daemon.get_devices().await.unwrap(), parts());
        assert_eq!(
            daemon.get_build().await.unwrap().0,
            frameguin_wire::version()
        );
    });
}

/// The root proxy on the same connection as the device proxies.
async fn root(p: &Proxies) -> FrameguinProxy<'static> {
    proxy(p.battery.inner().connection()).await.unwrap()
}

#[test]
fn the_restore_switch_moves_only_where_polkit_allows() {
    let peer = serve(true);
    peer.run(|p| async move {
        let daemon = root(&p).await;
        assert!(!daemon.get_restore().await.unwrap());
        daemon.set_restore(true).await.unwrap();
        assert!(daemon.get_restore().await.unwrap());
    });
    let peer = serve(false);
    peer.run(|p| async move {
        let daemon = root(&p).await;
        assert!(denied(daemon.set_restore(true).await));
        assert!(denied(daemon.set_restore(false).await));
        assert!(!daemon.get_restore().await.unwrap());
    });
}

#[test]
fn what_was_set_is_written_back_on_request_after_a_boot() {
    let machine = Machine::new();
    let peer = machine.serve(true);
    peer.run(|p| async move {
        root(&p).await.set_restore(true).await.unwrap();
        p.battery.set_charge_limit(80).await.unwrap();
        p.battery
            .set_charge_current_limit(cap(1_500))
            .await
            .unwrap();
        p.power_led.set_level(PowerLedLevel::Low).await.unwrap();
        p.touchscreen.set_enabled(false).await.unwrap();
    });
    machine.post_resends_its_own();
    let peer = machine.serve(true);
    assert_eq!(*machine.charger.limit.lock().unwrap(), 100);
    peer.run(|p| async move {
        assert!(p.touchscreen.get_enabled().await.unwrap());
        root(&p).await.restore().await.unwrap();
        assert!(!p.touchscreen.get_enabled().await.unwrap());
    });
    assert_eq!(*machine.charger.limit.lock().unwrap(), 80);
    assert_eq!(*machine.charger.written.lock().unwrap(), [cap(1_500)]);
    assert_eq!(machine.led.level.lock().unwrap().1, PowerLedLevel::Low);
}

#[test]
fn what_was_set_before_the_switch_went_on_is_restored_too() {
    let machine = Machine::new();
    let peer = machine.serve(true);
    peer.run(|p| async move {
        p.battery.set_charge_limit(80).await.unwrap();
        p.power_led.set_level(PowerLedLevel::Low).await.unwrap();
        root(&p).await.set_restore(true).await.unwrap();
    });
    machine.post_resends_its_own();
    machine.serve(true).run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(*machine.charger.limit.lock().unwrap(), 80);
    assert_eq!(machine.led.level.lock().unwrap().1, PowerLedLevel::Low);
}

#[test]
fn the_touchpad_is_written_back_with_the_switch_off() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        p.touchpad.set_haptic_intensity(25).await.unwrap();
        p.touchpad.set_click_force(ClickForce::High).await.unwrap();
    });
    machine.haptic.sent_by_another_system();
    machine.serve(false).run(|p| async move {
        assert!(denied(root(&p).await.restore().await));
    });
    assert_eq!(machine.haptic.held(), OTHER_SYSTEMS);
    machine.serve(true).run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(machine.haptic.held(), (Some(25), Some(ClickForce::High)));
}

#[test]
fn a_touchpad_never_set_here_is_left_to_the_other_system() {
    let machine = Machine::new();
    machine.haptic.sent_by_another_system();
    machine.serve(true).run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(machine.haptic.held(), OTHER_SYSTEMS);
}

#[test]
fn a_restore_is_refused_where_polkit_refuses_and_writes_nothing_while_off() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        root(&p).await.set_restore(true).await.unwrap();
        p.battery.set_charge_limit(80).await.unwrap();
    });
    machine.post_resends_its_own();
    machine.serve(false).run(|p| async move {
        assert!(denied(root(&p).await.restore().await));
    });
    assert_eq!(*machine.charger.limit.lock().unwrap(), 100);
    machine.serve(true).run(|p| async move {
        root(&p).await.set_restore(false).await.unwrap();
    });
    machine.serve(false).run(|p| async move {
        assert!(denied(root(&p).await.restore().await));
    });
    machine.serve(true).run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(*machine.charger.limit.lock().unwrap(), 100);
}

#[test]
fn a_port_turned_off_crosses_with_no_reading() {
    let platform = Platform::Laptop13ProUltra3;
    let connectors = Connectors::default().with_port_off(platform, 3);
    let peer = serve_devices(
        true,
        Devices {
            ports: Ports::new(Arc::new(connectors), Arc::new(Screens::default()), platform),
            ..devices()
        },
    );
    peer.run(|p| async move {
        let ports = p.ports.get_ports().await.unwrap();
        assert!(matches!(&ports[2].mask, PortMask::On(..)));
        assert_eq!(ports[3].mask, PortMask::Off);
    });
}

#[test]
fn a_port_with_no_mask_to_read_crosses_unchecked() {
    let peer = serve_devices(
        true,
        Devices {
            ports: Ports::new(
                Arc::new(Connectors::default()),
                Arc::new(Screens::default()),
                Platform::Unknown,
            ),
            ..devices()
        },
    );
    peer.run(|p| async move {
        let ports = p.ports.get_ports().await.unwrap();
        assert!(matches!(&ports[0].mask, PortMask::Unchecked(reading, _) if reading.charging));
        assert!(p.ports.get_switchable().await.unwrap().is_empty());
    });
}

#[test]
fn a_device_detection_did_not_find_is_not_on_the_bus() {
    let peer = serve_devices(
        true,
        Devices {
            battery: None,
            ..devices()
        },
    );
    peer.run(|p| async move {
        assert!(absent(p.battery.get_charge_limit().await));
        assert!(p.touchscreen.get_enabled().await.is_ok());
        assert!(p.touchpad.get_click_force().await.is_ok());
        assert!(p.power_led.get_brightness().await.is_ok());
        assert!(p.charging_led.get_enabled().await.is_ok());
        assert!(p.ports.get_ports().await.is_ok());
        assert!(p.chassis.get_state().await.is_ok());
        assert!(p.privacy_switches.get_switches().await.is_ok());
        assert!(p.thermal.get_state().await.is_ok());
        assert!(p.usb.get_attached().await.is_ok());
        assert!(p.ec_log.get_log().await.is_ok());
    });
}

#[test]
fn every_fan_control_crosses_the_bus_and_back() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), FanControl::Auto);
        p.thermal
            .set_fan_control(FanControl::Fixed(60))
            .await
            .unwrap();
        assert_eq!(
            p.thermal.get_fan_control().await.unwrap(),
            FanControl::Fixed(60)
        );
        p.thermal.set_fan_control(curve()).await.unwrap();
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), curve());
        p.thermal.set_fan_control(FanControl::Auto).await.unwrap();
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), FanControl::Auto);
    });
    assert_eq!(
        machine.vents.fan_writes(),
        [
            FanWrite::Duty(0, 60),
            FanWrite::Duty(0, 68),
            FanWrite::Auto(0)
        ]
    );
}

#[test]
fn a_fan_control_refused_by_polkit_leaves_the_fans_untouched() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        p.thermal
            .set_fan_control(FanControl::Fixed(60))
            .await
            .unwrap();
    });
    machine.vents.fan_writes();
    machine.serve(false).run(|p| async move {
        assert!(denied(p.thermal.set_fan_control(curve()).await));
        assert!(denied(p.thermal.set_fan_control(FanControl::Auto).await));
        assert!(denied(
            p.thermal.set_fan_control(FanControl::Fixed(60)).await
        ));
        assert!(denied(
            p.thermal.set_fan_control(FanControl::Fixed(101)).await
        ));
        assert!(denied(p.thermal.set_fan_control(backwards_curve()).await));
        assert_eq!(
            p.thermal.get_fan_control().await.unwrap(),
            FanControl::Fixed(60)
        );
    });
    assert_eq!(machine.vents.fan_writes(), []);
}

#[test]
fn a_bad_fan_control_is_refused_once_authorized() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        assert!(invalid(
            p.thermal.set_fan_control(FanControl::Fixed(101)).await
        ));
        assert!(invalid(p.thermal.set_fan_control(backwards_curve()).await));
    });
    assert_eq!(machine.vents.fan_writes(), []);
}

#[test]
fn a_fan_curve_asked_for_is_followed_again_after_a_restore() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        root(&p).await.set_restore(true).await.unwrap();
        p.thermal.set_fan_control(curve()).await.unwrap();
    });
    machine.vents.fan_writes();
    machine.serve(true).run(|p| async move {
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), FanControl::Auto);
        root(&p).await.restore().await.unwrap();
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), curve());
    });
    assert_eq!(machine.vents.fan_writes(), [FanWrite::Duty(0, 68)]);
}

#[test]
fn a_sleep_hands_the_fans_back_and_a_restore_takes_a_curve_up_again() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        p.thermal
            .set_fan_control(FanControl::Fixed(60))
            .await
            .unwrap();
        root(&p).await.prepare_sleep().await.unwrap();
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), FanControl::Auto);
        p.thermal.set_fan_control(curve()).await.unwrap();
        root(&p).await.prepare_sleep().await.unwrap();
        assert_eq!(p.thermal.get_fan_control().await.unwrap(), curve());
    });
    assert_eq!(
        machine.vents.fan_writes(),
        [
            FanWrite::Duty(0, 60),
            FanWrite::Auto(0),
            FanWrite::Duty(0, 68),
            FanWrite::Auto(0)
        ]
    );
}

#[test]
fn a_restore_takes_a_curve_paused_for_a_sleep_back_with_the_switch_off() {
    let machine = Machine::new();
    let peer = machine.serve(true);
    peer.run(|p| async move {
        p.thermal.set_fan_control(curve()).await.unwrap();
        root(&p).await.prepare_sleep().await.unwrap();
    });
    machine.vents.fan_writes();
    peer.run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(machine.vents.fan_writes(), [FanWrite::Duty(0, 68)]);
}

#[test]
fn a_sleep_refused_by_polkit_leaves_the_fans_untouched() {
    let machine = Machine::new();
    machine.serve(true).run(|p| async move {
        p.thermal
            .set_fan_control(FanControl::Fixed(60))
            .await
            .unwrap();
    });
    machine.vents.fan_writes();
    machine.serve(false).run(|p| async move {
        assert!(denied(root(&p).await.prepare_sleep().await));
        assert_eq!(
            p.thermal.get_fan_control().await.unwrap(),
            FanControl::Fixed(60)
        );
    });
    assert_eq!(machine.vents.fan_writes(), []);
}

fn reader(needed: bool, present: bool) -> Event {
    Event::Reader {
        path: "/net/reactivated/Fprint/Device/0".into(),
        finger_needed: Some(needed),
        finger_present: Some(present),
    }
}

#[test]
fn a_sleep_hands_a_blinking_led_back_and_a_restore_lets_it_blink_again() {
    let machine = Machine::new();
    let mirrors = machine.mirrors();
    let log = Log::default();
    let mut devices = machine.devices(&mirrors);
    let led = PowerLed::new(
        machine.led.clone(),
        Box::new(Leds {
            log: log.clone(),
            ..Leds::default()
        }),
        true,
        &mirrors,
    );
    let blink = led.blink();
    devices.power_led = Some(led);
    let peer = serve_restoring(true, devices, mirrors.restore());
    peer.run(|p| async move {
        p.power_led.set_fingerprint_blink(true).await.unwrap();
    });
    let (mut schedule, t0) = (Schedule::default(), Instant::now());
    schedule.hear(reader(true, false));
    blink.follow(&mut schedule, t0).unwrap();
    peer.run(|p| async move {
        root(&p).await.prepare_sleep().await.unwrap();
    });
    schedule.hear(reader(true, true));
    schedule.hear(reader(true, false));
    blink.follow(&mut schedule, t0 + PHASE).unwrap();
    assert_eq!(writes(&log), ["lit", "darken", "release"]);
    peer.run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    blink.follow(&mut schedule, t0 + PHASE * 2).unwrap();
    assert_eq!(writes(&log), ["lit", "darken", "release", "lit"]);
}

#[test]
fn a_wait_open_through_a_restore_blinks_after_the_level_is_written_back() {
    let machine = Machine::new();
    let mirrors = machine.mirrors();
    let log = Log::default();
    let mut devices = machine.devices(&mirrors);
    let led = PowerLed::new(
        machine.led.clone(),
        Box::new(Leds {
            log: log.clone(),
            ..Leds::default()
        }),
        true,
        &mirrors,
    );
    let blink = led.blink();
    devices.power_led = Some(led);
    let peer = serve_restoring(true, devices, mirrors.restore());
    peer.run(|p| async move {
        p.power_led.set_fingerprint_blink(true).await.unwrap();
        root(&p).await.set_restore(true).await.unwrap();
        p.battery.set_charge_limit(80).await.unwrap();
        p.power_led.set_level(PowerLedLevel::Low).await.unwrap();
        root(&p).await.prepare_sleep().await.unwrap();
    });
    machine.post_resends_its_own();
    let schedule = Arc::new(Mutex::new(Schedule::default()));
    schedule.lock().unwrap().hear(reader(true, false));
    let look = {
        let (blink, schedule) = (blink.clone(), schedule.clone());
        move || {
            blink
                .follow(&mut schedule.lock().unwrap(), Instant::now())
                .unwrap();
        }
    };
    assert!(machine.charger.on_limit.set(Box::new(look.clone())).is_ok());
    peer.run(|p| async move {
        root(&p).await.restore().await.unwrap();
    });
    assert_eq!(*machine.charger.limit.lock().unwrap(), 80);
    look();
    assert_eq!(writes(&log), ["lit"]);
}
