//! The user's own fan curve, which the Shape combo and the tray offer again
//! under Custom once a shape has replaced it, and the constant speed last
//! used, which the Constant row and the tray offer again, kept in the
//! user's config directory so the rows outlive the app's run.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::{fs, io};

use frameguin_contract::{CurvePoint, CurveSetting, FanCurve, MAX_FAN_PERCENT};
use frameguin_modelview::fan::{MIN_CONSTANT_PERCENT, constant_setting, own_curve};
use gtk4::glib;

const GROUP: &str = "fans";
const CURVE: &str = "curve";
const CONSTANT: &str = "constant";

thread_local! {
    static KEPT: Kept = Kept::load();
}

/// What a menu offers again: the user's own curve and the constant speed
/// last used, each None until one was found in force.
#[derive(Clone, Default)]
pub(crate) struct Recent {
    pub(crate) own: Option<FanCurve>,
    pub(crate) constant: Option<u8>,
}

/// Keeps the curve of the user's or the constant speed in `setting`, where
/// it holds one, and answers what is kept. Every setting the tray is told of
/// comes through here, on the main thread. A failure to save is logged,
/// there being no window to tell; the row holds for this run anyway.
pub(crate) fn remember(setting: &CurveSetting) -> Recent {
    KEPT.with(|kept| {
        let saved = match (own_curve(setting), constant_setting(setting)) {
            (Some(curve), _) => kept.remember_curve(curve),
            (None, Some(percent)) => kept.remember_constant(percent),
            (None, None) => Ok(()),
        };
        if let Err(e) = saved {
            eprintln!("could not keep the fan curve for the tray: {e}");
        }
        kept.recent()
    })
}

/// The curve of the user's last found in force.
pub(crate) fn own() -> Option<FanCurve> {
    KEPT.with(|kept| kept.curve.borrow().clone())
}

/// The constant speed last found in force.
pub(crate) fn constant() -> Option<u8> {
    KEPT.with(|kept| kept.constant.get())
}

struct Kept {
    path: PathBuf,
    file: glib::KeyFile,
    curve: RefCell<Option<FanCurve>>,
    constant: Cell<Option<u8>>,
}

impl Kept {
    fn load() -> Self {
        Self::at(glib::user_config_dir().join("frameguin/recent.ini"))
    }

    /// A file that is missing or unreadable keeps nothing, and a curve the
    /// daemon would refuse or a speed no constant has is dropped.
    fn at(path: PathBuf) -> Self {
        let file = glib::KeyFile::new();
        let _ = file.load_from_file(&path, glib::KeyFileFlags::NONE);
        let curve = file
            .string(GROUP, CURVE)
            .ok()
            .and_then(|spelled| curve_from(&spelled))
            .filter(|curve| curve.check().is_ok());
        let constant = file
            .integer(GROUP, CONSTANT)
            .ok()
            .and_then(|percent| u8::try_from(percent).ok())
            .filter(|percent| (MIN_CONSTANT_PERCENT..=MAX_FAN_PERCENT).contains(percent));
        Self {
            path,
            file,
            curve: RefCell::new(curve),
            constant: Cell::new(constant),
        }
    }

    fn recent(&self) -> Recent {
        Recent {
            own: self.curve.borrow().clone(),
            constant: self.constant.get(),
        }
    }

    /// Saves only where the curve changed: the tray is told the setting in
    /// force on every read.
    fn remember_curve(&self, curve: &FanCurve) -> io::Result<()> {
        if self.curve.borrow().as_ref() == Some(curve) {
            return Ok(());
        }
        self.curve.replace(Some(curve.clone()));
        self.file.set_string(GROUP, CURVE, &spelled(curve));
        self.save()
    }

    /// Saves only where the speed changed, as a curve does.
    fn remember_constant(&self, percent: u8) -> io::Result<()> {
        if self.constant.replace(Some(percent)) == Some(percent) {
            return Ok(());
        }
        self.file.set_integer(GROUP, CONSTANT, i32::from(percent));
        self.save()
    }

    fn save(&self) -> io::Result<()> {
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
        config.load().remember_curve(&own()).unwrap();
        config.load().remember_constant(55).unwrap();
        let kept = config.load().recent();
        assert_eq!(kept.own, Some(own()));
        assert_eq!(kept.constant, Some(55));
    }

    #[test]
    fn a_speed_no_constant_has_is_dropped() {
        let config = Config::new("speed");
        fs::create_dir_all(config.path().parent().unwrap()).unwrap();
        for spelled in ["0", "101", "-5", "fast"] {
            fs::write(config.path(), format!("[fans]\nconstant={spelled}\n")).unwrap();
            assert_eq!(config.load().constant.get(), None);
        }
        fs::write(config.path(), "[fans]\nconstant=1\n").unwrap();
        assert_eq!(config.load().constant.get(), Some(1));
    }

    #[test]
    fn a_curve_the_daemon_would_refuse_is_dropped() {
        let config = Config::new("refused");
        fs::create_dir_all(config.path().parent().unwrap()).unwrap();
        fs::write(config.path(), "[fans]\ncurve=40:0 110:100\n").unwrap();
        assert_eq!(*config.load().curve.borrow(), None);
    }
}
