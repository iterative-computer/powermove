//! The vendored naga's change for Vulkan (`third_party/naga/POWERMOVE.md`):
//! `!(a > b)` is the one comparison that is its opposite, for a NaN too, and
//! never a comparison with `OpLogicalNot` after it. Needs no card; what a card's
//! driver makes of it is tried by pm-gpu's test of the same name.
use naga::{back::spv, front::wgsl, valid};
use rspirv::spirv::Op;

/// The comparisons and nots of a shader that asks `test` again in its branch.
fn written(test: &str) -> Vec<Op> {
    let source = format!(
        "@group(0) @binding(0) var<storage, read_write> at: array<vec2f>;
@compute @workgroup_size(1) fn main() {{
  let a = at[0].x; let b = at[0].y;
  if ({test}) {{ if (!({test})) {{ at[1].x = a; }} else {{ at[1].x = b; }} }}
}}"
    );
    let module = wgsl::parse_str(&source).expect("the shader parses");
    let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::all())
        .validate(&module)
        .expect("the shader is valid");
    let words = spv::write_vec(&module, &info, &spv::Options::default(), None).expect("the shader translates");
    rspirv::dr::load_words(words)
        .expect("the program loads")
        .all_inst_iter()
        .map(|i| i.class.opcode)
        .filter(|op| {
            let name = format!("{op:?}");
            name.starts_with("FOrd") || name.starts_with("FUnord") || *op == Op::LogicalNot
        })
        .collect()
}

#[test]
fn a_negated_comparison_is_its_opposite_for_a_nan_too() {
    for (test, plain, negated) in [
        ("a > b", Op::FOrdGreaterThan, Op::FUnordLessThanEqual),
        ("a >= b", Op::FOrdGreaterThanEqual, Op::FUnordLessThan),
        ("a < b", Op::FOrdLessThan, Op::FUnordGreaterThanEqual),
        ("a <= b", Op::FOrdLessThanEqual, Op::FUnordGreaterThan),
        ("a == b", Op::FOrdEqual, Op::FUnordNotEqual),
        ("a != b", Op::FUnordNotEqual, Op::FOrdEqual),
    ] {
        let mut ops = written(test);
        // The comparison itself is written again, and nothing reads it.
        ops.dedup();
        assert_eq!(ops, [plain, negated], "{test}");
    }
}
