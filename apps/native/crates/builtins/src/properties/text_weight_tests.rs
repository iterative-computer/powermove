use super::*;
use pm_kernel::{KernelActor, KernelConfig, OpenSource, SelectionCall};
use pm_panel_inspector::content::{FontAxis, FontFacts};

fn row<'a>(snapshot: &'a Value, id: &str) -> &'a Value {
    snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap())
        .find(|r| r["id"] == id)
        .unwrap()
}

#[test]
fn weight_menu_and_numeric_axis_share_the_rendered_value() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{"id":"test","name":"Test","w":640,"h":360,"fps":30,"dur":5,"assets":{},"comps":{},"layers":[
        {"id":"title","type":"text","name":"Title","from":0,"dur":5,"on":true,"p":{},"fx":[],
         "d":{"text":"Title","font":"Geist Width","weight":500,"size":72,
              "fontAxis.wdth":{"v":103.62,"kf":[]},"fontAxis.wght":{"v":797.68,"kf":[]}}},
        {"id":"plain","type":"text","name":"Plain","from":0,"dur":5,"on":true,"p":{},"fx":[],
         "d":{"text":"Plain","font":"Helvetica","weight":400,"size":72}}
    ]}"#).unwrap();
    kernel
        .open("test", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let run = |request| {
        let ack = kernel.call("test", request).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
        kernel.published("test").unwrap()
    };
    let caller = Caller::native();
    let select = |ids| {
        run(Request::new(
            caller,
            SelectionCall::Layers { ids, add: false },
        ))
    };
    let mut model = Inspector::new(select(vec!["title".into()]), Default::default());
    let mut props = Properties::default();
    // Use the installed family when available, and equivalent axes on other Macs.
    if !font_facts("Geist Width", None).readable {
        props.fonts.insert(
            "Geist Width".into(),
            FontFacts {
                readable: true,
                axes: vec![
                    FontAxis {
                        tag: "wght".into(),
                        default: 400.,
                        min: Some(100.),
                        max: Some(900.),
                    },
                    FontAxis {
                        tag: "wdth".into(),
                        default: 100.,
                        min: Some(75.),
                        max: Some(125.),
                    },
                ],
                ..Default::default()
            },
        );
    }
    let snapshot = props.snapshot(&mut model, 0., false).unwrap();
    let menu = &row(&snapshot, "content.weight")["control"];
    assert_eq!(menu["value"], 797.68);
    let handle = menu["binding"]["handle"].as_str().unwrap();
    let request = props
        .write(&mut model, caller, handle, 300.0.into(), 0.)
        .unwrap();
    model.sync(run(request));
    let snapshot = props.snapshot(&mut model, 0., false).unwrap();
    let menu = &row(&snapshot, "content.weight")["control"];
    assert_eq!(menu["value"], 300);
    assert_eq!(menu["options"].as_array().unwrap().len(), 9);
    assert_eq!(
        row(&snapshot, "fontAxis.wght")["control"]["axes"][0]["value"],
        300
    );
    assert_eq!(
        row(&snapshot, "fontAxis.wdth")["control"]["axes"][0]["value"],
        103.62
    );

    model.sync(run(Request::new(caller, pm_kernel::HistoryCall::Undo)));
    let snapshot = props.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(row(&snapshot, "content.weight")["control"]["value"], 797.68);
    let axis = &row(&snapshot, "fontAxis.wght")["control"]["axes"][0];
    let request = props
        .write(
            &mut model,
            caller,
            axis["binding"]["handle"].as_str().unwrap(),
            732.8.into(),
            0.,
        )
        .unwrap();
    model.sync(run(request));
    let snapshot = props.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(row(&snapshot, "content.weight")["control"]["value"], 732.8);

    let request = props
        .intent(
            &mut model,
            caller,
            &json!({"type":"key","row":"content.weight"}),
            0.,
        )
        .unwrap()
        .unwrap();
    model.sync(run(request));
    let request = props
        .write(&mut model, caller, handle, 800.0.into(), 2.)
        .unwrap();
    model.sync(run(request));
    for (time, value) in [(0., 732.8), (2., 800.)] {
        let snapshot = props.snapshot(&mut model, time, false).unwrap();
        for id in ["content.weight", "fontAxis.wght"] {
            assert_eq!(row(&snapshot, id)["animation"], "key-at-playhead");
        }
        assert_eq!(
            row(&snapshot, "content.weight")["control"]["value"].as_f64(),
            Some(value)
        );
    }

    model.sync(select(vec!["title".into(), "plain".into()]));
    let snapshot = props.snapshot(&mut model, 2., false).unwrap();
    let menu = &row(&snapshot, "content.weight")["control"];
    assert_eq!(menu["mixed"], true);
    let request = props
        .write(
            &mut model,
            caller,
            menu["binding"]["handle"].as_str().unwrap(),
            600.0.into(),
            2.,
        )
        .unwrap();
    model.sync(run(request));
    let snapshot = props.snapshot(&mut model, 2., false).unwrap();
    assert_eq!(row(&snapshot, "content.weight")["control"]["mixed"], false);
    let plain = model.layer("plain").unwrap();
    let d = plain.get("d").unwrap();
    assert_eq!(d.get("weight").unwrap().as_f64(), Some(600.));
    assert!(d.get("fontAxis.wght").is_none());
}
