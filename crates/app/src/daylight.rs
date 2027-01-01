//! Whether it is day where the user is, from the clock, the time zone and the region in Windows.
//! Nothing is asked of the network or of Windows' location service.

use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Globalization::{
    GEO_LATITUDE, GEO_LONGITUDE, GetGeoInfoEx, GetUserDefaultGeoName, SYSGEOTYPE,
};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::core::PCWSTR;

/// The sun's height in degrees when its upper edge touches the horizon.
const SUNRISE: f64 = -0.833;
/// How far, in degrees, the middle of a country may be from the middle of its time zone. Further
/// away the user is abroad, or in one of the country's islands.
const SAME_ZONE: f64 = 20.0;
/// Countries so wide that their zone, or the one that most people there live in, says more about the
/// place than their middle.
const WIDE: [&str; 9] = ["AU", "BR", "CA", "CN", "ID", "KZ", "MX", "RU", "US"];

/// In degrees, positive to the north and east.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    latitude: f64,
    longitude: f64,
}

pub fn is_day_now() -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    is_day(now.unwrap_or_default().as_secs_f64(), here())
}

/// `seconds` count from the start of 1970 in universal time.
fn is_day(seconds: f64, place: Place) -> bool {
    height_of_sun(seconds, place) > SUNRISE
}

/// In degrees over the horizon, right to a small part of one. After the Astronomical Almanac's
/// formulas for low precision.
fn height_of_sun(seconds: f64, place: Place) -> f64 {
    // From noon on the first day of 2000.
    let days = seconds / 86_400.0 - 10_957.5;
    let anomaly = (357.528 + 0.985_600_3 * days).to_radians();
    let along = 280.460 + 0.985_647_4 * days;
    let along = (along + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let tilt = (23.439 - 0.000_000_4 * days).to_radians();
    let declination = (tilt.sin() * along.sin()).asin();
    let ascension = (tilt.cos() * along.sin()).atan2(along.cos());
    let turned = (280.460_618 + 360.985_647_366 * days + place.longitude).to_radians();
    let latitude = place.latitude.to_radians();
    let height = latitude.sin() * declination.sin()
        + latitude.cos() * declination.cos() * (turned - ascension).cos();
    height.asin().to_degrees()
}

fn here() -> Place {
    let region = region();
    let region = region.as_ref().map(|(name, place)| (name.as_str(), *place));
    guess(region, zone())
}

/// `zone` is the longitude at which the clock without summer time is right.
fn guess(region: Option<(&str, Place)>, zone: f64) -> Place {
    // Around the earth, as Samoa is to the west of 180 degrees but has the clock of the east.
    let apart = |place: Place| (place.longitude - zone + 180.0).rem_euclid(360.0) - 180.0;
    let is_near = |place: Place| apart(place).abs() <= SAME_ZONE;
    match region {
        Some((name, place)) if !WIDE.contains(&name) && is_near(place) => place,
        Some((_, place)) => Place {
            longitude: zone,
            ..place
        },
        // Then day is from six to six.
        None => Place {
            latitude: 0.0,
            longitude: zone,
        },
    }
}

fn zone() -> f64 {
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: a valid out-parameter, which stays zero if this fails.
    unsafe { GetTimeZoneInformation(&mut zone) };
    // In minutes, and positive to the west. The earth turns one degree in four minutes.
    -f64::from(zone.Bias + zone.StandardBias) / 4.0
}

/// The country or region that is set in Windows, by its two letters, and its middle.
fn region() -> Option<(String, Place)> {
    let mut name = [0u16; 16];
    // SAFETY: the buffer's length goes with it. The result is the length of the name, or 0.
    if unsafe { GetUserDefaultGeoName(&mut name) } <= 0 {
        return None;
    }
    let ask = |kind: SYSGEOTYPE| -> Option<f64> {
        let mut text = [0u16; 32];
        // SAFETY: `name` ends with a zero, which Windows wrote; the buffer's length goes with it.
        let length = unsafe { GetGeoInfoEx(PCWSTR(name.as_ptr()), kind, Some(&mut text)) };
        let text = text.get(..usize::try_from(length).ok()?.checked_sub(1)?)?;
        String::from_utf16_lossy(text).trim().parse().ok()
    };
    let place = Place {
        latitude: ask(GEO_LATITUDE).filter(|value| value.abs() <= 90.0)?,
        longitude: ask(GEO_LONGITUDE).filter(|value| value.abs() <= 180.0)?,
    };
    let name = String::from_utf16_lossy(&name);
    Some((name.trim_end_matches('\0').to_uppercase(), place))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARCH_20: f64 = 1_773_964_800.0;
    const JUNE_21: f64 = 1_782_000_000.0;
    const DECEMBER_21: f64 = 1_797_811_200.0;
    const HOUR: f64 = 3600.0;
    const ROME: Place = at(41.9, 12.5);

    const fn at(latitude: f64, longitude: f64) -> Place {
        Place {
            latitude,
            longitude,
        }
    }

    fn highest(midnight: f64, place: Place) -> f64 {
        let minutes = (0..1440).map(|minute| f64::from(minute) * 60.0);
        minutes
            .map(|time| height_of_sun(midnight + time, place))
            .fold(-90.0, f64::max)
    }

    #[test]
    fn the_sun_climbs_as_high_as_geometry_says() {
        // At noon it stands 90 degrees minus the latitude high, more or less by the earth's tilt.
        for latitude in [0.0, 30.0, 51.5, -33.9] {
            for (day, tilt) in [(MARCH_20, 0.0), (JUNE_21, 23.44), (DECEMBER_21, -23.44)] {
                let wanted = 90.0 - f64::abs(latitude - tilt);
                let got = highest(day, at(latitude, 0.0));
                assert!((got - wanted).abs() < 0.3, "{latitude} {tilt}: {got}");
            }
        }
    }

    /// The first and the last minute of the day in hours of universal time.
    fn day(midnight: f64, place: Place) -> (f64, f64) {
        let minutes = (0..1440).filter(|m| is_day(midnight + f64::from(*m) * 60.0, place));
        let minutes: Vec<_> = minutes.collect();
        let hour = |minute: Option<&i32>| f64::from(*minute.expect("a day")) / 60.0;
        (hour(minutes.first()), hour(minutes.last()))
    }

    #[test]
    fn days_are_as_long_as_they_should_be() {
        // Day and night are the same in spring, but for the sun's size and the bending of light.
        let (rises, sets) = day(MARCH_20, at(41.9, 0.0));
        assert!((sets - rises - 12.15).abs() < 0.1, "{rises} {sets}");
        // Each degree to the east is four minutes earlier.
        let (earlier, _) = day(MARCH_20, at(41.9, 15.0));
        assert!((rises - earlier - 1.0).abs() < 0.05);
        // Rome has about 15 h 14 min of day in June and 9 h 8 min in December.
        let (rises, sets) = day(JUNE_21, ROME);
        assert!((sets - rises - 15.23).abs() < 0.15, "{rises} {sets}");
        let (rises, sets) = day(DECEMBER_21, ROME);
        assert!((sets - rises - 9.13).abs() < 0.15, "{rises} {sets}");
    }

    #[test]
    fn far_north_the_sun_stays_up_or_away() {
        let tromso = at(69.65, 18.96);
        for hour in 0..24 {
            let hour = f64::from(hour) * HOUR;
            assert!(is_day(JUNE_21 + hour, tromso));
            assert!(!is_day(DECEMBER_21 + hour, tromso));
        }
    }

    #[test]
    fn the_zone_decides_where_in_a_large_country() {
        // Italy lies inside of its zone, which is centred on 15 degrees, and Spain keeps the
        // clock of Berlin.
        assert_eq!(guess(Some(("IT", ROME)), 15.0), ROME);
        assert_eq!(guess(Some(("ES", at(40.4, -3.6))), 15.0), at(40.4, -3.6));
        // Samoa and Tonga, 13 hours ahead.
        assert_eq!(
            guess(Some(("WS", at(-13.8, -172.3))), 195.0),
            at(-13.8, -172.3)
        );
        assert_eq!(
            guess(Some(("TO", at(-21.2, -175.2))), 195.0),
            at(-21.2, -175.2)
        );
        // On a journey to New York.
        assert_eq!(guess(Some(("IT", ROME)), -75.0), at(41.9, -75.0));
        // Los Angeles, Sydney, Perth and Shanghai.
        for (name, middle, zone) in [
            ("US", at(39.8, -98.6), -120.0),
            ("AU", at(-25.3, 133.8), 150.0),
            ("AU", at(-25.3, 133.8), 120.0),
            ("CN", at(35.9, 104.2), 120.0),
        ] {
            let place = at(middle.latitude, zone);
            assert_eq!(guess(Some((name, middle)), zone), place, "{name}");
        }
        assert_eq!(guess(None, 30.0), at(0.0, 30.0));
    }

    #[test]
    fn windows_knows_where_it_is() {
        let here = here();
        assert!(here.latitude.abs() <= 90.0 && here.longitude.abs() <= 210.0);
        let _ = is_day_now();
    }
}
