//! `noise::of`: noise that decides a place is told from noise that is only
//! drawn, whatever it is called.

use pm_glsl::noise::{Noise, of};

fn noise(body: &str) -> Noise {
    let source = format!(
        "#version 300 es
precision highp float;
in vec2 v_uv; in vec2 v_st; in vec2 v_px;
uniform sampler2D u_tex; uniform sampler2D u_map;
uniform float u_time; uniform float u_amount;
out vec4 o;
float speckle(vec2 p){{ return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }}
float cloud(vec2 p){{
  vec2 i = floor(p), f = fract(p);
  float a = mix(speckle(i), speckle(i + vec2(1., 0.)), f.x);
  float b = mix(speckle(i + vec2(0., 1.)), speckle(i + 1.), f.x);
  return mix(a, b, f.y);
}}
{body}"
    );
    let prepared = pm_glsl::pipeline::prepare_trusted_in_process(&source, 0).unwrap();
    of(&prepared.finish_trusted_in_process().unwrap().fragment.module)
}

fn bends(body: &str) -> bool {
    noise(body).bends
}

#[test]
fn noise_that_moves_the_picture_bends_it() {
    for body in [
        "void main(){ o = texture(u_tex, v_st + (speckle(v_px) - .5) * .02); }",
        "void main(){ o = texture(u_tex, v_st + vec2(cloud(v_uv * 8.), 0.) * u_amount); }",
        // Over a variable, a loop, and a branch.
        "void main(){ vec2 p = v_st; for(int i = 0; i < 4; i++){ p.x += cloud(p * 4.) * .01; } o = texture(u_tex, p); }",
        "void main(){ vec2 p = v_st; if(speckle(floor(v_uv * 9.)) > .7) p.x += .1; o = texture(u_tex, p); }",
        "void main(){ vec2 p = speckle(v_uv) > .5 ? v_st : v_uv; o = texture(u_tex, p); }",
        // Handed back through an argument.
        "void push(inout vec2 p){ p += speckle(p); }
         void main(){ vec2 p = v_st; push(p); o = texture(u_tex, p); }",
        // Through a variable of the program's own.
        "vec2 at; void push(){ at.y += speckle(at); }
         void main(){ at = v_st; push(); o = texture(u_tex, at); }",
        // The fraction written out, and by `mod`.
        "void main(){ float n = sin(v_uv.x * 91.) * 47453.; n = n - floor(n); o = texture(u_tex, v_st + n); }",
        "void main(){ float n = mod(sin(v_uv.x) * 9999., 1.); o = texture(u_tex, v_st + n); }",
        // Out of a table.
        "void main(){ float at[3]; at[0] = .1; at[1] = .2; at[2] = .3; o = texture(u_tex, v_st + at[int(speckle(v_uv) * 3.)]); }",
        // Clouds over the picture.
        "void main(){ o = texture(u_tex, v_st) * cloud(v_uv * 8.); }",
        // Their place winds.
        "void main(){ vec2 p = mat2(cos(u_time), sin(u_time), -sin(u_time), cos(u_time)) * v_uv; o = vec4(cloud(p * 8.)); }",
        // How far it blurs.
        "void main(){ o = textureLod(u_tex, v_st, speckle(v_uv) * 4.); }",
        // Which of two places, chosen by a branch, around a helper too.
        "void main(){ if(speckle(floor(v_uv * 9.)) > .7) o = texture(u_tex, v_st + .1); else o = texture(u_tex, v_st); }",
        "void main(){ o = speckle(floor(v_uv * 9.)) > .7 ? texture(u_tex, v_st + .1) : texture(u_tex, v_st); }",
        "vec4 at(vec2 p){ return texture(u_tex, p); }
         vec4 far(){ return at(v_st + .1); }
         void main(){ o = at(v_st); if(speckle(floor(v_uv * 9.)) > .7) o = far(); }",
        // By leaving early, a function or a loop.
        "void main(){ vec4 c = texture(u_tex, v_st); if(speckle(floor(v_uv * 9.)) > .7){ o = c; return; } o = texture(u_tex, v_st + .1); }",
        "void main(){ for(int i = 0; i < 4; i++){ if(speckle(floor(v_uv * 9.)) > float(i) * .2) break; o = texture(u_tex, v_st + float(i) * .1); } }",
        // The size nobody says.
        "void main(){ float n = fract(sin(v_uv.x) * u_amount); o = texture(u_tex, v_st + n); }",
    ] {
        assert!(bends(body), "{body}");
    }
}

#[test]
fn grain_and_waves_do_not() {
    for body in [
        "void main(){ vec4 c = texture(u_tex, v_st); c.rgb += (speckle(v_px) - .5) * .1; o = c; }",
        // The variable is used for something else afterwards.
        "void main(){ vec2 p = v_st; o = texture(u_tex, p); p = vec2(speckle(p)); o += p.x; }",
        // One helper, called for both.
        "float half_of(float x){ return x * .5; }
         void main(){ o = texture(u_tex, v_st * half_of(2.)); o += half_of(speckle(v_uv)); }",
        // Some of the grain.
        "void main(){ vec4 c = texture(u_tex, v_st); o = mix(c, c + speckle(v_px), u_amount); }",
        // Colors chosen by a dithered place in a ramp.
        "void main(){ float t = v_uv.x + speckle(v_px) * .004; vec4 a = t > .5 ? vec4(1.) : vec4(0.); vec4 b = t > .5 ? vec4(.5) : vec4(.2); o = mix(a, b, t); }",
        // Clouds too faint to see.
        "void main(){ o = mix(vec4(0.), vec4(1.), v_uv.y) + (cloud(v_uv * 600.) - .5) * .012; }",
        // Grain in one branch, a picture after it.
        "void main(){ if(u_amount > 0.) o = vec4(speckle(v_px)); o += texture(u_tex, v_st); }",
        // At an angle, left early where nothing is, with a dither.
        "void main(){ vec4 c = texture(u_tex, v_st); if(c.a < .001){ o = c; return; }
          float a = radians(u_amount); float t = dot(v_uv - .5, vec2(cos(a), -sin(a))) / u_time; t = abs(mod(t, 2.) - 1.);
          o = texture(u_map, vec2(t)) + (speckle(v_px) - .5) * .004; }",
        // Which letter it draws.
        "const int font[4] = int[](1, 7, 9, 12);
         void main(){ int n = int(speckle(floor(v_px / 8.)) * 4.); o = texture(u_tex, v_st) + vec4(float((font[n] >> int(v_px.x)) & 1)); }",
        // A table read in turn.
        "void main(){ float at[3]; at[0] = .1; at[1] = .2; at[2] = .3; for(int i = 0; i < 3; i++) o += texture(u_tex, v_st * at[i]); o += speckle(v_uv); }",
        // A wave, also one that wraps around.
        "void main(){ o = texture(u_tex, v_st + sin(v_uv.y * 40. + u_time) * .02); }",
        "void main(){ o = texture(u_tex, fract(v_st + sin(v_uv.y * 40.) * .1)); }",
        // Stripes at an angle, as long and as wide as they are set to.
        "void main(){ float t = dot(v_uv - .5, vec2(cos(u_time), -sin(u_time))) / u_amount; o = texture(u_tex, vec2(mod(t * 20., 2.))); }",
    ] {
        assert!(!bends(body), "{body}");
    }
}

#[test]
fn it_says_what_is_drawn_and_what_follows_a_picture() {
    let grain = noise("void main(){ o = texture(u_tex, v_st) + speckle(v_px); }");
    assert_eq!((grain.draws, grain.follows), (true, false));
    let moved = noise("void main(){ o = texture(u_tex, v_st + texture(u_map, v_st).xy); }");
    assert_eq!((moved.bends, moved.draws, moved.follows), (false, false, true));
    let chosen = noise("void main(){ if(texture(u_map, v_st).x > .5) o = texture(u_tex, v_st + .1); }");
    assert_eq!((chosen.bends, chosen.draws, chosen.follows), (false, false, true));
}

/// A dither against bands is nothing anyone sees, in a shader's own picture
/// too; a pattern is.
#[test]
fn faint_noise_is_not_drawn() {
    let draws = |body: &str| noise(body).draws;
    assert!(!draws("void main(){ o = vec4(clamp(v_uv.xyx + speckle(v_px) * u_amount / 255., 0., 1.), 1.); }"));
    assert!(!draws("void main(){ float n = u_amount / 255.; o = v_uv.xyxy + (speckle(v_px) - .5) * n; }"));
    assert!(!draws("void main(){ float t = clamp(v_uv.x + (speckle(v_px) - .5) * u_amount * .004, 0., 1.); o = mix(vec4(1.), vec4(0.), pow(t, 2.2)); }"));
    assert!(!draws("void main(){ float t = v_uv.x + speckle(v_px) * .004; o = vec4(step(.5, t)); }"));
    assert!(draws("void main(){ o = vec4(speckle(floor(v_uv * 9.))); }"));
    assert!(draws("void main(){ o = vec4(step(.9, speckle(v_uv))); }"));
    assert!(draws("void main(){ if(speckle(v_uv) > .5) o = vec4(1.); }"));
    assert!(draws("void main(){ o = v_uv.xyxy + speckle(v_px) * u_amount / 100.; }"));
    assert!(draws("void main(){ if(speckle(v_uv) > .5) return; o = vec4(1.); }"));
    assert!(draws("void main(){ o = vec4(1.); if(speckle(v_uv) > .5) discard; }"));
}

/// Functions that each call the next one twice would take longer than anyone
/// waits.
#[test]
fn a_program_without_an_end_in_sight_counts_as_bending() {
    let mut body = String::from("float f0(float x){ return x; }\n");
    for i in 1..60 {
        let last = i - 1;
        body += &format!("float f{i}(float x){{ return f{last}(x) + f{last}(x + 1.); }}\n");
    }
    body += "void main(){ o = vec4(f59(v_uv.x)); }";
    assert!(bends(&body));
}
