//! Bound fault schedule for one `guest-cohort-run` execution.
//!
//! The schedule is admitted before the run starts and retained with it. Fault
//! times are run ticks counted from the end of setup, so one schedule means
//! the same thing whatever the boot took. Network, disk and whole-VM faults
//! enter the controller's fault engine; guest process faults (`molten-node`
//! kill or restart) are queued to the guest supervisor at their tick. Pure
//! admission and conversion; the runner owns the effects.
// r[impl chaoscontrol.molten_cohort.campaigns]

use chaoscontrol_fault::faults::Fault;
use chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
use chaoscontrol_fault::schedule::{FaultSchedule, ScheduledFault};
use chaoscontrol_protocol::process::{ProcessFaultAction, ProcessFaultCommand};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const COHORT_FAULT_SCHEDULE_SCHEMA: &str = "chaoscontrol.guest-cohort-fault-schedule.v1";
/// Largest number of engine faults one cohort schedule may bind.
pub const MAX_ENGINE_FAULTS: usize = 64;
/// Largest number of guest process faults one cohort schedule may bind.
pub const MAX_PROCESS_FAULTS: usize = 16;

/// One engine fault at a run tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedFault {
    pub at_tick: u64,
    pub fault: Fault,
    pub label: String,
}

/// One guest process fault at a run tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedProcessFault {
    pub at_tick: u64,
    pub vm: usize,
    pub target: String,
    pub action: ProcessFaultAction,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortFaultSchedule {
    pub schema: String,
    pub faults: Vec<TimedFault>,
    pub process_faults: Vec<TimedProcessFault>,
}

/// Admit one schedule for a run of `vms` guests and `ticks` run ticks.
pub fn admit_schedule(bytes: &[u8], vms: usize, ticks: u64) -> Result<CohortFaultSchedule, String> {
    let schedule: CohortFaultSchedule =
        serde_json::from_slice(bytes).map_err(|e| format!("fault schedule: {e}"))?;
    if schedule.schema != COHORT_FAULT_SCHEDULE_SCHEMA {
        return Err("fault schedule: unknown schema".into());
    }
    if schedule.faults.len() > MAX_ENGINE_FAULTS
        || schedule.process_faults.len() > MAX_PROCESS_FAULTS
    {
        return Err("fault schedule: fault count bound exceeded".into());
    }
    if schedule.faults.is_empty() && schedule.process_faults.is_empty() {
        return Err("fault schedule: binds no fault; run without a schedule instead".into());
    }
    for fault in &schedule.faults {
        if fault.at_tick >= ticks {
            return Err(format!("fault {}: tick outside the run", fault.label));
        }
        if fault.label.is_empty() {
            return Err("fault schedule: every engine fault needs a label".into());
        }
        if fault.fault.target().is_some_and(|target| target >= vms) {
            return Err(format!(
                "fault {}: target VM outside the cohort",
                fault.label
            ));
        }
        if let Fault::NetworkPartition { side_a, side_b } = &fault.fault {
            let a: BTreeSet<_> = side_a.iter().collect();
            let b: BTreeSet<_> = side_b.iter().collect();
            if a.is_empty()
                || b.is_empty()
                || !a.is_disjoint(&b)
                || a.iter().chain(b.iter()).any(|vm| **vm >= vms)
            {
                return Err(format!(
                    "fault {}: partition sides are invalid",
                    fault.label
                ));
            }
        }
    }
    let mut request_ids = BTreeSet::new();
    for fault in &schedule.process_faults {
        if fault.at_tick >= ticks || fault.vm >= vms {
            return Err(format!(
                "process fault {}: tick or VM outside the run",
                fault.request_id
            ));
        }
        if fault.action == ProcessFaultAction::Pause {
            return Err(format!(
                "process fault {}: pause is not admitted by this schedule",
                fault.request_id
            ));
        }
        command(fault).map_err(|e| format!("process fault {}: {e}", fault.request_id))?;
        if !request_ids.insert(fault.request_id.as_str()) {
            return Err(format!(
                "process fault {}: duplicate request id",
                fault.request_id
            ));
        }
    }
    Ok(schedule)
}

/// The guest supervisor command for one process fault.
pub fn command(fault: &TimedProcessFault) -> Result<ProcessFaultCommand, String> {
    ProcessFaultCommand::new(&*fault.request_id, &*fault.target, fault.action, None)
        .map_err(|e| format!("{e:?}"))
}

/// Engine schedule with run ticks converted to absolute controller time.
pub fn engine_schedule(
    schedule: &CohortFaultSchedule,
    run_start_tick: u64,
) -> Result<FaultSchedule, String> {
    let mut engine = FaultSchedule::new();
    for fault in &schedule.faults {
        let time_ns = run_start_tick
            .checked_add(fault.at_tick)
            .and_then(|tick| tick.checked_mul(NANOSECONDS_PER_SIMULATION_TICK))
            .ok_or_else(|| format!("fault {}: virtual time overflow", fault.label))?;
        engine.add(ScheduledFault::new(time_ns, fault.fault.clone()).with_label(&fault.label));
    }
    Ok(engine)
}

/// Process faults due at or before `run_tick` that are not yet queued.
pub fn due_process_faults(
    schedule: &CohortFaultSchedule,
    queued: &[bool],
    run_tick: u64,
) -> Vec<usize> {
    schedule
        .process_faults
        .iter()
        .enumerate()
        .filter(|(index, fault)| !queued[*index] && fault.at_tick <= run_tick)
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VMS: usize = 3;
    const TICKS: u64 = 1_000;
    const RUN_START: u64 = 7;
    /// One named schedule mutation that admission must reject.
    type RejectedCase = (&'static str, fn(&mut serde_json::Value));

    fn valid() -> serde_json::Value {
        json!({
            "schema": COHORT_FAULT_SCHEDULE_SCHEMA,
            "faults": [
                {"at_tick": 10, "label": "isolate-c",
                 "fault": {"NetworkPartition": {"side_a": [0, 1], "side_b": [2]}}},
                {"at_tick": 20, "label": "heal", "fault": "NetworkHeal"}
            ],
            "process_faults": [
                {"at_tick": 30, "vm": 1, "target": "molten-node", "action": "restart",
                 "request_id": "restart-b-1"}
            ]
        })
    }

    fn admit(value: &serde_json::Value) -> Result<CohortFaultSchedule, String> {
        admit_schedule(&serde_json::to_vec(value).unwrap(), VMS, TICKS)
    }

    #[test]
    fn valid_schedule_converts_to_engine_time_and_due_process_faults() {
        let schedule = admit(&valid()).unwrap();
        let mut engine = engine_schedule(&schedule, RUN_START).unwrap();
        assert_eq!(engine.total(), 2);
        let first = engine.drain_due((RUN_START + 10) * NANOSECONDS_PER_SIMULATION_TICK);
        assert_eq!(first.len(), 1);
        assert!(matches!(first[0].fault, Fault::NetworkPartition { .. }));
        assert!(due_process_faults(&schedule, &[false], 29).is_empty());
        assert_eq!(due_process_faults(&schedule, &[false], 30), vec![0]);
        assert!(due_process_faults(&schedule, &[true], 31).is_empty());
        let command = command(&schedule.process_faults[0]).unwrap();
        assert_eq!(command.target, "molten-node");
        assert_eq!(command.action, ProcessFaultAction::Restart);
    }

    #[test]
    fn schedules_outside_the_run_or_cohort_are_rejected() {
        let cases: [RejectedCase; 9] = [
            ("schema", |v| v["schema"] = json!("other")),
            ("empty", |v| {
                v["faults"] = json!([]);
                v["process_faults"] = json!([]);
            }),
            ("late", |v| v["faults"][0]["at_tick"] = json!(TICKS)),
            ("target", |v| {
                v["faults"][1]["fault"] = json!({"ProcessKill": {"target": VMS}})
            }),
            ("overlap", |v| {
                v["faults"][0]["fault"]["NetworkPartition"]["side_b"] = json!([1])
            }),
            ("process-vm", |v| v["process_faults"][0]["vm"] = json!(VMS)),
            ("pause", |v| {
                v["process_faults"][0]["action"] = json!("pause")
            }),
            ("request-id", |v| {
                v["process_faults"][0]["request_id"] = json!("bad id")
            }),
            ("unknown-field", |v| v["extra"] = json!(1)),
        ];
        for (name, mutate) in cases {
            let mut value = valid();
            mutate(&mut value);
            assert!(admit(&value).is_err(), "{name} must be rejected");
        }
        let mut duplicate = valid();
        let copy = duplicate["process_faults"][0].clone();
        duplicate["process_faults"]
            .as_array_mut()
            .unwrap()
            .push(copy);
        assert!(admit(&duplicate).unwrap_err().contains("duplicate"));
    }

    /// Every committed campaign schedule admits for the three-guest cohort,
    /// and its faults fall inside the measured healthy run window.
    #[test]
    fn committed_campaign_schedules_admit() {
        // Healthy nodes apply both requests by about run tick 120 and stop at
        // their run deadline (120 s since the 60 s runs left no room for a
        // post-fault election), well after run tick 1,000 (`g2s-partition-heal`
        // drained at 1,180 under a 60 s deadline); every fault must land
        // before the nodes stop.
        const EARLIEST_HEALTHY_DRAIN: u64 = 1_000;
        let fixtures = [
            include_str!("../../../fixtures/molten-cohort/faults/partition-heal.json"),
            include_str!("../../../fixtures/molten-cohort/faults/partition-no-heal.json"),
            include_str!("../../../fixtures/molten-cohort/faults/process-kill.json"),
            include_str!("../../../fixtures/molten-cohort/faults/process-restart.json"),
            include_str!("../../../fixtures/molten-cohort/faults/process-restart-after-apply.json"),
            include_str!("../../../fixtures/molten-cohort/faults/storage-fsync-flush-restart.json"),
            include_str!(
                "../../../fixtures/molten-cohort/faults/storage-fsync-flush-crash-no-reboot.json"
            ),
            include_str!("../../../fixtures/molten-cohort/faults/storage-fsync-lie-restart.json"),
        ];
        for fixture in fixtures {
            let schedule = admit_schedule(fixture.as_bytes(), VMS, TICKS).unwrap();
            let ticks = schedule
                .faults
                .iter()
                .map(|fault| fault.at_tick)
                .chain(schedule.process_faults.iter().map(|fault| fault.at_tick));
            for tick in ticks {
                assert!(tick <= EARLIEST_HEALTHY_DRAIN, "{fixture}");
            }
        }
    }

    /// The process negative control restarts node-b only after a healthy
    /// node-b has applied both requests, so a node that lost acknowledged
    /// state re-exports below its highest command index. The storage
    /// incomplete control is the storage positive control without its reboot.
    #[test]
    fn recovery_class_control_schedules_keep_their_shapes() {
        // Healthy node-b exported both requests by run tick 150
        // (`xm-flush-a-070555` and `replay-xm-flush-a-2` timelines).
        const HEALTHY_FOLLOWER_APPLIED_BOTH: u64 = 150;
        let fixture = |bytes: &str| admit_schedule(bytes.as_bytes(), VMS, TICKS).unwrap();
        let process = fixture(include_str!(
            "../../../fixtures/molten-cohort/faults/process-restart-after-apply.json"
        ));
        assert!(process.faults.is_empty());
        let [restart] = process.process_faults.as_slice() else {
            panic!("one process fault");
        };
        assert_eq!(restart.action, ProcessFaultAction::Restart);
        assert_eq!(restart.vm, 1);
        assert!(restart.at_tick >= HEALTHY_FOLLOWER_APPLIED_BOTH);

        let is_reboot = |fault: &TimedFault| matches!(fault.fault, Fault::ProcessRestart { .. });
        let crash = fixture(include_str!(
            "../../../fixtures/molten-cohort/faults/storage-fsync-flush-crash-no-reboot.json"
        ));
        let positive = fixture(include_str!(
            "../../../fixtures/molten-cohort/faults/storage-fsync-flush-restart.json"
        ));
        assert!(positive.faults.iter().any(is_reboot));
        assert!(!crash.faults.iter().any(is_reboot));
        assert!(crash
            .faults
            .iter()
            .any(|fault| fault.fault == Fault::ProcessKill { target: 1 }));
        let positive_without_reboot: Vec<_> = positive
            .faults
            .into_iter()
            .filter(|fault| !is_reboot(fault))
            .collect();
        assert_eq!(crash.faults, positive_without_reboot);
        assert_eq!(crash.process_faults, positive.process_faults);
    }
}
