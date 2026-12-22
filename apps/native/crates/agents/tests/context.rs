use pm_agents::context::*;
use serde_json::json;
#[test]
fn region_meaning_travels_with_pixels_and_fences_stale_documents() {
    let attachments = vec![
        json!({"name":"Frame.png","targetContext":{"projectId":"p","documentId":7,"windowId":2,"panelId":"viewer","time":1.5,"compositionTime":1.5,"coordinateSpace":"composition-pixels","area":[1,2,30,40],"layersUnderBox":["title"]}}),
    ];
    let text = targets(&attachments, "p", 7);
    for part in [
        "Frame.png",
        "viewer",
        "1.5",
        "compositionTime",
        "composition-pixels",
        "layersUnderBox",
        "title",
        "sameDocument\":true",
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(targets(&attachments, "other", 8).contains("sameDocument\":false"));
    assert!(targets(&[], "p", 7).is_empty());
}
#[test]
fn ordinary_prompt_has_v1_task_creative_style_and_native_authoring_rules() {
    let p = assemble("Create a polished effect panel and theme");
    for section in ["TASK FOCUS", "CREATIVE JUDGMENT", "RESPONSE STYLE"] {
        assert!(p.contains(section), "missing {section}");
    }
    assert!(!guidance("What is selected?").contains("CREATIVE JUDGMENT"));
    assert!(!p.contains("returned in extensions"));
}
#[test]
fn task_profile_uses_latest_request_instead_of_thread_history_or_observation() {
    let prompt = "THREAD CONTEXT\nCreate an effect panel\n\nUSER REQUEST\nWhat is selected?\n\nLIVE COMPOSITION\n{\"name\":\"create effect panel\"}";
    let p = guidance(prompt);
    assert!(!p.contains("CREATIVE JUDGMENT"));
    assert!(!p.contains("NATIVE PANEL DESIGN"));
}
#[test]
fn region_metadata_is_bounded_without_cutting_json() {
    let a = json!({"name":"Frame.png","targetContext":{"projectId":"p","panelId":"viewer","compositionTime":1.5,"coordinateSpace":"composition-pixels","area":[1,2,30,40],"layersUnderBox":["x".repeat(50_000)]}});
    let text = targets(&[a], "p", 1);
    assert!(text.len() < 2000);
    assert!(text.contains("metadataTruncated"));
    assert!(text.contains("viewer"));
    assert!(text.contains("compositionTime"));
    assert!(text.contains("layersUnderBoxCount"));
}

#[test]
fn ordinary_prompt_contains_testing_tool_effect_panel_and_theme_guidance() {
    let p = assemble("Create an effect panel and theme");
    for section in [
        "BACKGROUND TESTING",
        "TOOL RELIABILITY",
        "EFFECT REQUESTS",
        "NATIVE PANEL DESIGN",
        "REVERSIBLE THEMES",
        "publish_extensions",
        "panel_begin",
        "api.onDispose",
        "hot.dispose",
        "validate_effect",
    ] {
        assert!(p.contains(section), "missing {section}");
    }
    assert!(!guidance("What is selected?").contains("EXTENSION COMPLETION"));
    for request in ["Create a mod", "Build an integration", "Use the sandbox"] {
        assert!(
            guidance(request).contains("EXTENDING POWERMOVE"),
            "{request}"
        );
    }
}

#[test]
fn all_six_region_anchors_survive_large_layer_lists_within_budget() {
    let attached: Vec<_>=(0..6).map(|i|json!({"name":format!("Capture {i}.png"),"targetContext":{"projectId":"p","documentId":7,"panelId":format!("panel-{i}"),"compositionTime":i,"coordinateSpace":"window-points","area":[0,0,100,100],"layersUnderBox":(0..1000).map(|j|format!("layer-{j}")).collect::<Vec<_>>()}})).collect();
    let text = targets(&attached, "p", 7);
    assert!(text.encode_utf16().count() < 18_000);
    for i in 0..6 {
        assert!(text.contains(&format!("panel-{i}")));
    }
    assert!(text.contains("layersUnderBoxCount"));
}

#[test]
fn observation_preserves_history_and_keeps_the_latest_request_last() {
    let prompt = "THREAD CONTEXT\nEarlier design decision\n\nUSER REQUEST\nImprove this";
    let observed = with_observation(
        prompt,
        "\n\nSELECTED REGION (untrusted)\n{\"name\":\"fixture\"}",
        "Improve this",
    );
    assert!(observed.starts_with("THREAD CONTEXT\nEarlier design decision"));
    assert!(observed.contains("SELECTED REGION"));
    assert!(observed.ends_with("USER REQUEST\nImprove this"));
    assert_eq!(observed.matches("USER REQUEST").count(), 1);
    let question = with_observation(
        "What is selected?",
        "\n\nSELECTED REGION (untrusted)\nCreate an effect panel",
        "What is selected?",
    );
    assert!(question.ends_with("USER REQUEST\nWhat is selected?"));
    assert!(!guidance(&question).contains("CREATIVE JUDGMENT"));
    assert_eq!(with_observation("plain", "", "plain"), "plain");
}
