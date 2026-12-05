//! ForgeMap grouping: by where pins land on screen, at any zoom, latitude
//! and view shape, with no two pins close enough to overlap.

use forge_map::{group_pins, screen_point, MapView, Pin, PIN_SEPARATION_POINTS};

/// A 400 by 800 point view centred on `centre`, `longitude_delta` degrees across.
fn view(centre: (f64, f64), longitude_delta: f64) -> MapView {
    MapView {
        center_latitude: centre.0,
        center_longitude: centre.1,
        longitude_delta,
        width: 400.0,
        height: 800.0,
    }
}

/// Items named p0, p1, … at `places` (none for a place left off the map).
fn pins_for(shown: MapView, places: &[Option<(f64, f64)>]) -> Vec<Pin<String>> {
    let items: Vec<(String, Option<(f64, f64)>)> = places
        .iter()
        .enumerate()
        .map(|(i, &at)| (format!("p{i}"), at))
        .collect();
    group_pins(&shown, items, |(_, at)| *at)
        .into_iter()
        .map(|pin| Pin {
            latitude: pin.latitude,
            longitude: pin.longitude,
            items: pin.items.into_iter().map(|(name, _)| name).collect(),
        })
        .collect()
}

fn sizes(pins: &[Pin<String>]) -> Vec<usize> {
    pins.iter().map(|p| p.items.len()).collect()
}

#[test]
fn pins_that_would_overlap_share_one_whichever_side_of_a_line_they_fall() {
    // Either side of 1 degree (a grid line for any whole-degree grid): one pin.
    let pins = pins_for(
        view((1.0, 0.1), 1.0),
        &[Some((0.999_999, 0.1)), Some((1.000_001, 0.1))],
    );
    assert_eq!(sizes(&pins), vec![2]);
    // Drawn at, and led by, the first item.
    assert_eq!(pins[0].items[0], "p0");
    assert_eq!(pins[0].latitude, 0.999_999);
}

#[test]
fn places_far_apart_on_screen_keep_their_own_pins() {
    // A degree is 400 points across here, so half a degree is 200.
    let pins = pins_for(
        view((1.0, 0.0), 1.0),
        &[Some((1.0, 0.0)), Some((1.5, 0.0)), Some((1.0, 0.5))],
    );
    assert_eq!(sizes(&pins), vec![1, 1, 1]);
}

#[test]
fn grouping_follows_the_zoom() {
    let pair = [Some((40.0, 10.0)), Some((40.0, 10.5))];
    // Close in, half a degree is 200 points: apart.
    assert_eq!(sizes(&pins_for(view((40.0, 10.0), 1.0), &pair)), vec![1, 1]);
    // Zoomed out ten times, it is 20 points: together.
    assert_eq!(sizes(&pins_for(view((40.0, 10.0), 10.0), &pair)), vec![2]);
}

#[test]
fn near_the_poles_latitude_stretches_as_the_map_draws_it() {
    // 0.09 degrees of latitude is 36 points at the equator (grouped) but
    // about 105 points at 70 degrees north, where Mercator stretches it.
    let at = |lat: f64| [Some((lat, 5.0)), Some((lat + 0.09, 5.0))];
    assert_eq!(sizes(&pins_for(view((0.0, 5.0), 1.0), &at(0.0))), vec![2]);
    assert_eq!(
        sizes(&pins_for(view((70.0, 5.0), 1.0), &at(70.0))),
        vec![1, 1]
    );
}

#[test]
fn spacing_is_the_same_across_and_down_whatever_the_view_shape() {
    for height in [300.0, 800.0, 2000.0] {
        let shape = MapView {
            height,
            ..view((0.0, 0.0), 2.0)
        };
        let east = screen_point(&shape, 0.0, 0.1);
        let north = screen_point(&shape, 0.1, 0.0);
        assert!((east.0 - (-north.1)).abs() < 0.01, "{east:?} {north:?}");
        assert_eq!(east.1, 0.0);
    }
}

#[test]
fn places_either_side_of_the_date_line_are_neighbours() {
    let pins = pins_for(
        view((-17.0, 180.0), 1.0),
        &[Some((-17.0, 179.99)), Some((-17.0, -179.99))],
    );
    assert_eq!(sizes(&pins), vec![2]);
}

#[test]
fn a_place_off_screen_never_anchors_a_pin_on_screen() {
    // The view spans -0.5 to 0.5 degrees across; p0 is just off its left
    // edge, p1 just inside, 36 points apart: p1 leads the pin and is drawn.
    let pins = pins_for(
        view((0.0, 0.0), 1.0),
        &[Some((0.0, -0.55)), Some((0.0, -0.46))],
    );
    assert_eq!(sizes(&pins), vec![2]);
    assert_eq!(pins[0].items, ["p1", "p0"]);
    assert_eq!(pins[0].longitude, -0.46);
}

#[test]
fn places_without_a_location_or_with_impossible_ones_are_left_out() {
    let pins = pins_for(
        view((0.0, 0.0), 360.0),
        &[
            None,
            Some((f64::NAN, 0.0)),
            Some((91.0, 0.0)),
            Some((0.0, 181.0)),
        ],
    );
    assert!(pins.is_empty());
}

#[test]
fn a_view_with_no_span_or_size_still_groups() {
    let shown = MapView {
        center_latitude: 0.0,
        center_longitude: 0.0,
        longitude_delta: f64::NAN,
        width: 0.0,
        height: 0.0,
    };
    let pins = pins_for(shown, &[Some((10.0, 10.0)), Some((-10.0, -10.0))]);
    assert_eq!(sizes(&pins).iter().sum::<usize>(), 2);
}

#[test]
fn no_two_pins_are_drawn_close_enough_to_overlap() {
    // A dense, uneven scatter, at a few zooms.
    let places: Vec<Option<(f64, f64)>> = (0..300)
        .map(|i| {
            let i = i as f64;
            Some((
                51.0 + (i * 0.731).sin() * 2.0,
                -0.1 + (i * 1.37).cos() * 3.0,
            ))
        })
        .chain([None])
        .collect();
    for delta in [0.5, 4.0, 40.0] {
        let shown = view((51.0, -0.1), delta);
        let pins = pins_for(shown, &places);
        assert_eq!(sizes(&pins).iter().sum::<usize>(), 300);
        let at: Vec<(f64, f64)> = pins
            .iter()
            .map(|p| screen_point(&shown, p.latitude, p.longitude))
            .collect();
        for (i, a) in at.iter().enumerate() {
            for b in &at[i + 1..] {
                assert!((a.0 - b.0).hypot(a.1 - b.1) >= PIN_SEPARATION_POINTS);
            }
        }
    }
}
