# ForgeMap: map pins that never overlap

ForgeMap groups the places an app shows on Apple's map so that no two pins sit on top of each other. The map itself
is SwiftUI's MapKit `Map`, in the app; ForgeMap decides which pins to draw for the part of the map on screen. It
was extracted from Soundscape's Radio Map when the VPN app's server map became its second user, after both had
passed on an iPhone (28 November 2026).

| App | What it pins | What it uses |
|---|---|---|
| Soundscape | Live radio stations (Discover > Live Radio > Radio Map), each with its logo | `group_pins` behind its `live_map_pins` export |
| VPN app (separate repo) | VPN server locations, each with its country's flag | `group_pins` behind its `group_pins` export |

## The Rust side: `crates/forge-map`

Plain Rust with no dependencies and no UniFFI: the app keeps its own records for what it pins and its own exported
function, and calls ForgeMap inside it.

```rust
let shown = forge_map::MapView { center_latitude, center_longitude, longitude_delta, width, height };
let pins = forge_map::group_pins(&shown, stations, |s| s.location.map(|at| (at.latitude, at.longitude)));
// Each pin: latitude, longitude (its first item's) and items (in the order given).
```

| Piece | What it does |
|---|---|
| `MapView` | What is on screen once the map stops moving: the centre, the longitude span in degrees, the view's size in points |
| `group_pins(view, items, place)` | Groups `items` (most important first) into `Pin`s. `place` gives each item's latitude and longitude, or `None` to leave it off; impossible coordinates are left off too |
| `screen_point(view, lat, lon)` | Where a place lands on screen in points from the centre, as Apple's Web Mercator map draws it. Longitude wraps the short way round |
| `PIN_SEPARATION_POINTS` | 40: pins up to 34 points across, so pins this far apart never overlap |

How it groups: each place is projected onto the screen, and joins the first pin less than 40 points from it, or
becomes a pin of its own, drawn where it is. Places on screen are grouped before those off it, so one off screen
never anchors (and so hides) a pin on screen. Grouping follows the zoom and the view's shape, latitude stretches
near the poles as the map shows it, and no grid line splits two overlapping pins. On a rotated, tilted or 3D globe
view the flat projection is an approximation.

## The Swift side

Each app draws its own pin (a logo, a flag) with `Annotation`, a group's count, and a list for a pin with several
places. Report the view after the camera stops and when the view's size changes, then ask Rust again:

```swift
.onMapCameraChange(frequency: .onEnd) { context in
    shown.centerLatitude = context.region.center.latitude
    shown.centerLongitude = context.region.center.longitude
    shown.longitudeDelta = context.region.span.longitudeDelta
    regroup()
}
.onGeometryChange(for: CGSize.self) { $0.size } action: { size in
    shown.width = size.width
    shown.height = size.height
    regroup()
}
```

Hide MapKit's own titles on a custom pin (`.annotationTitles(.hidden)` on the `Annotation`), and give every pin an
accessibility identifier and a label that says how many places it holds.

The parity check's `map-pins` rule ([app-parity.md](app-parity.md)) fails an app that draws `Annotation` pins
without `group_pins`, or that has its own map projection.
