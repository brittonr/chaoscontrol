#![cfg(feature = "full")]

use chaoscontrol_sdk::prelude::*;
use serde_json::Value;

#[test]
fn unreached_categorized_unreachable_passes_tier0_gate() {
    let output = std::env::temp_dir().join(format!(
        "chaoscontrol-unreachable-category-unreached-{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&output);
    std::env::set_var("CHAOSCONTROL_SDK_LOCAL_OUTPUT", &output);

    let workload = WorkloadHarness::new("unreachable-unreached-test");
    workload.init();
    workload.setup_complete(json!({ "phase": "ready" }));

    cc_assert_always_category!(
        "unreachable-unreached-test",
        "invariant",
        true,
        "core invariant holds",
        &json!({ "category": "invariant" })
    );
    let _ = cc_branch_marker!(
        "test.unreachable",
        "ok-path",
        "unreachable-unreached-test",
        "branch: safe path taken",
        &json!({ "category": "branch-marker" })
    );
    cc_guidance_maximize!(3usize, "safe iterations");

    let trigger_forbidden = std::hint::black_box(false);
    if trigger_forbidden {
        cc_assert_unreachable_category!(
            "unreachable-unreached-test",
            "security",
            "forbidden 3-arg state"
        );
        cc_assert_unreachable_category!(
            "unreachable-unreached-test",
            "invariant",
            "forbidden 4-arg state",
            &json!({ "category": "invariant", "code": "corrupt" })
        );
    }

    let content = std::fs::read_to_string(&output).expect("local output");
    let descriptors: Vec<Value> = content
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON line"))
        .filter_map(|record| {
            record
                .get("chaoscontrol_assertion_catalog")
                .and_then(|cat| cat.get("descriptor"))
                .cloned()
        })
        .collect();
    let d3 = descriptors
        .iter()
        .find(|d| d["message"] == "forbidden 3-arg state")
        .expect("3-arg unreachable descriptor");
    assert_eq!(d3["kind"], "unreachable");
    assert_eq!(d3["guest"], "unreachable-unreached-test");
    assert_eq!(d3["category"], "security");

    let d4 = descriptors
        .iter()
        .find(|d| d["message"] == "forbidden 4-arg state")
        .expect("4-arg unreachable descriptor");
    assert_eq!(d4["kind"], "unreachable");
    assert_eq!(d4["guest"], "unreachable-unreached-test");
    assert_eq!(d4["category"], "invariant");

    let report = LocalDryRunReport::from_path(&output).expect("parse local report");
    assert_eq!(report.failed_assertions, 0);
    assert_eq!(report.uncategorized_assertions, 0);
    assert!(report.required_unobserved_assertions.is_empty());
    assert_eq!(report.unobserved_assertions.len(), 2);
    assert_eq!(report.guidance_events(), 1);
    report
        .check_tier0_gate()
        .expect("unreached cc_assert_unreachable_category! must pass check_tier0_gate()");

    std::fs::remove_file(output).expect("remove local output");
}
