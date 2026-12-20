//! Editing a fan curve a point at a time, each edit kept inside what
//! [`FanControl::check`](frameguin_contract::FanControl::check) takes: no more
//! and no fewer points than it allows, temperatures rising from point to point,
//! duties never falling, and the last point at full speed.

use frameguin_contract::{
    CurvePoint, FanCurve, MAX_CURVE_CELSIUS, MAX_CURVE_POINTS, MAX_FAN_PERCENT, MIN_CURVE_POINTS,
};

/// Where the point at `index` lands when dragged to `celsius` and `percent`:
/// strictly between its neighbours' temperatures and between their duties,
/// inside the curve's range at either end, and at full speed where it is the
/// last point.
#[must_use]
pub fn drag(curve: &FanCurve, index: usize, celsius: u8, percent: u8) -> CurvePoint {
    let points = &curve.points;
    let previous = index.checked_sub(1).and_then(|i| points.get(i));
    let next = points.get(index + 1);
    let coolest = previous.map_or(0, |p| p.celsius.saturating_add(1));
    let hottest = next.map_or(MAX_CURVE_CELSIUS, |p| p.celsius.saturating_sub(1));
    let lowest = previous.map_or(0, |p| p.percent);
    let highest = next.map_or(MAX_FAN_PERCENT, |p| p.percent);
    let percent = if next.is_some() {
        percent.min(highest).max(lowest)
    } else {
        MAX_FAN_PERCENT
    };
    CurvePoint {
        celsius: celsius.min(hottest).max(coolest),
        percent,
    }
}

/// Adds a point at `celsius` on the line the curve already draws, so the
/// curve is unchanged until the point is moved, and answers where it went —
/// past the last point, at full speed as the last point is. None, leaving
/// the curve as it was, where the curve has all the points it may, or one
/// already sits at `celsius`, or `celsius` is past the range.
pub fn insert(curve: &mut FanCurve, celsius: u8) -> Option<usize> {
    if curve.points.len() >= MAX_CURVE_POINTS
        || celsius > MAX_CURVE_CELSIUS
        || curve.points.iter().any(|p| p.celsius == celsius)
    {
        return None;
    }
    let index = curve
        .points
        .iter()
        .take_while(|p| p.celsius < celsius)
        .count();
    let percent = if index == curve.points.len() {
        MAX_FAN_PERCENT
    } else {
        curve.duty_at(i32::from(celsius))
    };
    curve.points.insert(index, CurvePoint { celsius, percent });
    Some(index)
}

/// Removes the point at `index`, and answers whether it did: never below the
/// fewest points a curve takes, and never the last point, which holds the
/// curve at full speed.
pub fn remove(curve: &mut FanCurve, index: usize) -> bool {
    if curve.points.len() <= MIN_CURVE_POINTS || index + 1 >= curve.points.len() {
        return false;
    }
    curve.points.remove(index);
    true
}

/// The duty the daemon sends at each whole °C the curve spans, coolest
/// first: what the curve asks for between its points as much as at them.
pub fn duties(curve: &FanCurve) -> impl Iterator<Item = (u8, u8)> + '_ {
    (0..=MAX_CURVE_CELSIUS).map(|celsius| (celsius, curve.duty_at(i32::from(celsius))))
}

/// Where the fans start turning, None where they turn at every temperature
/// — or at none — and where they reach full speed, None where they never
/// do.
#[must_use]
pub fn landmarks(curve: &FanCurve) -> (Option<u8>, Option<u8>) {
    let start = duties(curve)
        .find(|&(_, duty)| duty > 0)
        .and_then(|(celsius, _)| (celsius > 0).then_some(celsius));
    let full = duties(curve)
        .find(|&(_, duty)| duty >= MAX_FAN_PERCENT)
        .map(|(celsius, _)| celsius);
    (start, full)
}

#[cfg(test)]
mod tests {
    use frameguin_contract::{CurvePoint, FanControl, FanCurve, MAX_CURVE_POINTS};

    use super::{drag, insert, landmarks, remove};

    fn curve(pairs: &[(u8, u8)]) -> FanCurve {
        FanCurve {
            points: pairs
                .iter()
                .map(|&(celsius, percent)| CurvePoint { celsius, percent })
                .collect(),
        }
    }

    fn checks(curve: &FanCurve) -> bool {
        FanControl::Curve(curve.clone()).check().is_ok()
    }

    #[test]
    fn a_point_dragged_past_a_neighbour_stops_beside_it() {
        let curve = curve(&[(40, 10), (60, 30), (80, 100)]);
        assert_eq!(
            drag(&curve, 1, 90, 100),
            CurvePoint {
                celsius: 79,
                percent: 100
            }
        );
        assert_eq!(
            drag(&curve, 1, 20, 0),
            CurvePoint {
                celsius: 41,
                percent: 10
            }
        );
    }

    #[test]
    fn an_end_point_is_held_inside_the_range() {
        let curve = curve(&[(40, 10), (60, 100)]);
        assert_eq!(
            drag(&curve, 0, 0, 0),
            CurvePoint {
                celsius: 0,
                percent: 0
            }
        );
        assert_eq!(
            drag(&curve, 1, 200, 200),
            CurvePoint {
                celsius: 110,
                percent: 100
            }
        );
    }

    #[test]
    fn the_last_point_stays_at_full_speed() {
        let curve = curve(&[(40, 10), (60, 100)]);
        assert_eq!(
            drag(&curve, 1, 70, 20),
            CurvePoint {
                celsius: 70,
                percent: 100
            }
        );
    }

    #[test]
    fn a_dragged_curve_still_checks() {
        let mut edited = curve(&[(40, 10), (41, 30), (42, 100)]);
        edited.points[1] = drag(&edited, 1, 0, 100);
        edited.points[2] = drag(&edited, 2, 110, 0);
        assert!(checks(&edited));
    }

    #[test]
    fn an_inserted_point_sits_on_the_line_in_order() {
        let mut edited = curve(&[(40, 10), (60, 30), (80, 100)]);
        assert_eq!(insert(&mut edited, 50), Some(1));
        assert_eq!(edited, curve(&[(40, 10), (50, 20), (60, 30), (80, 100)]));
        assert_eq!(insert(&mut edited, 30), Some(0));
        assert_eq!(
            edited.points[0],
            CurvePoint {
                celsius: 30,
                percent: 10
            }
        );
        assert!(checks(&edited));
    }

    #[test]
    fn a_point_inserted_past_the_last_is_at_full_speed() {
        let mut edited = curve(&[(40, 10), (60, 100)]);
        assert_eq!(insert(&mut edited, 90), Some(2));
        assert_eq!(edited, curve(&[(40, 10), (60, 100), (90, 100)]));
        assert!(checks(&edited));
    }

    #[test]
    fn no_point_is_inserted_onto_another_past_the_range_or_past_the_most() {
        let mut edited = curve(&[(40, 10), (60, 100)]);
        assert_eq!(insert(&mut edited, 40), None);
        assert_eq!(insert(&mut edited, 111), None);
        let mut full = curve(&[
            (10, 0),
            (20, 10),
            (30, 20),
            (40, 30),
            (50, 40),
            (60, 50),
            (70, 60),
            (80, 100),
        ]);
        assert_eq!(full.points.len(), MAX_CURVE_POINTS);
        assert_eq!(insert(&mut full, 85), None);
        assert_eq!(full.points.len(), MAX_CURVE_POINTS);
    }

    #[test]
    fn a_point_is_removed_down_to_the_fewest_and_never_the_last() {
        let mut edited = curve(&[(40, 10), (50, 20), (60, 100)]);
        assert!(!remove(&mut edited, 2));
        assert!(remove(&mut edited, 1));
        assert_eq!(edited, curve(&[(40, 10), (60, 100)]));
        assert!(!remove(&mut edited, 0));
        assert!(!remove(&mut curve(&[(40, 10), (50, 20), (60, 100)]), 3));
    }

    #[test]
    fn landmarks_are_where_the_duty_first_turns_and_first_is_full() {
        assert_eq!(
            landmarks(&curve(&[(54, 0), (55, 20), (100, 100)])),
            (Some(55), Some(100))
        );
        assert_eq!(
            landmarks(&curve(&[(20, 0), (80, 20), (100, 100)])),
            (Some(22), Some(100))
        );
        assert_eq!(landmarks(&curve(&[(40, 25), (92, 100)])), (None, Some(92)));
        assert_eq!(
            landmarks(&curve(&[(40, 0), (60, 80), (80, 100)])),
            (Some(41), Some(80))
        );
    }
}
