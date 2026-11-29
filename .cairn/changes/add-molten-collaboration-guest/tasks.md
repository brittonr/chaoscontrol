## Tasks

- [x] [serial] Add and build the `chaoscontrol-molten-guest` wrapper that selects the source trust from the cmdline and runs the exact Aspen collaboration-native driver case. r[chaoscontrol.molten_guest.wrapper]
- [x] [depends:molten-guest-wrapper] Assemble a guest image that preserves the signed Aspen output, its measured runtime closure, the driver binary, and the operator trust at absolute paths. r[chaoscontrol.molten_guest.initrd]
- [x] [depends:molten-guest-initrd] Run the single-guest, no-fault campaign and retain the driver observation, SDK events, assertion results, and artifact identities. See [the complete run](evidence/2026-11-21-runtime-only-profile.md#completed-bounded-campaign). r[chaoscontrol.molten_guest.campaign]
- [ ] [depends:molten-guest-campaign] Add and run a three-guest cohort with one independently admitted node per guest, including crash/restart, partition, and recovery schedules. r[chaoscontrol.molten_guest.cohort]
  - The per-guest executor (wrapper, kernel networking, data device, intake, signing) is built under [`add-molten-bounded-cohort`](../../archive/2026-11-29-add-molten-bounded-cohort/proposal.md). This task stays open: it needs a collaboration-native per-guest run, and probe or bounded-client evidence does not satisfy it.
- [ ] [depends:molten-guest-cohort] Classify and import the bounded evidence into Aspen without widening the driver's non-claims. r[chaoscontrol.molten_guest.evidence]
