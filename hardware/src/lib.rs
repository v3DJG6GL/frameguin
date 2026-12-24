//! Direct access to the hardware: the transports, the roles a device needs
//! of them, and the devices over those roles.
//!
//! A device is a thing detection finds on the machine. What it offers is a
//! control trait from `frameguin_contract` where it can be read and set, and
//! a [`part::Identity`] where it is something a person bought. This crate is
//! the one implementation of the control traits that touches the machine. The
//! daemon serves it over the bus; the app implements the same traits by
//! calling the daemon; a test implements them with a stub. A process linking
//! this crate has hardware access, which is why only the daemon does.
//!
//! The transport modules divide by how the machine is reached, so the
//! filename answers which way: `ec` the EC, `led` the kernel's LED class,
//! `touchpad` the pad's own HID transport, `panel` the touch panel's,
//! `gpio` a pad on the processor through the GPIO character device, `dmi`
//! the firmware's SMBIOS table, `esrt` its table of what a capsule can
//! update, `mei` the kernel's `mei` class, `drm` the kernel's DRM class,
//! `nvme` the kernel's `NVMe` class, `usb` the kernel's USB bus, `pci` the
//! kernel's PCI bus, `wireless` the kernel's `ieee80211` class, `net` the
//! kernel's net class, `scsi` the kernel's SCSI class, `block` the kernel's
//! block layer.
//! `touchscreen` settles which of two routes a machine has, and is the role
//! over either. `sbs` is the pack's own registers and what their words mean,
//! `thermal` what the EC's memmap thermal bytes and its threshold command
//! mean, `ec_log` what its uptime command says of restarts and forced power-offs,
//! [`blink`] when a reader waiting for a finger has the power LED lit, `pd`
//! what the EC's cached PD controller version means,
//! `pd_controller` what a PD controller reads of a port's cable, contract
//! and bus and where each board's controllers sit, `bay` what an expansion
//! bay module's descriptor declares, `ccg3` what an HDMI or
//! `DisplayPort` card's firmware report means, `charger` what the charger
//! chip's registers say limits the charge rate, `platform` which board the
//! DMI strings name, `extender` what the battery extender command carries,
//! `fan_start` where the EC's fan curve starts and how far it was moved,
//! `fan_curve` what speed a curve of the daemon's asks of a fan,
//! `edid` what a panel's own block says it is, `state` the store for what
//! cannot be read back, what was asked for and factory values a write
//! replaces, `lifetime` what holds a
//! mirrored value and how to tell it still does, [`mirror`] the mirror a
//! device reads and writes such a value through, [`restore`] what a control
//! was asked to be and the switch that has it written back after firmware
//! has moved it, [`part`] what a device is as a part of the machine, `udev`
//! what udev resolved about one, `sysfs` a class or bus directory's name
//! and the read of one attribute, and [`device`] the devices themselves.

#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "a workspace-private crate with one caller; its signatures are the contract"
)]
#![expect(
    clippy::unused_async_trait_impl,
    reason = "the control traits are async for the implementation that calls over the bus; a hardware call blocks"
)]

pub(crate) mod bay;
pub mod blink;
pub(crate) mod block;
pub(crate) mod build_info;
pub(crate) mod ccg3;
pub(crate) mod charger;
pub mod device;
pub(crate) mod dmi;
pub(crate) mod drm;
pub(crate) mod ec;
pub(crate) mod ec_log;
pub(crate) mod edid;
pub(crate) mod esrt;
pub(crate) mod extender;
pub(crate) mod fan_curve;
pub(crate) mod fan_start;
pub(crate) mod gpio;
pub(crate) mod led;
pub(crate) mod lifetime;
pub(crate) mod mei;
pub mod mirror;
pub(crate) mod net;
pub(crate) mod nvme;
pub(crate) mod panel;
pub mod part;
pub(crate) mod pci;
pub(crate) mod pd;
pub(crate) mod pd_controller;
pub(crate) mod platform;
pub mod restore;
pub(crate) mod sbs;
pub(crate) mod scsi;
pub(crate) mod state;
pub(crate) mod sysfs;
pub(crate) mod thermal;
pub(crate) mod touchpad;
pub(crate) mod touchscreen;
pub(crate) mod udev;
pub(crate) mod usb;
pub(crate) mod wireless;

#[cfg(any(test, feature = "testing"))]
pub mod testing;
