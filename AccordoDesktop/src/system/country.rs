// SPDX-License-Identifier: GPL-3.0-or-later
//! The country this computer is in, for the server's activity counts (the admin's "Activity"):
//! worked out here, from the system's time zone (Europe/Kyiv → UA) with the tz database's own
//! table — no network, no IP, no location. Only the two letters leave the computer
//! (X-Accordo-Country, accordo-core's client), and only while App settings → Privacy → "Count my
//! country" is on.

/// tzdata's zone.tab: country code, coordinates, zone (public domain; assets/tz/).
const ZONES: &str = include_str!("../../assets/tz/zone.tab");

/// Old names a system may still use, to the ones zone.tab lists.
const RENAMED: &[(&str, &str)] = &[
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Europe/Uzhgorod", "Europe/Kyiv"),
    ("Europe/Zaporozhye", "Europe/Kyiv"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Istanbul", "Europe/Istanbul"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("US/Eastern", "America/New_York"),
    ("US/Central", "America/Chicago"),
    ("US/Mountain", "America/Denver"),
    ("US/Pacific", "America/Los_Angeles"),
    ("GB", "Europe/London"),
];

/// This computer's country, from its time zone. None: a zone of no country (UTC) or unknown.
pub fn current() -> Option<String> {
    of(&iana_time_zone::get_timezone().ok()?)
}

/// The country of a time zone ("Europe/Kyiv" → "UA").
pub fn of(zone: &str) -> Option<String> {
    let zone = RENAMED.iter().find(|(old, _)| *old == zone).map_or(zone, |(_, new)| *new);
    ZONES.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let mut f = l.split('\t');
        let code = f.next()?;
        f.next()?; // coordinates
        (f.next()? == zone).then(|| code.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::of;

    #[test]
    fn zones_to_countries() {
        assert_eq!(of("Europe/Kyiv").as_deref(), Some("UA"));
        assert_eq!(of("Europe/Kiev").as_deref(), Some("UA"));
        assert_eq!(of("America/New_York").as_deref(), Some("US"));
        assert_eq!(of("Asia/Tokyo").as_deref(), Some("JP"));
        assert_eq!(of("Europe/Berlin").as_deref(), Some("DE"));
        assert_eq!(of("UTC"), None);
        assert_eq!(of("Etc/GMT+3"), None);
    }
}
