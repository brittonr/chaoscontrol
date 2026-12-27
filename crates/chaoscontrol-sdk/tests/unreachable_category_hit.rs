#![cfg(feature = "full")]

use chaoscontrol_sdk::prelude::*;

#[test]
fn executed_categorized_unreachable_fails_tier0_gate() {
    let output = std::env::temp_dir().join(format!(
        "chaoscontrol-unreachable-category-hit-{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&output);
    std::env::set_var("CHAOSCONTROL_SDK_LOCAL_OUTPUT", &output);

    let workload = WorkloadHarness::new("unreachable-hit-test");
    workload.init();
    workload.setup_complete(json!({ "phase": "ready" }));

    cc_assert_always_category!(
        "unreachable-hit-test",
        "invariant",
        true,
        "core invariant holds",
        &json!({ "category": "invariant" })
    );
    let _ = cc_branch_marker!(
        "test.unreachable",
        "hit-path",
        "unreachable-hit-test",
        "branch: forbidden path entered",
        &json!({ "category": "branch-marker" })
    );
    cc_guidance_minimize!(1u64, "distance to violation");

    cc_assert_unreachable_category!(
        "unreachable-hit-test",
        "security",
        "hit 3-arg forbidden state"
    );
    cc_assert_unreachable_category!(
        "unreachable-hit-test",
        "invariant",
        "hit 4-arg forbidden state",
        &json!({ "category": "invariant", "detail": "tampered" })
    );

    let report = LocalDryRunReport::from_path(&output).expect("parse local report");
    assert_eq!(report.failed_assertions, 2);
    assert_eq!(report.uncategorized_assertions, 0);
    assert_eq!(report.guidance_events(), 1);

    let violations = report
        .check_tier0_gate()
        .expect_err("executing cc_assert_unreachable_category! must fail check_tier0_gate()");
    assert!(
        violations
            .iter()
            .any(|v| v.contains("2 failed assertion hit(s)")),
        "unexpected violations: {violations:?}"
    );

    std::fs::remove_file(output).expect("remove local output");
}
