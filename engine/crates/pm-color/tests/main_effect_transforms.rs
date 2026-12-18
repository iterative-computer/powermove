use pm_color::effect_transforms::*;
fn profile(v: u64) -> Profile {
    match v {
        0 => Profile::Srgb,
        1 => Profile::DisplayP3,
        2 => Profile::Rec2020Gamma24,
        _ => panic!("unknown profile"),
    }
}
#[test]
fn profiles_and_transfers_match_values_executed_from_main() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../pm-fx-defs/tests/main-values.json")).unwrap();
    let mut worst: f64 = 0.;
    for row in fixture["profiles"].as_array().unwrap() {
        let a = &row["args"];
        let rgb = std::array::from_fn(|i| a[0][i].as_f64().unwrap());
        let actual = convert_profile(
            rgb,
            profile(a[1].as_u64().unwrap()),
            profile(a[2].as_u64().unwrap()),
            a[3].as_bool().unwrap(),
            a[4].as_bool().unwrap(),
        );
        for (i, value) in actual.iter().enumerate() {
            let error = (*value - row["value"][i].as_f64().unwrap()).abs();
            worst = worst.max(error);
            assert!(error <= 1e-12, "{a}: {error}");
        }
    }
    for row in fixture["transfers"].as_array().unwrap() {
        let a = &row["args"];
        let value = a[0].as_f64().unwrap();
        let p = profile(a[1].as_u64().unwrap());
        for (key, actual) in [
            ("encode", encode_transfer(value, p)),
            ("decode", decode_transfer(value, p)),
        ] {
            let error = (actual - row[key].as_f64().unwrap()).abs();
            worst = worst.max(error);
            assert!(error <= 1e-12, "{key} {a}: {error}");
        }
    }
    eprintln!(
        "main f64 transform oracle: 216 profiles + 60 transfer results; maximum absolute error {worst:e}"
    );
}
#[test]
fn clipping_is_explicit_amount_is_bounded_and_zero_alpha_light_survives() {
    let original = [-0.25, 2., 8., 0.5];
    let transform = ProfileTransform {
        input: Profile::Srgb,
        output: Profile::Srgb,
        linear_input: false,
        linear_output: false,
        clip: false,
        amount: 100.,
    };
    assert_eq!(transform.pixel(original), original);
    assert_eq!(
        ProfileTransform {
            clip: true,
            ..transform
        }
        .pixel(original),
        [0., 0.5, 0.5, 0.5]
    );
    assert_eq!(
        ProfileTransform {
            clip: true,
            amount: 0.,
            ..transform
        }
        .pixel(original),
        original
    );
    for alpha in [0., -1.] {
        let original = [1., -2., 8., alpha];
        assert_eq!(
            ProfileTransform {
                output: Profile::DisplayP3,
                clip: true,
                ..transform
            }
            .pixel(original),
            original
        );
    }
}
