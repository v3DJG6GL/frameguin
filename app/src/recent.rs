//! The user's own fan curve, which the Shape combo and the tray offer again
//! under Custom once a shape has replaced it, kept in the user's config
//! directory so the row outlives the app's run.

use std::cell::RefCell;
use std::path::PathBuf;
use std::{fs, io};

use frameguin_contract::{CurvePoint, CurveSetting, FanCurve};
use frameguin_modelview::fan::own_curve;
use gtk4::glib;

const GROUP: &str = "fans";
const CURVE: &str = "curve";

thread_local! {
    static KEPT: Kept = Kept::load();
}

/// Keeps the curve of the user's in `setting`, where it has one, and
/// answers the one kept. Every setting the tray is told of comes through
/// here, on the main thread. A failure to save is logged, there being no
/// window to tell; the row holds for this run anyway.
pub(crate) fn remember(setting: &CurveSetting) -> Option<FanCurve> {
    KEPT.with(|kept| {
        if let Some(curve) = own_curve(setting)
            && let Err(e) = kept.remember(curve)
        {
            eprintln!("could not keep the fan curve for the tray: {e}");
        }
        kept.curve.borrow().clone()
    })
}

/// The curve of the user's last found in force.
pub(crate) fn own() -> Option<FanCurve> {
    KEPT.with(|kept| kept.curve.borrow().clone())
}

struct Kept {
    path: PathBuf,
    file: glib::KeyFile,
    curve: RefCell<Option<FanCurve>>,
}

impl Kept {
    fn load() -> Self {
        Self::at(glib::user_config_dir().join("frameguin/recent.ini"))
    }

    /// A file that is missing or unreadable keeps nothing, and a curve the
    /// daemon would refuse is dropped.
    fn at(path: PathBuf) -> Self {
        let file = glib::KeyFile::new();
        let _ = file.load_from_file(&path, glib::KeyFileFlags::NONE);
        let curve = file
            .string(GROUP, CURVE)
            .ok()
            .and_then(|spelled| curve_from(&spelled))
            .filter(|curve| curve.check().is_ok());
        Self {
            path,
            file,
            curve: RefCell::new(curve),
        }
    }

    /// Saves only where the curve changed: the tray is told the setting in
    /// force on every read.
    fn remember(&self, curve: &FanCurve) -> io::Result<()> {
        if self.curve.borrow().as_ref() == Some(curve) {
            return Ok(());
        }
        self.curve.replace(Some(curve.clone()));
        self.file.set_string(GROUP, CURVE, &spelled(curve));
        if let Some(directory) = self.path.parent() {
            fs::create_dir_all(directory)?;
        }
        self.file.save_to_file(&self.path).map_err(io::Error::other)
    }
}

/// A curve as its points, each `°C:%`, apart by spaces.
fn spelled(curve: &FanCurve) -> String {
    let points: Vec<String> = curve
        .points
        .iter()
        .map(|point| format!("{}:{}", point.celsius, point.percent))
        .collect();
    points.join(" ")
}

fn curve_from(spelled: &str) -> Option<FanCurve> {
    let points = spelled
        .split_whitespace()
        .map(|point| {
            let (celsius, percent) = point.split_once(':')?;
            Some(CurvePoint {
                celsius: celsius.parse().ok()?,
                percent: percent.parse().ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(FanCurve { points })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use frameguin_contract::{CurvePoint, FanCurve};

    use super::{Kept, curve_from, spelled};

    struct Config(PathBuf);

    impl Config {
        fn new(test: &str) -> Self {
            let directory = std::env::temp_dir()
                .join(format!("frameguin-recent-{}-{test}", std::process::id()));
            Self(directory)
        }

        fn path(&self) -> PathBuf {
            self.0.join("frameguin/recent.ini")
        }

        fn load(&self) -> Kept {
            Kept::at(self.path())
        }
    }

    impl Drop for Config {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn own() -> FanCurve {
        FanCurve {
            points: vec![
                CurvePoint {
                    celsius: 40,
                    percent: 0,
                },
                CurvePoint {
                    celsius: 41,
                    percent: 30,
                },
                CurvePoint {
                    celsius: 80,
                    percent: 100,
                },
            ],
        }
    }

    #[test]
    fn a_curve_reads_back_as_it_was_spelled() {
        assert_eq!(spelled(&own()), "40:0 41:30 80:100");
        assert_eq!(curve_from(&spelled(&own())), Some(own()));
        assert_eq!(curve_from("40:0 41"), None);
        assert_eq!(curve_from("40:0 41:300"), None);
    }

    #[test]
    fn what_was_kept_is_offered_in_the_next_run() {
        let config = Config::new("next");
        config.load().remember(&own()).unwrap();
        assert_eq!(*config.load().curve.borrow(), Some(own()));
    }

    #[test]
    fn a_curve_the_daemon_would_refuse_is_dropped() {
        let config = Config::new("refused");
        fs::create_dir_all(config.path().parent().unwrap()).unwrap();
        fs::write(config.path(), "[fans]\ncurve=40:0 110:100\n").unwrap();
        assert_eq!(*config.load().curve.borrow(), None);
    }
}
