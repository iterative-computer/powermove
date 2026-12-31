//! Which effects and shaders of a project draw another picture on another
//! graphics card: those whose noise ([`pm_glsl::noise`]) decides where a
//! picture is read or makes shapes. An effect may lay grain over its picture;
//! in a layer or a transition there is no picture under it, so all noise
//! there is the picture. Noise is followed from what draws it to what reads
//! it: a later pass, a later effect, another layer.

use std::collections::{BTreeSet, HashMap};

use pm_eval::node;
use pm_glsl::noise::Noise;
use pm_model::{Document, Node};
use pm_protocol::definitions::DefinitionKind;

use crate::effects::Effects;
use crate::effects::versions::{drawn_layers, switched_off};
use crate::js;
use crate::shader_layers::{shader_layer_program, translate};

/// An effect, transition or shader that bends its picture by noise.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bent {
    pub composition: String,
    pub layer: String,
    /// The effect's type, the transition's or the layer's definition;
    /// `None`: the layer's own shader.
    pub by: Option<String>,
}

/// By composition and layer.
type Layers = BTreeSet<(String, String)>;

struct Walk<'a, 'd> {
    effects: &'a Effects,
    layers: Vec<(String, &'d Node)>,
    known: HashMap<(DefinitionKind, String), Noise>,
    shaders: HashMap<String, Noise>,
    bent: BTreeSet<Bent>,
}

impl crate::Renderer {
    /// Everything `composition` draws that bends its picture by noise, with
    /// the definitions of [`crate::Renderer::set_document_effects`].
    pub fn bent_by_noise(&self, document: &Document, composition: &str) -> Vec<Bent> {
        let mut walk = Walk {
            effects: self.effects(),
            layers: vec![],
            known: HashMap::new(),
            shaders: HashMap::new(),
            bent: BTreeSet::new(),
        };
        drawn_layers(document, composition, &mut |comp, layer| {
            walk.layers.push((comp.to_owned(), layer));
        });
        // Until no other layer turns out to have noise in its picture.
        let mut noisy = Layers::new();
        loop {
            let before = noisy.len();
            for (at, (comp, layer)) in walk.layers.clone().into_iter().enumerate() {
                if walk.layer(&comp, layer, at, &noisy) {
                    noisy.insert((comp, js::layer_id(layer)));
                }
            }
            if noisy.len() == before {
                return walk.bent.into_iter().collect();
            }
        }
    }
}

/// Noise in a program that has no picture of someone else's to lie over.
fn all_of_it(noise: Noise) -> Noise {
    Noise {
        bends: noise.bends || noise.draws,
        ..noise
    }
}

impl Walk<'_, '_> {
    /// Whether the layer's picture has noise in it, given which others' have.
    fn layer(&mut self, comp: &str, layer: &Node, at: usize, noisy: &Layers) -> bool {
        let id = js::layer_id(layer);
        let member = |key| node::member(Some(layer), key);
        let text = |n: Option<&Node>| node::string(n).map(|s| s.to_string_lossy());
        let content = |key| node::member(member("d"), key);
        let has = |comp: &str, id: &str| noisy.contains(&(comp.to_owned(), id.to_owned()));
        let within = |comp: &str| noisy.iter().any(|(c, l)| c == comp && *l != id);
        let mut picture = match js::layer_type(layer).as_str() {
            "shader" => {
                let code = node::js_value_opt(content("code")).to_js_string();
                let noise = self.shader(&code.to_string_lossy());
                self.pass(comp, layer, None, all_of_it(noise), 1, false)
            }
            "extension" => match text(content("definition")) {
                Some(d) => {
                    let noise = self.definition(DefinitionKind::Layer, &d);
                    self.pass(comp, layer, Some(d), all_of_it(noise), 1, false)
                }
                None => false,
            },
            "precomp" => text(content("comp")).is_some_and(|c| within(&c)),
            "adjustment" => self.beneath(at, noisy),
            "group" => within(comp),
            _ => false,
        };
        picture |= text(member("matteSource")).is_some_and(|m| has(comp, &m));
        for fx in node::array(member("fx")).unwrap_or(&[]) {
            let Some(ty) = text(node::member(Some(fx), "type")) else {
                continue;
            };
            if switched_off(node::member(Some(fx), "on")) {
                continue;
            }
            let Ok(key) = self.effects.saved_key(&ty, node::member(Some(fx), "version")) else {
                continue;
            };
            let noise = self.definition(DefinitionKind::Effect, &key);
            let flags = self.effects.get(DefinitionKind::Effect, &key).map(|d| &d.flags);
            let passes = flags.map_or(1, |f| f.passes);
            let inputs = node::member(Some(fx), "inputs");
            let read = node::for_in_keys(inputs).into_iter().any(|name| {
                let input = node::member(inputs, &name.to_string_lossy());
                text(node::member(input, "layerId")).is_some_and(|l| has(comp, &l))
            }) || flags.is_some_and(|f| f.backdrop) && self.beneath(at, noisy);
            picture = self.pass(comp, layer, Some(ty), noise, passes, picture || read);
        }
        for key in ["transitionIn", "transitionOut"] {
            if let Some(ty) = text(node::member(member(key), "type")) {
                let noise = self.definition(DefinitionKind::Transition, &ty);
                picture = self.pass(comp, layer, Some(ty), all_of_it(noise), 1, picture);
            }
        }
        picture
    }

    /// Whether there is noise in a layer that the one `at` this place may lie
    /// over. The first of a composition is on top, but what is in a group and
    /// the two sides of a cut are drawn out of turn.
    fn beneath(&self, at: usize, noisy: &Layers) -> bool {
        let says = |of: Option<&Node>, key| node::string(node::member(of, key)).is_some();
        let in_turn = |layer| {
            let cut = |key| says(node::member(Some(layer), key), "type");
            !says(Some(layer), "group") && !cut("transitionIn") && !cut("transitionOut")
        };
        let (comp, this) = &self.layers[at];
        self.layers.iter().enumerate().any(|(i, (c, layer))| {
            let above = i < at && in_turn(layer) && in_turn(this);
            i != at && !above && c == comp && noisy.contains(&(c.clone(), js::layer_id(layer)))
        })
    }

    /// One program, over pictures that have noise in them when `reads_noise`.
    fn pass(
        &mut self,
        comp: &str,
        layer: &Node,
        by: Option<String>,
        noise: Noise,
        passes: u8,
        reads_noise: bool,
    ) -> bool {
        let own = passes > 1 && noise.draws;
        if noise.bends || noise.follows && (reads_noise || own) {
            self.bent.insert(Bent {
                composition: comp.to_owned(),
                layer: js::layer_id(layer),
                by,
            });
        }
        reads_noise || noise.draws || noise.bends
    }

    fn definition(&mut self, kind: DefinitionKind, id: &str) -> Noise {
        let effects = self.effects;
        let key = (kind, id.to_owned());
        *self.known.entry(key).or_insert_with(|| effects.noise(kind, id))
    }

    fn shader(&mut self, code: &str) -> Noise {
        if let Some(noise) = self.shaders.get(code) {
            return *noise;
        }
        let (source, offset) = shader_layer_program(code);
        let noise = match translate::verdict(&source, offset).1 {
            translate::Verdict::Ready(prepared) => match prepared.as_ref() {
                Ok(prepared) => prepared
                    .finish()
                    .map_or(Noise::UNKNOWN, |p| pm_glsl::noise::of(&p.fragment.module)),
                Err(_) => Noise::default(),
            },
            // It draws nothing, or the engine refuses it by itself.
            _ => Noise::default(),
        };
        self.shaders.insert(code.to_owned(), noise);
        noise
    }
}
