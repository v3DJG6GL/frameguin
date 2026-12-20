//! How the app shows the machine: the words for every value, the presets a
//! control offers with the row each one sits on, the names for the curated
//! facts `frameguin_model` holds, and the catalog of what a part is sold
//! as. A front end takes its words and rows from here, so two of them cannot
//! disagree about what a value is called or what a row sends.

pub mod battery;
pub mod charging_led;
pub mod chassis;
pub mod date;
pub mod ec_log;
pub mod extender;
pub mod fan;
pub mod part;
pub mod port;
pub mod port_map;
pub mod ports;
pub mod power_led;
pub mod privacy_switches;
pub mod reading;
pub mod rows;
pub mod thermal;
pub mod touchpad;
pub mod touchscreen;
pub mod track;
pub mod units;
pub mod usb;
pub(crate) mod words;
