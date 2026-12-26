//! The vendored naga's change (`third_party/naga/POWERMOVE.md`): a ray query that
//! only wants the nearest opaque triangle is one intersector call on Metal, and
//! any other query stays a query.
#![cfg(feature = "glsl")]

use naga::back::msl;

fn metal(body: &str, checks: bool) -> String {
    let source = format!(
        "enable wgpu_ray_query;
@group(0) @binding(0) var tlas: acceleration_structure;
@group(0) @binding(1) var<storage, read_write> out: array<f32>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3u) {{
  let any = id.x > 3u;
  var rq: ray_query;
  {body}
}}"
    );
    let module = naga::front::wgsl::parse_str(&source).expect("the shader parses");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("the shader is valid");
    let options = msl::Options {
        lang_version: (3, 2),
        fake_missing_bindings: true,
        ray_query_initialization_tracking: checks,
        ..Default::default()
    };
    msl::write_string(&module, &info, &options, &Default::default())
        .expect("the shader translates")
        .0
}

fn is_direct(body: &str, checks: bool) -> bool {
    let source = metal(body, checks);
    let (direct, query) = (source.contains("nearest.intersect("), source.contains("intersection_query<"));
    assert!(direct != query, "one way or the other:\n{source}");
    direct
}

const ASK: &str = "rayQueryInitialize(&rq, tlas, RayDesc(FLAGS, 3u, 0.0, 9.0, vec3f(0.0), vec3f(0.0, 0.0, 1.0)));";
const READ: &str = "let x = rayQueryGetCommittedIntersection(&rq); out[id.x] = x.t + f32(x.primitive_index) + x.barycentrics.x;";

fn ask(flags: &str) -> String {
    ASK.replace("FLAGS", flags)
}

#[test]
fn the_nearest_opaque_triangle_is_asked_for_directly() {
    for flags in [
        "RAY_FLAG_FORCE_OPAQUE",
        "RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_TERMINATE_ON_FIRST_HIT",
        "RAY_FLAG_FORCE_OPAQUE | select(0u, RAY_FLAG_TERMINATE_ON_FIRST_HIT, any)",
    ] {
        assert!(is_direct(&format!("{} rayQueryProceed(&rq); {READ}", ask(flags)), false), "{flags}");
    }
}

#[test]
fn any_other_query_stays_a_query() {
    let opaque = ask("RAY_FLAG_FORCE_OPAQUE");
    // A shader with its checks on.
    assert!(!is_direct(&format!("{opaque} rayQueryProceed(&rq); {READ}"), true));
    // Triangles that may not be opaque, or are left out.
    for flags in ["0u", "id.x", "RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_OPAQUE", "RAY_FLAG_FORCE_OPAQUE | id.x"] {
        assert!(!is_direct(&format!("{} rayQueryProceed(&rq); {READ}", ask(flags)), false), "{flags}");
    }
    // One of two rays of the same query.
    assert!(!is_direct(&format!("{opaque} rayQueryProceed(&rq); if (any) {{ {} rayQueryProceed(&rq); }} {READ}", ask("0u")), false));
    // Candidates.
    assert!(!is_direct(&format!("{opaque} while (rayQueryProceed(&rq)) {{ rayQueryConfirmIntersection(&rq); }} {READ}"), false));
    assert!(!is_direct(&format!("{opaque} rayQueryProceed(&rq); out[0] = rayQueryGetCandidateIntersection(&rq).t;"), false));
    // An answer the intersector does not give, or one that goes elsewhere whole.
    assert!(!is_direct(&format!("{opaque} rayQueryProceed(&rq); out[0] = rayQueryGetCommittedIntersection(&rq).object_to_world[0].x;"), false));
    assert!(!is_direct(&format!("{opaque} rayQueryProceed(&rq); var x = rayQueryGetCommittedIntersection(&rq); out[0] = x.t;"), false));
}
