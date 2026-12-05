//! Map pins that never sit on top of each other.
//!
//! An app draws its places on SwiftUI's MapKit `Map` and asks Rust which
//! pins to draw for where the map now is ([`MapView`], reported when the
//! camera stops). Each place is projected onto the screen as Apple's Web
//! Mercator map draws it, and joins the first pin less than
//! [`PIN_SEPARATION_POINTS`] from it, or becomes a pin of its own. Grouping
//! therefore follows the zoom and the view's shape, latitude stretches near
//! the poles as the map shows it, and no grid line splits two overlapping
//! pins. On a rotated, tilted or 3D globe view the flat projection is an
//! approximation.
//!
//! Extracted from Soundscape's Radio Map and the VPN app's server map once
//! both had passed on an iPhone (docs/forge-map.md).

/// What part of the map is on screen once it stops moving: the centre, how
/// many degrees of longitude the view spans, and the view's size in points
/// (MapKit's `MapCameraUpdateContext.region` and the view's size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapView {
    pub center_latitude: f64,
    pub center_longitude: f64,
    pub longitude_delta: f64,
    pub width: f64,
    pub height: f64,
}

/// One pin: drawn where its first item is, holding every item grouped into
/// it, in the order given.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin<T> {
    pub latitude: f64,
    pub longitude: f64,
    pub items: Vec<T>,
}

/// How far apart, in points, two pins' centres must be to be drawn apart.
/// Pins up to 34 points across, so pins this far apart never overlap.
pub const PIN_SEPARATION_POINTS: f64 = 40.0;

/// Web Mercator latitudes stop here (as Apple's and every web map's do).
const MERCATOR_LIMIT: f64 = 85.051_128_78;

fn mercator_y(latitude: f64) -> f64 {
    let phi = latitude.clamp(-MERCATOR_LIMIT, MERCATOR_LIMIT).to_radians();
    (std::f64::consts::FRAC_PI_4 + phi / 2.0).tan().ln()
}

/// An item placed on screen: where it lands (points), where it is
/// (degrees), and the item.
type Placed<T> = ((f64, f64), (f64, f64), T);

/// Whether (`latitude`, `longitude`) is a real place: finite and in range.
pub fn usable(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
}

/// Where (`latitude`, `longitude`) falls on screen, in points from the
/// view's centre (x east, y south). Longitude wraps the short way round, so
/// places either side of the date line stay neighbours.
pub fn screen_point(view: &MapView, latitude: f64, longitude: f64) -> (f64, f64) {
    let delta = if view.longitude_delta.is_finite() && view.longitude_delta > 0.0 {
        view.longitude_delta.min(360.0)
    } else {
        360.0
    };
    // Points per radian, the same both ways: Mercator keeps shapes.
    let scale = view.width.max(1.0) / delta.to_radians();
    let across = (longitude - view.center_longitude + 180.0).rem_euclid(360.0) - 180.0;
    let x = across.to_radians() * scale;
    let y = (mercator_y(view.center_latitude) - mercator_y(latitude)) * scale;
    (x, y)
}

/// Groups `items` (most important first) into pins for the map in `view`.
/// `place` says where each item is (latitude, longitude), or `None` to leave
/// it off the map; impossible coordinates are left off too. Items on screen
/// are grouped before those off it (each keeping its order), so one off
/// screen never anchors, and so hides, the pin of one on screen. Each item
/// joins the first pin less than [`PIN_SEPARATION_POINTS`] from it on
/// screen, or becomes a pin of its own, drawn where it is.
pub fn group_pins<T>(
    view: &MapView,
    items: impl IntoIterator<Item = T>,
    place: impl Fn(&T) -> Option<(f64, f64)>,
) -> Vec<Pin<T>> {
    let (half_w, half_h) = (view.width.max(1.0) / 2.0, view.height.max(1.0) / 2.0);
    let mut placed: Vec<Placed<T>> = items
        .into_iter()
        .filter_map(|item| {
            let (latitude, longitude) = place(&item).filter(|&(la, lo)| usable(la, lo))?;
            Some((
                screen_point(view, latitude, longitude),
                (latitude, longitude),
                item,
            ))
        })
        .collect();
    // Stable: the order given is kept on each side.
    placed.sort_by_key(|((x, y), _, _)| x.abs() > half_w || y.abs() > half_h);
    let mut pins: Vec<((f64, f64), Pin<T>)> = Vec::new();
    for ((x, y), (latitude, longitude), item) in placed {
        match pins
            .iter_mut()
            .find(|((px, py), _)| (px - x).hypot(py - y) < PIN_SEPARATION_POINTS)
        {
            Some((_, pin)) => pin.items.push(item),
            None => pins.push((
                (x, y),
                Pin {
                    latitude,
                    longitude,
                    items: vec![item],
                },
            )),
        }
    }
    pins.into_iter().map(|(_, pin)| pin).collect()
}
