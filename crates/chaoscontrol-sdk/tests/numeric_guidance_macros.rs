#![cfg(feature = "full")]

use chaoscontrol_sdk::prelude::*;
use serde_json::Value;

fn record_max_usize(count: usize) {
    cc_guidance_maximize!(count, "max usize depth");
}

fn record_min_i64(headroom: i64) {
    cc_guidance_minimize!(headroom, "min i64 headroom");
}

fn record_max_pair(left: u64, right: u64) {
    cc_guidance_maximize!(left, right, "max u64 delta");
}

fn record_min_pair(left: f64, right: f64) {
    cc_guidance_minimize!(left, right, "min f64 gap");
}

#[test]
fn numeric_guidance_macros_register_watermark_and_count_in_dry_run_report() {
    let output = std::env::temp_dir().join(format!(
        "chaoscontrol-numeric-guidance-macros-{}.jsonl",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&output);
    std::env::set_var("CHAOSCONTROL_SDK_LOCAL_OUTPUT", &output);

    chaoscontrol_init();

    // Verify 2-arg watermark behavior (maximize: 1 -> emit, 4 -> emit, 2 -> suppress)
    record_max_usize(1);
    record_max_usize(4);
    record_max_usize(2);

    // Verify 2-arg watermark behavior (minimize: 10 -> emit, 12 -> suppress, -3 -> emit)
    record_min_i64(10);
    record_min_i64(12);
    record_min_i64(-3);

    // Verify 3-arg maximize and minimize with watermark filtering
    record_max_pair(10, 5); // diff = +5 -> emit
    record_max_pair(12, 8); // diff = +4 -> suppress
    record_max_pair(20, 5); // diff = +15 -> emit

    record_min_pair(5.0, 2.0); // diff = +3.0 -> emit
    record_min_pair(6.0, 2.0); // diff = +4.0 -> suppress
    record_min_pair(1.5, 2.0); // diff = -0.5 -> emit

    // Verify ergonomic 2-arg invocations across u64, u32, i32, f64, and untyped literal
    cc_guidance_maximize!(9u64, "max u64");
    cc_guidance_maximize!(7u32, "max u32");
    cc_guidance_minimize!(-5i32, "min i32");
    cc_guidance_maximize!(2.5f64, "max f64");
    cc_guidance_maximize!(42, "max literal");

    let content = std::fs::read_to_string(&output).expect("local output");
    let guidance: Vec<Value> = content
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON line"))
        .filter_map(|record| record.get("antithesis_guidance").cloned())
        .collect();

    let catalog_decls: Vec<&Value> = guidance.iter().filter(|r| r["hit"] == false).collect();
    assert_eq!(
        catalog_decls.len(),
        9,
        "every guidance macro site registers in GUIDANCE_CATALOG"
    );
    for decl in &catalog_decls {
        assert_eq!(decl["guidance_type"], "numeric");
        assert!(decl["guidance_data"].is_null());
    }

    let hits: Vec<&Value> = guidance.iter().filter(|r| r["hit"] == true).collect();
    // 2 (max usize) + 2 (min i64) + 2 (max pair) + 2 (min pair) + 5 (single-shot primitives) = 13
    assert_eq!(hits.len(), 13);

    let max_usize: Vec<&&Value> = hits
        .iter()
        .filter(|r| r["message"] == "max usize depth")
        .collect();
    assert_eq!(max_usize.len(), 2);
    assert_eq!(max_usize[0]["maximize"], true);
    assert_eq!(max_usize[0]["guidance_data"], json!({ "left": 1, "right": 0 }));
    assert_eq!(max_usize[1]["guidance_data"], json!({ "left": 4, "right": 0 }));

    let min_i64: Vec<&&Value> = hits
        .iter()
        .filter(|r| r["message"] == "min i64 headroom")
        .collect();
    assert_eq!(min_i64.len(), 2);
    assert_eq!(min_i64[0]["maximize"], false);
    assert_eq!(min_i64[0]["guidance_data"], json!({ "left": 10, "right": 0 }));
    assert_eq!(min_i64[1]["guidance_data"], json!({ "left": -3, "right": 0 }));

    let max_pair: Vec<&&Value> = hits
        .iter()
        .filter(|r| r["message"] == "max u64 delta")
        .collect();
    assert_eq!(max_pair.len(), 2);
    assert_eq!(max_pair[0]["guidance_data"], json!({ "left": 10, "right": 5 }));
    assert_eq!(max_pair[1]["guidance_data"], json!({ "left": 20, "right": 5 }));

    let min_pair: Vec<&&Value> = hits
        .iter()
        .filter(|r| r["message"] == "min f64 gap")
        .collect();
    assert_eq!(min_pair.len(), 2);
    assert_eq!(min_pair[0]["guidance_data"], json!({ "left": 5.0, "right": 2.0 }));
    assert_eq!(min_pair[1]["guidance_data"], json!({ "left": 1.5, "right": 2.0 }));

    let report = LocalDryRunReport::from_path(&output).expect("parse local report");
    assert_eq!(report.guidance_events(), 13);

    std::fs::remove_file(output).expect("remove local output");
}
