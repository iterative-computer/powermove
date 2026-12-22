//! The built-in blurs run their sample loops over the radius only
//! (`effects::loops`). The same source with one byte added is not the
//! compiled-in one, so its loops run as written: both must draw the same
//! bits at every radius.
use super::*;
use pm_protocol::definitions::DefinitionSnapshot;

fn bits(
    r: &mut Renderer,
    value: &Value,
    depth: u32,
    map: Option<&[DefinitionSnapshot]>,
) -> Vec<u32> {
    let mut value = value.clone();
    value["colorDepth"] = json!(depth);
    let doc = load(&value);
    if let Some(contributed) = map {
        // Only a document's own effects read a map layer.
        let refused = r.set_document_effects(&doc, contributed).unwrap();
        assert!(refused.is_empty(), "{refused:?}");
    }
    let precision = if depth == 32 {
        Precision::Float32
    } else {
        Precision::Float16
    };
    let request = RenderRequest::sized(Size::new(256, 256), precision);
    let frame = r
        .render(
            &doc,
            "Ptest-root",
            Ticks::ZERO,
            &request,
            &MapResolver::default(),
        )
        .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    r.read_rgba(&frame)
        .unwrap()
        .into_iter()
        .map(f32::to_bits)
        .collect()
}

/// What a document's compound blur draws with.
const SAVED_COMPOUND: &str = "pm.history.main.compoundBlur.1";

const CASES: [(&str, &str, &str); 6] = [
    ("pm.history.main.blur.1", "amount", "{}"),
    (
        "blur",
        "amount",
        r#"{"dimensions":0,"repeatEdgePixels":false}"#,
    ),
    (
        "blur",
        "amount",
        r#"{"dimensions":1,"repeatEdgePixels":true}"#,
    ),
    (
        "shadow",
        "softness",
        r#"{"distance":3,"angle":40,"opacity":80}"#,
    ),
    ("unsharpMask", "radius", r#"{"amount":120,"threshold":2}"#),
    ("compoundBlur", "maximumBlur", "{}"),
];

#[test]
fn built_in_blurs_draw_the_bits_of_their_loops_as_written() {
    let mut set = pm_render::effects::versions::builtin_snapshot();
    set.definitions.retain(|d| {
        CASES.iter().any(|(id, ..)| *id == d.id.as_str()) || d.id.as_str() == SAVED_COMPOUND
    });
    let mut shipped = Renderer::headless().unwrap();
    assert!(shipped.set_definitions(&set).unwrap().is_empty());
    for definition in &mut set.definitions {
        definition.glsl.as_mut().unwrap().source.push('\n');
    }
    let compound_as_written: Vec<_> = set
        .definitions
        .iter()
        .filter(|d| d.id.as_str() == SAVED_COMPOUND)
        .cloned()
        .collect();
    let mut as_written = Renderer::headless().unwrap();
    assert!(as_written.set_definitions(&set).unwrap().is_empty());
    // Every pixel different, with soft and hard edges in colour and alpha.
    let code = "void main(){vec2 p=gl_FragCoord.xy;float a=step(4.,p.x)*(.5+.5*sin(p.y*.37));\
        fragColor=vec4(fract(p.x*.173+p.y*.031),fract(p.y*.219),fract(p.x*p.y*.0117),1.)*a;}";
    let field = "void main(){float v=gl_FragCoord.x/32.;fragColor=vec4(v,v,v,1.);}";
    let radii = [
        0.1, 0.5, 2., 4.9, 5., 7.3, 11., 21.7, 33., 46.6, 46.8, 90., 400.,
    ];
    for (id, key, params) in CASES {
        let mut drawn = std::collections::BTreeSet::new();
        for radius in radii {
            for depth in [16, 32] {
                let mut params: Value = serde_json::from_str(params).unwrap();
                params[key] = json!(radius);
                let compound = id == "compoundBlur";
                let inputs = if compound {
                    json!({"map":{"layerId":"field","stage":"source"}})
                } else {
                    json!({})
                };
                let mut value = fixture(id, 1, params, inputs, Some(code));
                if compound {
                    let mut map = layer(
                        "field",
                        "shader",
                        json!({"w":32,"h":32,"code":field,"uniforms":{}}),
                        0.,
                        0.,
                        1.,
                    );
                    map["on"] = json!(false);
                    value["layers"].as_array_mut().unwrap().push(map);
                }
                let tight = bits(&mut shipped, &value, depth, compound.then_some(&[]));
                let written = bits(
                    &mut as_written,
                    &value,
                    depth,
                    compound.then_some(&compound_as_written),
                );
                assert!(
                    tight == written,
                    "{id} {key} {radius} depth {depth}: {} of {} values differ",
                    tight.iter().zip(&written).filter(|(a, b)| a != b).count(),
                    tight.len()
                );
                if depth == 16 {
                    drawn.insert(tight);
                }
            }
        }
        // The radii really drew different pictures.
        assert!(drawn.len() > 8, "{id}: {} pictures", drawn.len());
    }
}
