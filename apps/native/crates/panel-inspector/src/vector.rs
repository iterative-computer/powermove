//! Presentation shared by vector inspectors and their model tests.

use pm_model::schema::{Channel, ChannelValue, Keyframe, PathGeometry, PathPoint};

/// Path keys are stored in layer seconds and the inspector seeks in composition
/// seconds. A key selection wins when the playhead is outside its outgoing pair.
pub struct PathKeys<'a> {
    pub keys: Vec<&'a Keyframe>,
    pub current: Option<usize>,
    pub previous: Option<f64>,
    pub next: Option<f64>,
    pub morph: Option<(&'a Keyframe, &'a Keyframe)>,
}

pub fn path_keys<'a>(
    channel: &'a Channel,
    time: f64,
    layer_start: f64,
    selected: impl Fn(&str) -> bool,
) -> PathKeys<'a> {
    let mut keys: Vec<_> = channel
        .kf
        .iter()
        .flatten()
        .filter(|key| key.t.is_some())
        .collect();
    keys.sort_by(|a, b| a.t.unwrap().total_cmp(&b.t.unwrap()));
    let time_of = |key: &Keyframe| key.t.unwrap() + layer_start;
    const EPS: f64 = 1e-5;
    let current = keys
        .iter()
        .position(|key| (time_of(key) - time).abs() <= EPS);
    let previous = keys
        .iter()
        .rev()
        .find(|key| time_of(key) < time - EPS)
        .map(|key| time_of(key));
    let next = keys
        .iter()
        .find(|key| time_of(key) > time + EPS)
        .map(|key| time_of(key));
    let is_selected = |key: &Keyframe| {
        key.i
            .as_ref()
            .and_then(|id| id.as_str())
            .is_some_and(&selected)
    };
    let is_morph = |pair: &[&Keyframe]| {
        let [from, to] = pair else { return false };
        let (Some(ChannelValue::Path(a)), Some(ChannelValue::Path(b))) = (&from.v, &to.v)
        else {
            return false;
        };
        from.t != to.t && (from.morph.is_some() || a.differs_as_morph_target(b))
    };
    let pairs = || keys.windows(2).filter(|pair| is_morph(pair));
    let morph = pairs()
        .find(|pair| is_selected(pair[0]) && is_selected(pair[1]))
        .or_else(|| pairs().find(|pair| is_selected(pair[0])))
        .or_else(|| pairs().find(|pair| is_selected(pair[1])))
        .map(|pair| (pair[0], pair[1]));
    PathKeys {
        keys,
        current,
        previous,
        next,
        morph,
    }
}

pub fn points(geometry: &PathGeometry) -> impl Iterator<Item = (usize, &PathPoint)> {
    geometry
        .contours
        .iter()
        .flatten()
        .enumerate()
        .flat_map(|(index, contour)| {
            contour
                .points
                .iter()
                .flatten()
                .map(move |point| (index, point))
        })
}

pub fn mixed<T: PartialEq>(values: impl IntoIterator<Item = T>) -> Option<(T, bool)> {
    let mut values = values.into_iter();
    let first = values.next()?;
    let mixed = values.any(|value| value != first);
    Some((first, mixed))
}

pub fn composition_point(matrix: [f64; 6], [x, y]: [f64; 2]) -> [f64; 2] {
    let [a, b, c, d, tx, ty] = matrix;
    [a * x + c * y + tx, b * x + d * y + ty]
}

pub fn path_point(matrix: [f64; 6], [x, y]: [f64; 2]) -> Option<[f64; 2]> {
    let [a, b, c, d, tx, ty] = matrix;
    let determinant = a * d - b * c;
    (determinant.is_finite() && determinant.abs() > 1e-12).then(|| {
        [
            (d * (x - tx) - c * (y - ty)) / determinant,
            (a * (y - ty) - b * (x - tx)) / determinant,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_model::{json::parse, schema::Codec};

    #[test]
    fn point_motion_does_not_open_morph_controls() {
        let input = r#"{"v":{"contours":[]},"kf":[
            {"i":"a","t":0,"v":{"contours":[{"points":[{"id":"p","x":1}]}]}},
            {"i":"b","t":1,"v":{"contours":[{"points":[{"id":"p","x":2}]}]}}
        ]}"#;
        let track = Channel::decode(parse(input).unwrap()).unwrap();
        assert!(path_keys(&track, 0., 0., |id| id == "a").morph.is_none());
        let explicit = input.replace(r#""i":"a""#, r#""i":"a","morph":{"startPoint":0}"#);
        let track = Channel::decode(parse(&explicit).unwrap()).unwrap();
        assert!(path_keys(&track, 0., 0., |id| id == "a").morph.is_some());
    }

    #[test]
    fn key_navigation_uses_layer_time_and_a_selected_morph_pair() {
        let channel = Channel::decode(
            parse(
                r#"{"v":{"contours":[]},"kf":[
          {"i":"end","t":3,"v":{"contours":[{"closed":true,"points":[]}]}},
          {"i":"start","t":1,"v":{"contours":[]}},
          {"i":"same","t":2,"v":{"contours":[]}}
        ]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let view = path_keys(&channel, 6., 4., |id| id == "end");
        assert_eq!(view.current, Some(1));
        assert_eq!(view.previous, Some(5.));
        assert_eq!(view.next, Some(7.));
        let (from, to) = view.morph.unwrap();
        assert_eq!((from.t, to.t), (Some(2.), Some(3.)));
        assert!(
            path_keys(&channel, 5., 4., |id| id == "start")
                .morph
                .is_none()
        );
    }

    #[test]
    fn point_axes_round_trip_through_rotation_and_mixed_values_are_preserved() {
        let matrix = [0., 2., -3., 0., 100., 200.];
        let original = [3., 7.];
        let [x, y] = composition_point(matrix, original);
        assert_eq!(path_point(matrix, [x, y]), Some(original));
        assert_eq!(path_point(matrix, [x + 6., y]), Some([3., 5.]));
        assert!(path_point([0.; 6], [0.; 2]).is_none());
        assert_eq!(mixed([1, 1]), Some((1, false)));
        assert_eq!(mixed([1, 2]), Some((1, true)));
        assert_eq!(mixed::<u8>([]), None);
    }
}
