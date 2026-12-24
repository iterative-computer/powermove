//! The built-in blurs loop over the most samples they could ever take and
//! `continue` past those outside the current radius. A skipped step still
//! runs the counter and the compiler's own loop guard on every pixel, which
//! was close to half the cost of a large blur. [`tight`] starts and ends the
//! loop at the radius instead: the same samples, in the same order, so the
//! same bits (`tests/effect_loops.rs`).
//!
//! Only compiled-in sources come here. Each clamps its count to the loop's
//! limit just above the loop, which the test below checks.

use std::borrow::Cow;

/// The loop as written, the loop as run, and the clamp that makes them equal.
const LOOPS: [(&str, &str, &str); 5] = [
    (
        "for (int i = -28; i <= 28; i++) {\n        if (i < -N || i > N) continue;",
        "for (int i = -N; i <= N; i++) {\n",
        "int N = int(clamp(r*.6, 3., 28.));",
    ),
    (
        "for(int i=-32;i<=32;i++) {\n    if(abs(i)>taps) continue;",
        "for(int i=-taps;i<=taps;i++) {\n",
        "int taps=int(clamp(ceil(3.*sigma/stride),1.,32.));",
    ),
    (
        "for(int i=-32;i<=32;i++) {\n    if(abs(i)>taps)continue;",
        "for(int i=-taps;i<=taps;i++) {\n",
        "int taps=int(clamp(ceil(3.*sigma/stride),1.,32.));",
    ),
    (
        "for(int y=-8;y<=8;y++){\n   if(abs(y)>taps)continue;",
        "for(int y=-taps;y<=taps;y++){\n",
        "int taps=int(clamp(ceil(3.*sigma/stride),1.,8.));",
    ),
    (
        "for(int x=-8;x<=8;x++){\n    if(abs(x)>taps)continue;",
        "for(int x=-taps;x<=taps;x++){\n",
        "int taps=int(clamp(ceil(3.*sigma/stride),1.,8.));",
    ),
];

/// A compiled-in source with its sample loops run only over the radius.
pub(super) fn tight(source: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(source);
    for (written, run, _) in LOOPS {
        if out.contains(written) {
            out = Cow::Owned(out.replace(written, run));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_that_skips_samples_is_covered_and_clamps_its_count() {
        let mut found = Vec::new();
        for shader in &pm_fx_defs::catalog::main_effects().shaders {
            let source = tight(&shader.source);
            assert!(
                !source.contains("continue;"),
                "{} {} still skips samples",
                shader.id,
                shader.version
            );
            assert_eq!(
                source.lines().count(),
                shader.source.lines().count(),
                "{} {}: a compile error must name the line as written",
                shader.id,
                shader.version
            );
            for (written, _, clamp) in LOOPS {
                if shader.source.contains(written) {
                    assert!(
                        shader.source.contains(clamp),
                        "{} {}",
                        shader.id,
                        shader.version
                    );
                    found.push((shader.id.as_str(), shader.version));
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        assert_eq!(
            found,
            [
                ("blur", 1),
                ("blur", 2),
                ("compoundBlur", 1),
                ("shadow", 2),
                ("unsharpMask", 1)
            ]
        );
    }
}
