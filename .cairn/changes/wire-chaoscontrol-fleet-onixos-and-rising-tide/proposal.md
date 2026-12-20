# Proposal: Wire ChaosControl Fleet OnixOS, Quorum, and TCB Profiles + Rising-Tide Evidence Boundary

## Why

ChaosControl currently centers its multi-guest deterministic campaign contract on Aspen's three-guest Raft profile (`chaoscontrol-three-guest-raft-v1`). The rest of the Onix stack—OnixOS generation switching with anti-lockout rescue, the three-VM fleet quorum cohort (`aspen` + `kiln` + `mantle` + `onixos-rescue-iroh`), and `npkg`/TCB 1-bit tamper verification—lacks first-class upstream profile contracts, a zero-Nix Mantle guest-image manifest contract, and a fail-closed Rising-Tide anti-substitution evidence validator.

Without typed upstream profile and evidence contracts, downstream runners can accidentally substitute weaker test classes (loopback unit tests, cassette replays, or hermetic local VMs) for deterministic ChaosControl KVM or fresh physical-host qualification, treat a member reboot as equivalent to persistent disk loss, or emit `Pass` verdicts when KVM verification was disabled (`verify_kvm == false`).

## What Changes

- Add pure, `#![forbid(unsafe_code)]` contract types and fail-closed validators in `chaoscontrol_protocol::fleet_profiles` (re-exported through `chaoscontrol-evidence`):
  - **`FleetChaosProfileId` and `FleetChaosProfileSpec` (`chaoscontrol.fleet-profile-spec.v1`)**:
    - `chaoscontrol-onixos-switch-v1` (`OnixosSwitchV1`): single-vCPU OnixOS generation switch + `onix gc --require-tcb` under deterministic mid-switch power-cut, disk-flush reordering, and `/nix/store` corruption, asserting local TTY reachability, GC-immune `/var/lib/onixos-rescue/bin/onixos-rescue` (`/onix/rescue/1`), and `blessed-generation` anti-lockout reachability.
    - `chaoscontrol-fleet-quorum-v1` (`FleetQuorumV1`): 3-VM single-vCPU cohort (`aspen` + `kiln` + `mantle` + `onixos-rescue-iroh`) under network partition, asymmetric drop, clock skew, and mandatory `single-member-disk-loss` (explicitly distinct from `member-reboot`), asserting claim fencing monotonicity, `aspen_quorum_auth` 2-of-4 failover, and `fleet_seal_gate` fail-closed QUIC truncation handling.
    - `chaoscontrol-npkg-tcb-v1` (`NpkgTcbV1`): deterministic 1-bit tamper fault class on `NFAT`, `NPTB`, `NLD1`, and `fleet-tcb-pins.json` on disk and wire, asserting deterministic fail-closed rejection across `onix verify-tcb` and `mantle store verify-tcb`.
  - **`MantleGuestImageManifest` (`chaoscontrol.mantle-guest-image.v1`)**:
    - Pure zero-Nix Mantle guest-image descriptor binding `kernel_path`/`kernel_blake3`, `initrd_path`/`initrd_blake3`, `guest_bin_path`/`guest_bin_blake3`, `target_arch`, `nix_free`, and `closure_digest_blake3`.
    - Fail-closed validation rejecting relative paths, `.`/`..` traversal, empty segments, control bytes, non-64-hex digests, unknown JSON fields, `nix_free == false`, and Nix daemon/DB/profile runtime paths (`/nix/var/...`, `/nix/store/.links/...`) under `MantleImagePolicy::ZeroNix`, while admitting immutable zero-Nix Mantle CA store paths under `/nix/store/<entry>` (`--nix-compat --store /nix/store`), `/mantle/store/`, and `/var/lib/mantle/` (with `MantleImagePolicy::MantleNativePrefixOnly` available for strict native-prefix enforcement).
  - **`RisingTideEvidenceVerdict` (`chaoscontrol.rising-tide-verdict.v1`) + `EvidenceClass` + `validate_rising_tide_verdict()`**:
    - Explicit evidence tiers (`DeterministicChaosControlVm`, `FreshPhysicalHost`, `HermeticLocalVm`, `CassetteReplay`, `LoopbackUnit`) with strict anti-substitution enforcement.
    - Mandatory non-empty explicit `non_claims`.
    - Rejects `verify_kvm == false` claiming a `DeterministicChaosControlVm` `Pass` (requires honest `NotApplicable`).
    - Rejects `LoopbackUnit`, `CassetteReplay`, or `HermeticLocalVm` claiming `DeterministicChaosControlVm` or `FreshPhysicalHost` qualification (and any cross-tier substitution).
    - Rejects passing `FleetQuorumV1` verdicts with `single_member_disk_loss_exercised == false` (reboot does not satisfy disk loss).
    - Rejects missing or non-64-hex `replay_capsule_blake3` / `executing_bin_blake3`, and rejects missing or malformed `source_rev` (accepting 40-lower-hex Git SHA-1 or 64-lower-hex Git SHA-256 / BLAKE3).
    - Rejects unknown JSON fields on all wire structs via `#[serde(deny_unknown_fields)]`.

## Impact

- **Core (`chaoscontrol-protocol`)**: adds pure `std`-gated `fleet_profiles` DTOs, canonical profile specifications, and fail-closed validators with `#![forbid(unsafe_code)]` and zero host/KVM/filesystem side effects.
- **Evidence (`chaoscontrol-evidence`)**: re-exports `fleet_profiles` and its validators cleanly without circular dependencies or symbol collisions.
- **Verification**: unit and integration negative-control tests cover all three profiles, zero-Nix Mantle image admission, and every anti-substitution rejection path.

## Non-claims

- Defining upstream profile specs, Mantle guest-image manifests, and Rising-Tide verdict validators does not execute live KVM campaigns or produce passing KVM or physical-host evidence by itself.
- Passing `chaoscontrol-onixos-switch-v1`, `chaoscontrol-fleet-quorum-v1`, or `chaoscontrol-npkg-tcb-v1` in ChaosControl KVM proves only the bounded guest image, fault schedule, and asserted invariants for that replay capsule; it does not prove universal hardware determinism, arbitrary production-host fault tolerance, or release readiness.
- A `NotApplicable` verdict emitted when `verify_kvm == false` records an honest absence of KVM qualification and never substitutes for a passing `DeterministicChaosControlVm` or `FreshPhysicalHost` run.
- `LoopbackUnit`, `CassetteReplay`, and `HermeticLocalVm` verdicts remain useful developer feedback only and are never admitted as `DeterministicChaosControlVm` or `FreshPhysicalHost` qualification.
- No hosted service, cross-machine scheduling, container runtime, or non-Rust guest SDK is introduced or claimed by this change.
