//! The EC's temperature sensors and fans: a row whose summary is the hottest
//! sensor and a throttle in force, and a page listing every sensor, then the
//! fans, then the EC's two throttles.
//!
//! What each value is *called* is `frameguin_modelview::thermal`'s.

use std::rc::Rc;

use adw::prelude::*;
use frameguin_contract::{Platform, Sensor, ThermalFeature, ThermalState, Thresholds};
use frameguin_model::control::thermal::Thermal;
use frameguin_model::reading::Request;
use frameguin_modelview::thermal::{
    FAN_RANGE, NOT_PRESENT, SHUTDOWN, Scale, THROTTLE, THROTTLE_FORCED, THROTTLE_REQUESTED,
    THROTTLING, fan_label, fan_name, sensor_name, temperature_label, thermal_summary,
    throttle_label,
};
use frameguin_modelview::track::Mark;
use frameguin_wire::Bus;
use gtk4 as gtk;

use super::track::{TrackRow, legend};
use super::{Answer, Section, Sidebar, Target};
use crate::reading::{Feed, show_while_mapped};
use crate::report::{described_value, value_row};

struct SensorRow {
    sensor: Sensor,
    row: TrackRow,
}

impl SensorRow {
    fn new(group: &adw::PreferencesGroup, sensor: &Sensor) -> Self {
        Self {
            sensor: sensor.clone(),
            row: TrackRow::new(group, &sensor_name(sensor)),
        }
    }

    /// The track keeps what it shows where `thresholds` is None, as a reading
    /// carries none where nothing had asked for them and where the ask
    /// failed.
    fn show(&self, state: &ThermalState, thresholds: Option<(&[Thresholds], Scale)>) {
        let reading = state.sensors.iter().find(|s| s.index == self.sensor.index);
        let label = reading.map_or(NOT_PRESENT.to_owned(), |s| temperature_label(s.temperature));
        self.row.value.set_label(&label);
        if let Some((all, scale)) = thresholds {
            let track = reading.and_then(|s| scale.track(&self.sensor, all, s.temperature));
            self.row.track.show(track);
        }
    }
}

pub(super) fn add(
    sidebar: &Rc<Sidebar>,
    section: Section,
    feed: &Rc<Feed>,
    thermal: &Thermal<Bus>,
    platform: Platform,
) {
    let layout = thermal.layout();
    let page = adw::PreferencesPage::new();
    let sensor_group = adw::PreferencesGroup::builder()
        .title("Sensors")
        .header_suffix(&legend(
            FAN_RANGE,
            &[(Mark::Caution, THROTTLE), (Mark::Shutdown, SHUTDOWN)],
        ))
        .build();
    let sensors: Vec<SensorRow> = layout
        .sensors
        .iter()
        .map(|sensor| SensorRow::new(&sensor_group, sensor))
        .collect();
    if !sensors.is_empty() {
        page.add(&sensor_group);
    }
    let fan_group = adw::PreferencesGroup::builder().title("Cooling").build();
    let fans: Vec<(u8, gtk::Label)> = layout
        .fans
        .iter()
        .map(|index| {
            let name = fan_name(platform, *index, layout.fans.len());
            (*index, value_row(&fan_group, &name).1)
        })
        .collect();
    if !fans.is_empty() {
        page.add(&fan_group);
    }
    let throttle = thermal.has(ThermalFeature::Throttle).then(|| {
        let group = adw::PreferencesGroup::builder().title(THROTTLING).build();
        let requested = described_value(
            &group,
            THROTTLE_REQUESTED,
            "Asks the system to slow the processor",
        );
        let forced = described_value(&group, THROTTLE_FORCED, "Holds the processor back");
        page.add(&group);
        (requested, forced)
    });
    let row = sidebar.add(section, "Temperatures", &page);
    let answering = row.clone();
    sidebar.answer(move |target| (target == Target::Temperatures).then(|| Answer::row(&answering)));

    let summary = Request::THERMAL.with(Request::THROTTLE);
    let summarized = layout.clone();
    sidebar.follow(feed, summary, move |reading| {
        if let Some(state) = &reading.thermal {
            let throttle = reading.throttle.as_ref();
            row.set_subtitle(&thermal_summary(&summarized, state, throttle));
        }
    });

    let listed = layout.sensors.clone();
    let request = Request::THERMAL
        .with(Request::THRESHOLDS)
        .with(Request::FAN_DUTY)
        .with(Request::THROTTLE);
    show_while_mapped(feed, &page, request, move |reading| {
        if let Some(state) = &reading.thermal {
            let thresholds = reading
                .thresholds
                .as_deref()
                .map(|all| (all, Scale::of(platform, &listed, all)));
            for row in &sensors {
                row.show(state, thresholds);
            }
            let duties = reading.fan_duties.as_deref().unwrap_or_default();
            for (index, value) in &fans {
                let label = state
                    .fans
                    .iter()
                    .find(|f| f.index == *index)
                    .map_or(NOT_PRESENT.to_owned(), |f| fan_label(f, duties));
                value.set_label(&label);
            }
        }
        if let (Some(read), Some((requested, forced))) = (&reading.throttle, &throttle) {
            requested.set_label(&throttle_label(&read.requested));
            forced.set_label(&throttle_label(&read.forced));
        }
    });
}
