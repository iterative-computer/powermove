use super::*;
use pm_panel_inspector::Inspector;

struct Panel {
    actor: KernelActor,
    properties: properties::Properties,
    model: Inspector,
}

impl Panel {
    fn new() -> Self {
        Self::with_kind("shape")
    }
    fn with_kind(kind: &str) -> Self {
        let layer = |id: &str, lock: bool| {
            let data = match (kind, id) {
                ("text", "a") => {
                    json!({"text":"Hello","font":"Inter","size":72,"color":"#ff0000","weight":900})
                }
                ("text", _) => {
                    json!({"text":"World","font":"Arial","size":24,"color":"#000000","weight":400})
                }
                _ => json!({"w":100,"h":100}),
            };
            json!({
                "id":id,"type":kind,"name":id,"from":0,"dur":10,"on":true,"lock":lock,
                "p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]},
                "scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]}},
                "d":data,"fx":[]
            })
        };
        Self::with_layers(json!([
            layer("a", false),
            layer("b", false),
            layer("locked", true)
        ]))
    }
    fn with_layers(layers: Value) -> Self {
        let actor = KernelActor::spawn(KernelConfig::default());
        let project = json!({"id":"synthetic","name":"Synthetic","compId":"c","w":640,"h":360,"fps":30,"dur":10,
            "bg":"#000000","assets":{},"comps":{},"layers":layers});
        let kernel = actor.handle();
        kernel
            .open(
                "synthetic",
                OpenSource::Untitled(data::model(&project).unwrap()),
            )
            .wait()
            .unwrap()
            .unwrap();
        select_layer(&kernel, "a");
        let model = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
        Self {
            actor,
            properties: properties::Properties::default(),
            model,
        }
    }
    fn select(&mut self, id: &str) {
        select_layer(&self.actor.handle(), id);
        self.sync();
    }
    fn sync(&mut self) -> Value {
        self.model
            .sync(self.actor.handle().published("synthetic").unwrap());
        self.properties
            .snapshot(&mut self.model, 0., false)
            .unwrap()
    }
    fn run(&mut self, request: Request) {
        let ack = self
            .actor
            .handle()
            .call("synthetic", request)
            .wait()
            .unwrap()
            .unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
        self.sync();
    }
    fn apply(&mut self, mut intent: Value) {
        intent["target"] = self.sync()["target"]["key"].clone();
        if let Some(request) = self
            .properties
            .intent(&mut self.model, Caller::native(), &intent, 0.)
            .unwrap()
        {
            self.run(request);
        }
    }
    fn set(&mut self, id: &str, value: Value) {
        self.apply(json!({"type":"set-value","row":id,"value":value}));
    }
    fn row(&mut self, id: &str) -> Value {
        self.sync()["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .clone()
    }
    fn number(&mut self, id: &str) -> f64 {
        self.row(id)["control"]["axes"][0]["value"]
            .as_f64()
            .unwrap()
    }
}

#[test]
fn extrude_pastes_onto_flat_artwork_and_undo_restores_it() {
    let mut p = Panel::new();
    p.set("3d.extrude.enabled", json!(true));
    p.set("geo.depth", json!(36));
    p.set("3d.extrude.bevelStyle", json!("concave"));
    p.set("geo.bevelDepth", json!(1.25));
    p.set("3d.extrude.quality", json!("high"));
    p.apply(json!({"type":"copy-settings","section":"3d.extrude"}));
    p.select("b");
    p.apply(json!({"type":"paste-settings","section":"3d.extrude"}));
    assert_eq!(p.number("geo.depth"), 36.);
    assert_eq!(p.number("geo.bevelDepth"), 1.25);
    assert_eq!(p.row("3d.extrude.quality")["control"]["value"], "high");
    assert_eq!(
        p.row("3d.extrude.bevelStyle")["control"]["value"],
        "concave"
    );
    p.run(Request::new(Caller::native(), pm_kernel::HistoryCall::Undo));
    assert_eq!(p.row("3d.extrude.enabled")["control"]["value"], false);
    p.select("a");
    for row in ["geo.depth", "3d.extrude.quality", "3d.extrude.bevelStyle"] {
        p.apply(json!({"type":"row-action","row":row,"action":"reset"}));
    }
    assert_eq!(p.number("geo.depth"), 32.);
    assert_eq!(p.row("3d.extrude.quality")["control"]["value"], "standard");
    assert_eq!(p.row("3d.extrude.bevelStyle")["control"]["value"], "convex");
}

#[test]
fn surface_settings_follow_destination_face_and_reset_restores_creation_defaults() {
    let mut p = Panel::new();
    p.set("3d.extrude.enabled", json!(true));
    p.set("ms.front.roughness", json!(0.2));
    p.set("ms.front.metallic", json!(1));
    p.set("3d.extrude.front.opacity", json!(74));
    p.apply(json!({"type":"copy-settings","section":"3d.extrude.material"}));
    p.select("b");
    p.set("3d.extrude.enabled", json!(true));
    p.set("3d.extrude.surface", json!("side"));
    p.apply(json!({"type":"paste-settings","section":"3d.extrude.material"}));
    assert_eq!(p.number("ms.side.roughness"), 0.2);
    assert_eq!(p.number("ms.side.metallic"), 1.);
    assert_eq!(p.number("3d.extrude.side.opacity"), 74.);
    p.apply(json!({"type":"row-action","row":"3d.extrude.side.opacity","action":"reset"}));
    assert_eq!(p.number("3d.extrude.side.opacity"), 100.);
    p.apply(json!({"type":"row-action","row":"ms.side.roughness","action":"reset"}));
    assert_eq!(p.number("ms.side.roughness"), 0.45);
    p.select("a");
    p.apply(json!({"type":"row-action","row":"ms.front.roughness","action":"add-key"}));
    p.apply(json!({"type":"row-action","row":"ms.front.roughness","action":"reset"}));
    assert_eq!(p.number("ms.front.roughness"), 0.32);
    assert_eq!(p.row("ms.front.roughness")["animation"], "static");
    assert_eq!(p.number("ms.front.metallic"), 1.);
}

#[test]
fn property_copy_is_a_snapshot_and_cannot_edit_stale_or_locked_targets() {
    let mut p = Panel::new();
    p.set("3d.extrude.enabled", json!(true));
    p.set("ms.front.roughness", json!(0.2));
    let old = p.sync()["target"]["key"].clone();
    p.apply(json!({"type":"copy-settings","property":"ms.front.roughness"}));
    p.set("ms.front.roughness", json!(0.7));
    p.select("b");
    p.set("3d.extrude.enabled", json!(true));
    assert_eq!(p.row("ms.front.roughness")["pasteable"], true);
    assert_ne!(p.row("ms.front.metallic")["pasteable"], true);
    let stale = json!({"type":"paste-settings","target":old,"property":"ms.front.roughness"});
    assert!(
        p.properties
            .intent(&mut p.model, Caller::native(), &stale, 0.)
            .is_err()
    );
    p.apply(json!({"type":"paste-settings","property":"ms.front.roughness"}));
    assert_eq!(p.number("ms.front.roughness"), 0.2);
    assert_eq!(p.number("ms.front.metallic"), 0.);
    p.apply(json!({"type":"copy-settings","property":"opacity"}));
    p.select("locked");
    assert_ne!(p.row("opacity")["pasteable"], true);
    let locked =
        json!({"type":"paste-settings","target":p.sync()["target"]["key"],"property":"opacity"});
    assert!(
        p.properties
            .intent(&mut p.model, Caller::native(), &locked, 0.)
            .is_err()
    );
}

#[test]
fn transform_paste_preserves_both_scale_axes_and_content_reset_uses_layer_defaults() {
    let mut p = Panel::new();
    p.apply(json!({"type":"row-action","row":"scale","action":"link"}));
    p.set("scale.x", json!(80));
    p.set("scale.y", json!(65));
    p.set("opacity", json!(70));
    p.apply(json!({"type":"copy-settings","section":"transform"}));
    p.select("b");
    p.apply(json!({"type":"paste-settings","section":"transform"}));
    assert_eq!(p.number("opacity"), 70.);
    assert_eq!(p.number("scale"), 80.);
    assert_eq!(p.row("scale")["control"]["axes"][1]["value"], 65.);
    p.apply(json!({"type":"row-action","row":"content.w","action":"reset"}));
    assert_eq!(p.number("content.w"), 480.);
}

#[test]
fn character_settings_keep_the_destinations_words() {
    let mut p = Panel::with_kind("text");
    p.apply(json!({"type":"copy-settings","section":"content"}));
    p.select("b");
    p.apply(json!({"type":"paste-settings","section":"content"}));
    assert_eq!(p.row("content.text")["control"]["value"], "World");
    assert_eq!(p.row("content.font")["control"]["value"], "Inter");
    assert_eq!(p.number("content.size"), 72.);
    assert_eq!(p.row("content.color")["control"]["value"], "#ff0000");
    assert_eq!(
        p.row("content.weight")["control"]["value"].as_f64(),
        Some(900.)
    );
    p.select("a");
    p.apply(json!({"type":"copy-settings","property":"content.text"}));
    p.select("b");
    p.apply(json!({"type":"paste-settings","property":"content.text"}));
    assert_eq!(p.row("content.text")["control"]["value"], "Hello");
}

#[test]
fn group_control_reset_restores_only_the_published_axis_after_reordering() {
    let mut p = Panel::new();
    p.set("position.x", json!(73));
    p.set("position.y", json!(91));
    p.apply(json!({"type":"row-action","row":"position","action":"add-key"}));
    p.set("position.x", json!(105));
    let publish = |members, controls| pm_kernel::GroupCommand::Smart {
        group_id: "g".into(),
        members,
        name: None,
        controls: data::model(&controls).unwrap(),
    };
    let x = json!({"layer":"a","path":"position.x","label":"Left"});
    let y = json!({"layer":"a","path":"position.y","label":"Top"});
    let create = publish(Some(vec!["a".into()]), json!([x, y]));
    p.run(
        p.model
            .commands(Caller::native(), vec![create.into()])
            .unwrap(),
    );
    p.select("g");
    let id = |p: &mut Panel, i: usize| {
        p.sync()["sections"][0]["rows"][i]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let left = id(&mut p, 0);
    let top = id(&mut p, 1);
    assert_eq!(p.number(&left), 105.);
    assert_eq!(p.row(&left)["animation"], "key-at-playhead");
    p.set(&left, json!(213));
    p.set(&top, json!(44));
    let reorder = publish(None, json!([y, x]));
    p.run(
        p.model
            .commands(Caller::native(), vec![reorder.into()])
            .unwrap(),
    );
    p.apply(json!({"type":"row-action","row":left,"action":"reset"}));
    assert_eq!(p.number(&left), 73.);
    assert_eq!(p.row(&left)["animation"], "static");
    assert_eq!(p.number(&top), 44.);
    assert_eq!(p.model.primary(), Some("g"));
    p.run(Request::new(Caller::native(), pm_kernel::HistoryCall::Undo));
    assert_eq!(p.number(&left), 213.);
    assert_eq!(p.number(&top), 44.);
}

#[test]
fn group_control_reset_before_any_edit_and_after_removing_legacy_animation() {
    let mut p = Panel::with_layers(json!([
        {"id":"g","type":"group","name":"Group","from":0,"dur":10,"on":true,"p":{},"d":{},"fx":[],
         "smartControls":[{"layer":"a","path":"position.x","label":"Left"},
                          {"layer":"a","path":"position.y","label":"Top"}]},
        {"id":"a","group":"g","type":"shape","name":"Box","from":0,"dur":10,"on":true,
         "p":{"position.x":{"v":73,"kf":[]},
              "position.y":{"v":91,"kf":[{"i":"k1","t":0,"v":210,"e":"linear"},{"i":"k2","t":2,"v":250,"e":"linear"}]}},
         "d":{"w":100,"h":100},"fx":[]}
    ]));
    p.select("g");
    let snapshot = p.sync();
    let rows = &snapshot["sections"][0]["rows"];
    let left = rows[0]["id"].as_str().unwrap();
    let top = rows[1]["id"].as_str().unwrap();
    p.apply(json!({"type":"row-action","row":left,"action":"reset"}));
    assert_eq!(p.number(left), 73.);
    p.set(left, json!(135));
    let state = p.actor.handle().published("synthetic").unwrap();
    assert_eq!(
        state.history.undo_label.as_deref(),
        Some("Change Position X")
    );
    p.apply(json!({"type":"row-action","row":top,"action":"remove-animation"}));
    assert_eq!(p.row(top)["animation"], "static");
    assert_eq!(p.number(top), 210.);
    p.apply(json!({"type":"row-action","row":top,"action":"reset"}));
    assert_eq!(p.number(top), 91.);
    assert_eq!(p.number(left), 135.);
}
