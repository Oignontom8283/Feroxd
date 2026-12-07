//! Temperatures and fan speeds, from the kernel's `hwmon` interface (`/sys/class/hwmon`), with the thermal zones as a
//! fallback. What cannot be read is not listed: nothing is invented.

use crate::source::Source;
use serde::Serialize;

/// A temperature.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Temperature {
    /// The chip that measures it (`coretemp`, `adt7475`...).
    pub chip: String,
    /// What it measures (`Core 0`, `temp1`...).
    pub label: String,
    /// Degrees Celsius.
    pub celsius: f64,
}

/// A fan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fan {
    /// The chip that measures it.
    pub chip: String,
    /// Which fan (`fan1`, or the label the chip gives).
    pub label: String,
    /// Revolutions per minute.
    pub rpm: u32,
}

/// Everything that could be read.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Sensors {
    /// The temperatures.
    pub temperatures: Vec<Temperature>,
    /// The fans.
    pub fans: Vec<Fan>,
}

/// A temperature outside this is a broken sensor, not a measure.
const SANE_CELSIUS: std::ops::RangeInclusive<f64> = -40.0..=150.0;

fn read_text(src: &(impl Source + ?Sized), path: &str) -> Option<String> {
    let text = src.read(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The number between a prefix and `_input` in a file name such as `temp2_input`.
fn index_of(file: &str, prefix: &str) -> Option<u32> {
    file.strip_prefix(prefix)?
        .strip_suffix("_input")?
        .parse()
        .ok()
}

/// Reads the sensors.
pub fn read_sensors(src: &(impl Source + ?Sized)) -> Sensors {
    let mut sensors = Sensors::default();
    for hwmon in src.list("/sys/class/hwmon").unwrap_or_default() {
        let base = format!("/sys/class/hwmon/{hwmon}");
        let mut chip = read_text(src, &format!("{base}/name")).unwrap_or_else(|| hwmon.clone());
        // the temperature of a disk (`drivetemp`) is named after the disk
        let disk = (chip == "drivetemp")
            .then(|| src.list(&format!("{base}/device/block")).ok())
            .flatten()
            .and_then(|names| names.into_iter().next());
        if disk.is_some() {
            "disk".clone_into(&mut chip);
        }
        let files = src.list(&base).unwrap_or_default();
        let mut temps: Vec<u32> = files.iter().filter_map(|f| index_of(f, "temp")).collect();
        temps.sort_unstable();
        for n in temps {
            let Some(milli) = read_text(src, &format!("{base}/temp{n}_input"))
                .and_then(|t| t.parse::<i64>().ok())
            else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let celsius = milli as f64 / 1000.0;
            if SANE_CELSIUS.contains(&celsius) {
                let label = disk
                    .clone()
                    .or_else(|| read_text(src, &format!("{base}/temp{n}_label")))
                    .unwrap_or_else(|| format!("temp{n}"));
                sensors.temperatures.push(Temperature {
                    chip: chip.clone(),
                    label,
                    celsius,
                });
            }
        }
        let mut fans: Vec<u32> = files.iter().filter_map(|f| index_of(f, "fan")).collect();
        fans.sort_unstable();
        for n in fans {
            let Some(rpm) =
                read_text(src, &format!("{base}/fan{n}_input")).and_then(|t| t.parse::<u32>().ok())
            else {
                continue;
            };
            let label = read_text(src, &format!("{base}/fan{n}_label"))
                .unwrap_or_else(|| format!("fan{n}"));
            sensors.fans.push(Fan {
                chip: chip.clone(),
                label,
                rpm,
            });
        }
    }
    // the thermal zones stand for the processor when nothing but the disks gave a temperature
    if sensors.temperatures.iter().all(|t| t.chip == "disk") {
        for zone in src.list("/sys/class/thermal").unwrap_or_default() {
            if !zone.starts_with("thermal_zone") {
                continue;
            }
            let base = format!("/sys/class/thermal/{zone}");
            let Some(milli) =
                read_text(src, &format!("{base}/temp")).and_then(|t| t.parse::<i64>().ok())
            else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let celsius = milli as f64 / 1000.0;
            if SANE_CELSIUS.contains(&celsius) {
                sensors.temperatures.push(Temperature {
                    chip: "thermal".to_owned(),
                    label: read_text(src, &format!("{base}/type")).unwrap_or(zone),
                    celsius,
                });
            }
        }
    }
    sensors
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::source::FakeFs;

    #[test]
    fn the_temperature_of_a_disk_is_named_after_the_disk() {
        let fs = FakeFs::new()
            .with("/sys/class/hwmon/hwmon1/name", "drivetemp\n")
            .with("/sys/class/hwmon/hwmon1/temp1_input", "30000\n")
            .with("/sys/class/hwmon/hwmon1/device/block/sda", "");
        let s = read_sensors(&fs);
        assert_eq!(
            (
                s.temperatures[0].chip.as_str(),
                s.temperatures[0].label.as_str()
            ),
            ("disk", "sda")
        );
    }

    #[test]
    fn temperatures_and_fans_are_read_with_their_labels() {
        let fs = FakeFs::new()
            .with("/sys/class/hwmon/hwmon0/name", "adt7475\n")
            .with("/sys/class/hwmon/hwmon0/temp1_input", "41500\n")
            .with("/sys/class/hwmon/hwmon0/temp1_label", "board\n")
            .with("/sys/class/hwmon/hwmon0/temp2_input", "38000\n")
            .with("/sys/class/hwmon/hwmon0/fan1_input", "2310\n")
            .with("/sys/class/hwmon/hwmon0/fan2_input", "0\n")
            .with("/sys/class/hwmon/hwmon0/fan2_label", "rear\n")
            .with("/sys/class/hwmon/hwmon1/temp1_input", "55000\n");
        let s = read_sensors(&fs);
        assert_eq!(s.temperatures.len(), 3);
        assert_eq!(
            (
                s.temperatures[0].chip.as_str(),
                s.temperatures[0].label.as_str()
            ),
            ("adt7475", "board")
        );
        assert!((s.temperatures[0].celsius - 41.5).abs() < 1e-9);
        assert_eq!(s.temperatures[1].label, "temp2");
        assert_eq!(
            s.temperatures[2].chip, "hwmon1",
            "a chip without a name is called by its directory"
        );
        assert_eq!(s.fans.len(), 2);
        assert_eq!((s.fans[0].label.as_str(), s.fans[0].rpm), ("fan1", 2310));
        assert_eq!((s.fans[1].label.as_str(), s.fans[1].rpm), ("rear", 0));
    }

    #[test]
    fn a_broken_sensor_is_left_out_instead_of_shown() {
        let fs = FakeFs::new()
            .with("/sys/class/hwmon/hwmon0/temp1_input", "-274000\n")
            .with("/sys/class/hwmon/hwmon0/temp2_input", "not a number\n")
            .with("/sys/class/hwmon/hwmon0/temp3_input", "200000\n")
            .with("/sys/class/hwmon/hwmon0/temp4_input", "36000\n");
        let s = read_sensors(&fs);
        assert_eq!(s.temperatures.len(), 1);
        assert_eq!(s.temperatures[0].label, "temp4");
    }

    #[test]
    fn thermal_zones_are_used_when_no_chip_has_a_temperature() {
        let fs = FakeFs::new()
            .with("/sys/class/thermal/thermal_zone0/temp", "47000\n")
            .with("/sys/class/thermal/thermal_zone0/type", "cpu-thermal\n")
            .with("/sys/class/thermal/cooling_device0/cur_state", "0\n");
        let s = read_sensors(&fs);
        assert_eq!(s.temperatures.len(), 1);
        assert_eq!(
            (
                s.temperatures[0].chip.as_str(),
                s.temperatures[0].label.as_str()
            ),
            ("thermal", "cpu-thermal")
        );
        assert!(
            read_sensors(&FakeFs::new()).temperatures.is_empty(),
            "nothing at all is fine"
        );
    }
}
