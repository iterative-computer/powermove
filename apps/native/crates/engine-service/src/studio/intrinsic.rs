//! Sparse evaluated channels overlay immutable source values on each rebuild.
use super::*;

pub(super) fn apply(
    object: &Value,
    index: Option<usize>,
    material: &mut Material,
    gpu: &mut GpuMaterial,
    emission_color: Vec3,
    emission_intensity: f32,
    basic: bool,
    bound: &maps::BoundMaps,
) {
    let indexed = index.map(|i| &object["sourceMaterialProperties"][i.to_string()]);
    let property = |key: &str| {
        indexed
            .and_then(|v| v.get(key))
            .or_else(|| object["materialProperties"].get(key))
            .map(val)
    };
    let number = |key: &str| property(key).and_then(Value::as_f64).map(|v| v as f32);
    if let Some(opacity) = number("opacity") {
        gpu.extra[2] = opacity / 100.;
    }
    // glTF Basic/unlit materials only expose opacity in the pinned runtime.
    if basic {
        return;
    }
    // Per-part look development (Properties ▸ Material ▸ Part, edit_3d
    // set_material_properties {materialIndex}): when no custom Color Map
    // override is bound on an opaque part, an explicit Color override replaces
    // the file's baked base-color texture so dark/black textures (e.g. Space
    // Black aluminum) don't multiply the chosen color back to black.
    if let Some(color) = property("color").and_then(Value::as_str).map(srgb_hex) {
        material.base = color;
        gpu.base[..3].copy_from_slice(&[color.x, color.y, color.z]);
        if !bound.color && gpu.policy[2] <= 0. {
            gpu.physical_maps[0].info[0] = -1.;
            gpu.maps[0] = -1.;
        }
    }
    if let Some(coat) = number("clearcoat") {
        material.coat = coat;
        gpu.spec[1] = coat;
    }
    if let Some(coat_roughness) = number("clearcoatRoughness") {
        material.coat_roughness = coat_roughness;
        gpu.spec[2] = coat_roughness.max(0.002);
    }
    if let Some(transmission) = number("transmission") {
        material.transmission = transmission;
        gpu.spec[3] = transmission;
    }
    if let Some(ior) = number("ior") {
        material.ior = ior;
        gpu.extra[0] = ior;
    }
    if let Some(film) = number("iridescence") {
        material.film_nm = film;
        gpu.layers[1] = film;
        // An imported part's own thin film follows the override too.
        gpu.imported[1][3] = if film > 0. { 1. } else { 0. };
        gpu.imported[3][3] = film;
        gpu.imported[4][0] = film;
    }
    if let Some(roughness) = number("roughness") {
        material.roughness = roughness;
        gpu.spec[0] = roughness.max(0.002);
        if !bound.roughness {
            gpu.physical_maps[2].info[0] = -1.;
            gpu.maps2[0] = -1.;
            if gpu.maps2[1] < 0. {
                gpu.maps[2] = -1.;
            }
        }
    }
    if let Some(metallic) = number("metallic") {
        material.metallic = metallic;
        gpu.base[3] = metallic;
        if !bound.metalness {
            gpu.physical_maps[3].info[0] = -1.;
            gpu.maps2[1] = -1.;
            if gpu.maps2[0] < 0. {
                gpu.maps[2] = -1.;
            }
        }
    }
    let color = property("emissionColor")
        .and_then(Value::as_str)
        .map(srgb_hex);
    let intensity = number("emissionIntensity");
    if color.is_some() || intensity.is_some() {
        material.emission =
            color.unwrap_or(emission_color) * intensity.unwrap_or(emission_intensity);
        gpu.emit[..3].copy_from_slice(&[
            material.emission.x,
            material.emission.y,
            material.emission.z,
        ]);
    }
    if let Some(response) = number("ambientResponse") {
        gpu.policy[0] = response / 100.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn zero_original_intensity_retains_color_for_independent_edits() {
        let original = Material::dielectric(Vec3::splat(1.), 0.4);
        for (properties, expected) in [
            (json!({"emissionIntensity":2}), [2., 0., 0.]),
            (json!({"emissionColor":"#00FF00"}), [0., 0., 0.]),
            (
                json!({"emissionColor":"#00FF00","emissionIntensity":2}),
                [0., 2., 0.],
            ),
        ] {
            let mut material = original;
            let mut gpu = material.gpu();
            apply(
                &json!({"materialProperties":properties}),
                None,
                &mut material,
                &mut gpu,
                v3(1., 0., 0.),
                0.,
                false,
                &maps::BoundMaps::default(),
            );
            assert_eq!(&gpu.emit[..3], &expected);
        }
    }
    #[test]
    fn basic_only_changes_opacity_and_indexed_values_win() {
        let mut material = Material::dielectric(Vec3::splat(1.), 0.4);
        let mut gpu = material.gpu();
        let before = gpu;
        apply(
            &json!({"materialProperties":{"opacity":60,"roughness":0.9,
            "metallic":1,"emissionColor":"#FF0000","emissionIntensity":10,
            "ambientResponse":0},"sourceMaterialProperties":{"1":{"opacity":25}}}),
            Some(1),
            &mut material,
            &mut gpu,
            Vec3::ZERO,
            0.,
            true,
            &maps::BoundMaps::default(),
        );
        assert_eq!(gpu.extra[2], 0.25);
        assert_eq!(gpu.base, before.base);
        assert_eq!(gpu.spec, before.spec);
        assert_eq!(gpu.emit, before.emit);
        assert_eq!(gpu.policy, before.policy);
    }
    #[test]
    fn color_override_detaches_imported_albedo_map_unless_custom_map_bound() {
        let mut material = Material::dielectric(Vec3::splat(1.), 0.4);
        let mut gpu = material.gpu();
        gpu.physical_maps[0].info[0] = 3.;
        gpu.maps[0] = 3.;
        gpu.physical_maps[2].info[0] = 4.;
        gpu.maps2[0] = 4.;
        gpu.physical_maps[3].info[0] = 5.;
        gpu.maps2[1] = 5.;

        // Without custom maps: explicit color/roughness/metallic detach imported maps.
        apply(
            &json!({"sourceMaterialProperties":{"0":{"color":"#FF3366","roughness":0.25,"metallic":0.8}}}),
            Some(0),
            &mut material,
            &mut gpu,
            Vec3::ZERO,
            0.,
            false,
            &maps::BoundMaps::default(),
        );
        assert_eq!(gpu.physical_maps[0].info[0], -1.);
        assert_eq!(gpu.maps[0], -1.);
        assert_eq!(gpu.physical_maps[2].info[0], -1.);
        assert_eq!(gpu.physical_maps[3].info[0], -1.);
        assert!(gpu.base[0] > 0.9 && gpu.base[1] < 0.1);

        // With custom color map bound: color override tints the custom map instead of detaching it.
        let mut gpu_custom = material.gpu();
        gpu_custom.physical_maps[0].info[0] = 7.;
        gpu_custom.maps[0] = 7.;
        apply(
            &json!({"sourceMaterialProperties":{"0":{"color":"#FF3366"}}}),
            Some(0),
            &mut material,
            &mut gpu_custom,
            Vec3::ZERO,
            0.,
            false,
            &maps::BoundMaps {
                color: true,
                ..Default::default()
            },
        );
        assert_eq!(gpu_custom.physical_maps[0].info[0], 7.);
        assert_eq!(gpu_custom.maps[0], 7.);
    }
}
