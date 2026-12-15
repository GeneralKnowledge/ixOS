//! Tools: what the phone knows that the model shouldn't guess. The clock
//! and time zone, where the phone is, sunrise and sunset worked out from
//! that place and date, and a calculator (the embedded Python). The model
//! chooses a tool; the harness runs it and hands the facts to the answer.

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use forge_runtime::now_ms;

use crate::harness::python_lab::PythonHost;
use crate::native::location::{LocationAccuracy, LocationEvent, LocationOptions, LocationService};
use crate::native::{NativePermission, NativeServices};

/// The tools, as the model names them.
pub(crate) const TOOLS: &[(&str, &str)] = &[
    ("none", "no tool: answer from what you know"),
    ("calculate", "a calculator: input is Python that prints the result (the math module is available)"),
    ("clock", "the phone's date, time, day of the week and time zone"),
    ("sun", "sunrise, sunset, solar noon and day length where the phone is; input is \"today\" or \"tomorrow\""),
    ("location", "where the phone is (latitude and longitude)"),
];

/// Where a place is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy_m: f64,
}

/// What the phone knows: the time and its offset, and where it is.
pub(crate) trait Facts: Send + Sync {
    /// Unix milliseconds, the offset from UTC in minutes, and the zone's
    /// name ("Europe/London").
    fn now(&self) -> (i64, i32, String);
    fn place(&self) -> Result<Place, String>;
}

/// The phone: the clock, the time zone Swift reports, Core Location.
pub(crate) struct PhoneFacts {
    pub utc_offset_minutes: i32,
    pub time_zone: String,
}

/// How long to wait for a location fix.
const FIX_WAIT: Duration = Duration::from_secs(10);
/// A remembered fix younger than this is used as it is.
const FIX_FRESH_MS: i64 = 30 * 60_000;

impl Facts for PhoneFacts {
    fn now(&self) -> (i64, i32, String) {
        (now_ms(), self.utc_offset_minutes, self.time_zone.clone())
    }

    fn place(&self) -> Result<Place, String> {
        let native = NativeServices::installed()
            .map_err(|_| "This build can't use location.".to_string())?;
        let status = forge_runtime::block_on(native.request_permission(NativePermission::Location));
        if !status.allows_use() {
            return Err("Device Lab isn't allowed to use your location. Allow it in Settings, Device Lab, Location.".into());
        }
        let service = LocationService::installed()
            .map_err(|_| "This build can't use location.".to_string())?;
        let place = |fix: &crate::native::location::LocationFix| Place {
            latitude: fix.latitude,
            longitude: fix.longitude,
            accuracy_m: fix.horizontal_accuracy_m,
        };
        if let Some(fix) = service.last_known() {
            if now_ms() - fix.timestamp_ms < FIX_FRESH_MS {
                return Ok(place(&fix));
            }
        }
        let (send, receive) = mpsc::channel();
        let options = LocationOptions {
            // A kilometre is plenty for the sun and the time of day.
            accuracy: LocationAccuracy::Kilometer,
            distance_filter_m: None,
            include_heading: false,
            background: false,
        };
        let _watch = service
            .watch(options, move |event| {
                let _ = send.send(event.clone());
            })
            .map_err(|e| format!("Location didn't start: {e}"))?;
        let deadline = std::time::Instant::now() + FIX_WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match receive.recv_timeout(left) {
                Ok(LocationEvent::Fix { fix }) => return Ok(place(&fix)),
                Ok(LocationEvent::Failed { reason, .. }) => {
                    return Err(format!("Location failed: {reason}"))
                }
                Ok(_) => continue,
                Err(_) => {
                    return service
                        .last_known()
                        .map(|fix| place(&fix))
                        .ok_or_else(|| "No location fix within 10 seconds.".into())
                }
            }
        }
    }
}

/// A tool's answer: a few lines of facts, and the values a sample can be
/// judged by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolResult {
    pub ok: bool,
    pub text: String,
}

// ---- Dates (proleptic Gregorian, days since 1970-01-01) ----

/// (year, month, day) of a day number (Howard Hinnant's algorithm).
pub(crate) fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The day number of a date.
#[cfg(test)]
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const WEEKDAYS: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn date_words(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!(
        "{} {} {} {}",
        WEEKDAYS[day.rem_euclid(7) as usize],
        d,
        MONTHS[m as usize - 1],
        y
    )
}

/// "14:05" for Unix milliseconds at an offset.
fn clock_time(ms: i64, offset_minutes: i32) -> String {
    let local = ms.div_euclid(60_000) + i64::from(offset_minutes);
    let minute = local.rem_euclid(1_440);
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn offset_words(offset_minutes: i32) -> String {
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let m = offset_minutes.abs();
    format!("UTC{sign}{:02}:{:02}", m / 60, m % 60)
}

// ---- The sun (the sunrise equation, NOAA's simplified form; about a minute) ----

/// Sunrise, solar noon and sunset (Unix milliseconds) on local day `day`
/// at a place, or why there are none (polar day or night).
pub(crate) fn sun_times(
    day: i64,
    latitude: f64,
    longitude: f64,
) -> Result<(i64, i64, i64), &'static str> {
    let rad = std::f64::consts::PI / 180.0;
    // Julian day of the date's noon, where the place is.
    let julian = day as f64 + 2_440_587.5;
    let n = (julian - 2_451_545.0 + 0.0008).ceil();
    let mean = n - longitude / 360.0;
    let m = (357.5291 + 0.985_600_28 * mean).rem_euclid(360.0);
    let c =
        1.9148 * (m * rad).sin() + 0.02 * (2.0 * m * rad).sin() + 0.0003 * (3.0 * m * rad).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
    let transit =
        2_451_545.0 + mean + 0.0053 * (m * rad).sin() - 0.0069 * (2.0 * lambda * rad).sin();
    let declination = ((lambda * rad).sin() * (23.4397 * rad).sin()).asin();
    let cos_hour = ((-0.833 * rad).sin() - (latitude * rad).sin() * declination.sin())
        / ((latitude * rad).cos() * declination.cos());
    if cos_hour > 1.0 {
        return Err("The sun doesn't rise there that day (polar night).");
    }
    if cos_hour < -1.0 {
        return Err("The sun doesn't set there that day (midnight sun).");
    }
    let hour = cos_hour.acos() / rad;
    let ms = |j: f64| ((j - 2_440_587.5) * 86_400_000.0).round() as i64;
    Ok((
        ms(transit - hour / 360.0),
        ms(transit),
        ms(transit + hour / 360.0),
    ))
}

/// Runs a tool.
pub(crate) fn run_tool(
    name: &str,
    input: &str,
    facts: &dyn Facts,
    python: Option<&Arc<dyn PythonHost>>,
    checks: &std::path::Path,
) -> ToolResult {
    let (now, offset, zone) = facts.now();
    let today = forge_runtime::time::local_day(now, offset);
    match name {
        "clock" => ToolResult {
            ok: true,
            text: format!(
                "date: {}\ntime: {}\ntime zone: {} ({})",
                date_words(today),
                clock_time(now, offset),
                zone,
                offset_words(offset)
            ),
        },
        "location" => match facts.place() {
            Ok(p) => ToolResult {
                ok: true,
                text: format!(
                    "latitude: {:.4}\nlongitude: {:.4}\naccuracy: about {:.0} m",
                    p.latitude, p.longitude, p.accuracy_m
                ),
            },
            Err(reason) => ToolResult {
                ok: false,
                text: reason,
            },
        },
        "sun" => {
            let day = if input.to_lowercase().contains("tomorrow") {
                today + 1
            } else {
                today
            };
            let place = match facts.place() {
                Ok(p) => p,
                Err(reason) => {
                    return ToolResult {
                        ok: false,
                        text: reason,
                    }
                }
            };
            match sun_times(day, place.latitude, place.longitude) {
                Ok((rise, noon, set)) => {
                    let length = (set - rise) / 60_000;
                    ToolResult {
                        ok: true,
                        text: format!(
                            "day: {}\nsunrise: {}\nsolar noon: {}\nsunset: {}\nday length: {} h {} min\ntime zone: {} ({})\nworked out for latitude {:.2}, longitude {:.2}",
                            date_words(day),
                            clock_time(rise, offset),
                            clock_time(noon, offset),
                            clock_time(set, offset),
                            length / 60,
                            length % 60,
                            zone,
                            offset_words(offset),
                            place.latitude,
                            place.longitude
                        ),
                    }
                }
                Err(reason) => ToolResult {
                    ok: true,
                    text: format!("day: {}\n{reason}", date_words(day)),
                },
            }
        }
        "calculate" => {
            let Some(python) = python else {
                return ToolResult {
                    ok: false,
                    text: "There is no Python in this build, so no calculator.".into(),
                };
            };
            let code = super::run::calculator_code(input);
            let (failed, output, timed_out) =
                super::check::run(python, checks, &code, super::run::CHECK_LIMIT);
            let output = output.trim().to_string();
            if timed_out {
                ToolResult {
                    ok: false,
                    text: "The calculation didn't finish in time.".into(),
                }
            } else if failed || output.is_empty() {
                ToolResult {
                    ok: false,
                    text: format!(
                        "The calculation failed:\n{}",
                        if output.is_empty() {
                            "it printed nothing"
                        } else {
                            &output
                        }
                    ),
                }
            } else {
                // cut: a calculator answer keeps its last lines
                let lines: Vec<&str> = output.lines().collect();
                let shown = lines[lines.len().saturating_sub(5)..].join("\n");
                ToolResult {
                    ok: true,
                    text: format!("result: {shown}"),
                }
            }
        }
        _ => ToolResult {
            ok: false,
            text: format!("There is no tool called {name}."),
        },
    }
}

/// The tool the question's words point to, if any, as a hint to the model
/// and a nudge when it chooses none.
pub(crate) fn suggested(question: &str) -> Option<&'static str> {
    let t = question.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&[
        "sunset",
        "sunrise",
        "sun set",
        "sun rise",
        "get dark",
        "gets dark",
        "daylight",
        "golden hour",
        "dusk",
        "dawn",
        "solar noon",
    ]) {
        Some("sun")
    } else if has(&[
        "what time",
        "the time",
        "time is it",
        "what day",
        "today's date",
        "what date",
        "which day",
        "day of the week",
        "how long until",
        "how many days until",
        "how long ago",
    ]) {
        Some("clock")
    } else if has(&[
        "where am i",
        "my location",
        "where is this phone",
        "my coordinates",
    ]) {
        Some("location")
    } else if t.chars().filter(|c| c.is_ascii_digit()).count() >= 2
        && (has(&[
            "+",
            "*",
            "/",
            " x ",
            "times",
            "plus",
            "minus",
            "divided",
            "percent",
            "%",
            "square root",
            "sqrt",
            "power",
            "how many",
            "how much",
            "calculate",
            "total",
            "cost",
        ]))
    {
        Some("calculate")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 15), 20_802);
        assert_eq!(civil(20_802), (2026, 12, 15));
        assert_eq!(date_words(20_802), "Tuesday 15 December 2026");
        assert_eq!(
            clock_time(20_802 * 86_400_000 + 13 * 3_600_000 + 5 * 60_000, 60),
            "14:05"
        );
        assert_eq!(offset_words(-330), "UTC-05:30");
    }

    fn minutes(ms: i64, offset: i32) -> i64 {
        (ms.div_euclid(60_000) + i64::from(offset)).rem_euclid(1_440)
    }

    #[test]
    fn sun_times_match_published_ones() {
        // London, 21 June 2024: sunrise 04:43, sunset 21:21 BST (timeanddate.com).
        let (rise, _, set) = sun_times(days_from_civil(2024, 6, 21), 51.5074, -0.1278).unwrap();
        assert!(
            (minutes(rise, 60) - (4 * 60 + 43)).abs() <= 3,
            "{}",
            clock_time(rise, 60)
        );
        assert!(
            (minutes(set, 60) - (21 * 60 + 21)).abs() <= 3,
            "{}",
            clock_time(set, 60)
        );
        // Sydney, 21 December 2024: sunrise 05:41, sunset 20:05 AEDT.
        let (rise, _, set) = sun_times(days_from_civil(2024, 12, 21), -33.8688, 151.2093).unwrap();
        assert!(
            (minutes(rise, 660) - (5 * 60 + 41)).abs() <= 3,
            "{}",
            clock_time(rise, 660)
        );
        assert!(
            (minutes(set, 660) - (20 * 60 + 5)).abs() <= 3,
            "{}",
            clock_time(set, 660)
        );
        // Tromsø in December: polar night.
        assert!(sun_times(days_from_civil(2024, 12, 21), 69.65, 18.96).is_err());
    }

    #[test]
    fn questions_point_to_tools() {
        assert_eq!(suggested("When is sunset today?"), Some("sun"));
        assert_eq!(suggested("What time is it?"), Some("clock"));
        assert_eq!(suggested("What is 17.5% of 2,340?"), Some("calculate"));
        assert_eq!(suggested("Who wrote Hamlet?"), None);
    }
}
