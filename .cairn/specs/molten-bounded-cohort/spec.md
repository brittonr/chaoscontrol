# Molten Bounded Cohort Specification

## Purpose

Defines the `molten-bounded-cohort` capability.

## Requirements

### Requirement: Protocol observations carry bounded inline projections and drains
r[chaoscontrol.molten_cohort.inline_projection] The SDK producer MUST carry projection bytes inline with the contract's domain-separated projection ref, MUST count an envelope that does not fit one hypercall page as dropped instead of truncating it, and MUST close each stream with an explicit producer drain. The VMM MUST retain drains under a bound and MUST keep a VM's earlier records, drains and rejection counts across a whole-VM restart.

#### Scenario: SDK records pass the guest-history oracle
- GIVEN three SDK producers that emit an inline `ChainObservation` and a final drain through the hypercall page
- WHEN the VMM collects them and the intake assembles the cohort
- THEN the cohort is complete and `validate_guest_history` returns the history verdict.

#### Scenario: An envelope exceeds one hypercall page
- GIVEN a projection whose encoded envelope does not fit the hypercall payload
- WHEN the producer emits it
- THEN no envelope is sent, the producer counts one drop, and its drain reports the loss.

#### Scenario: A guest reboots under the same generation
- GIVEN a VM that emitted records before a controller restart
- WHEN the restarted guest repeats source sequences
- THEN both streams stay visible and cohort assembly reports the conflict.

### Requirement: Production multi-guest intake retains measured bundles
r[chaoscontrol.molten_cohort.intake] ChaosControl MUST provide a production `MultiNodeGuestIntake` that checks every declared run artifact against its measurement, binds a location-independent execution identity, validates the guest history through the profile's independent oracle, and writes a bundle limited to the `guest-execution` class and the `bounded-guest-observations` claim. A failing verdict MUST be retained, and verification MUST rebuild the bundle from re-measured inputs.

#### Scenario: A measured three-guest run is exported
- GIVEN a run directory with kernel, initrd, run configuration, observations, drains and serial artifacts
- WHEN export re-measures them and the cohort is complete
- THEN the bundle binds the execution, sources, cohort, oracle, history and trust refs and the non-claims.

#### Scenario: An artifact changes or disappears
- GIVEN a retained bundle whose kernel digest, size or observations file no longer matches
- WHEN verification runs
- THEN it rejects with an artifact error and no verdict is reported.

#### Scenario: The cohort is incomplete
- GIVEN a guest without a final drain or without an inline projection
- WHEN export runs
- THEN no bundle is written.

### Requirement: One wrapper runs one admitted node per guest
r[chaoscontrol.molten_cohort.wrapper] The cohort wrapper MUST admit one launch file, select exactly one participant by `vm_id`, start at most one node per guest with the contract environment, relay only node envelopes that equal its own producer's envelope, apply `molten-node` kill and restart faults, and drain final only for a complete, lossless and undisturbed stream.

#### Scenario: Each guest selects its own role
- GIVEN the same launch file in three guests
- WHEN guests 0, 1 and 2 boot
- THEN each selects its own participant, address and data directory.

#### Scenario: A node envelope differs from the producer's
- GIVEN a node record whose profile, participant, sequence or projection ref differs
- WHEN the wrapper relays it
- THEN the record is counted as dropped and the drain is not final.

#### Scenario: A launch is unsafe
- GIVEN a launch with a relative executable, a shared filesystem type, a missing participant or an unknown field
- WHEN the wrapper admits it
- THEN it rejects the launch and starts no node.

### Requirement: The per-VM data device mapping is reviewed
r[chaoscontrol.molten_cohort.data_device] A cohort guest MUST mount only the reviewed mapping: an absolute block device, an absolute non-root mount point and `ext4`, backed by the VM's own copy-on-write view of the cohort disk image. Shared block-backed directories MUST remain rejected.

#### Scenario: Flushed bytes are read back
- GIVEN a cohort guest with the data device mounted
- WHEN it writes, flushes and reads back a probe file
- THEN the bytes match and the result is retained in the serial log and assertions.

#### Scenario: A shared or tmpfs mapping is requested
- GIVEN a launch whose data mapping names another filesystem type or the root mount point
- WHEN the wrapper admits it
- THEN admission rejects the launch.

### Requirement: Kernel TCP crosses the virtio-net fabric between guests
r[chaoscontrol.molten_cohort.kernel_transport] The wrapper MUST configure kernel IPv4 on `eth0` from `vm_id` without userspace tools, and a KVM check MUST show kernel TCP exchanges between distinct guests over the deterministic fabric before a node campaign relies on it.

#### Scenario: Three guests exchange over kernel TCP
- GIVEN three single-vCPU guests running the probe
- WHEN guest 0 accepts and each peer connects from its own address
- THEN every guest reports `tcp=ok` and emits a final drain, and the exported bundle verifies.

#### Scenario: A peer claims another identity
- GIVEN a probe greeting whose guest id does not match its source address
- WHEN guest 0 accepts it
- THEN the probe fails and the guest's drain is not final.

### Requirement: Campaign trust is disposable and experimental
r[chaoscontrol.molten_cohort.experimental_trust] Each campaign MUST generate its own ed25519 key and a signed trust record of class `disposable-experimental` bound to the guest source list. Bundles MUST be signed with that key and MUST non-claim production trust, operator identity, release signing and long-term key custody. Every other key class MUST be rejected.

#### Scenario: A bundle verifies under its campaign key
- GIVEN a trust record and bundle signed by one campaign key
- WHEN offline verification runs
- THEN both signatures verify and the trust binds the bundle's sources.

#### Scenario: Production trust is claimed
- GIVEN a trust record with another key class or without the production-trust non-claim
- WHEN admission runs
- THEN it rejects the record.

### Requirement: Molten cohort campaigns remain a separate bound slice
r[chaoscontrol.molten_cohort.campaigns] Healthy, mutant, fault and recovery campaigns MUST run Aspen's measured guest node image under a bound fault schedule and MUST retain bundles, replay attempts and non-claims under this change. Probe or single-guest evidence MUST NOT satisfy this requirement.

#### Scenario: Only the probe has run
- GIVEN the kernel-TCP probe bundle is the only cohort evidence
- WHEN the campaign task is reviewed
- THEN it stays unchecked.

### Requirement: Cohort validation is adversarial
r[chaoscontrol.molten_cohort.validation] Validation MUST include positive and negative fixtures for envelopes, drains, intake, artifacts, trust, launch admission and record framing, plus Clippy, Cairn validation and the KVM check.

#### Scenario: Closeout validation runs
- GIVEN the implementation tasks are complete
- WHEN focused tests, Clippy, Cairn validation and the KVM check run
- THEN each positive and negative fixture produces its expected result.
