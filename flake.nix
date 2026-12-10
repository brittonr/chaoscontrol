{
  description = "ChaosControl — Deterministic VMM for simulation testing";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nickel-1-17-0.url = "github:nickel-lang/nickel/1320a983e6c3d1e2fb53dd2464b084b4903b1426";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    octet.url = "github:OnixResearch/octet/9c7ba87bef2934d2b7b144167e13c8d18eac8958";
    trellis = {
      url = "git+file:../trellis?ref=refs/heads/main&rev=46ab2d92b9cfd2cfc4e631a56f3e667ee7263685";
      # Trellis's own lock addresses this commit over SSH. Pin the same
      # commit through the public GitHub endpoint so anonymous consumers can
      # fetch exact content; the revision and NAR identity are unchanged.
      inputs.octet.url = "github:OnixResearch/octet/09b2d863adf0b88b905f0ca62abf3e297e4988fa";
    };
    campaign-src = {
      url = "git+https://seed.radicle.garden/z2scC9MCm3pxk9mX4FEidRKabQ5LN.git?rev=796fe3844c91c3060da5ffc573a6f801a214aba7";
      flake = false;
    };
    choregraph-history-src = {
      url = "git+https://seed.radicle.garden/zL2ncTUeASVYwcoGkEXv9JKgGbAF.git?rev=b3e08e19750f53bdbcae970cdf58a47a791ed20b";
      flake = false;
    };
    vm-cohort-src = {
      url = "git+rad://z2QJLUqyAZnnHPiZQ1BFjLsX9ush3?rev=ab123e3673b6dd616b3df5d044026b5e85755149";
      flake = false;
    };
    mantle = {
      url = "github:OnixResearch/mantle/57fa0f5c2f8fb1edeed6d6113b57d32357612e34";
      inputs.crane.follows = "crane";
      inputs.octet.follows = "octet";
      inputs.tigerstyle.follows = "octet";
      # Mantle's lock addresses these two revision-pinned sources over SSH.
      # Same commits through the public GitHub endpoint; the resulting lock
      # NAR identities must match the prior ones exactly.
      inputs.artifactAuthSource.url = "github:OnixResearch/onix-artifact/c932138d880ddf4c2967f4c024b489b5c0022bf1";
      inputs.cairn.inputs.artifact.url =
        "github:OnixResearch/onix-artifact/e41340bec587b6d049b5cc518ec7db925dde84be";
    };
    # The release-authority-published Molten ABI bundle (Mantle tag
    # spacewasm-molten-abi-bundle-7121cbbbc2d7, operator decision 2 of
    # 2026-11-29). No input is overridden, so its bytes are the published ones.
    mantle-molten-abi.url = "github:OnixResearch/mantle/9dd3f5fc10bd2777df7b6ff7b5036f35e4a7d490";
    advisory-db = {
      url = "github:RustSec/advisory-db";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      nickel-1-17-0,
      crane,
      rust-overlay,
      octet,
      trellis,
      vm-cohort-src,
      campaign-src,
      choregraph-history-src,
      mantle,
      mantle-molten-abi,
      advisory-db,
    }:
    let
      campaignRevision = "796fe3844c91c3060da5ffc573a6f801a214aba7";
      choregraphHistoryRevision = "b3e08e19750f53bdbcae970cdf58a47a791ed20b";
      supportedSystems =
        assert campaign-src.rev == campaignRevision;
        assert choregraph-history-src.rev == choregraphHistoryRevision;
        [ "x86_64-linux" ]; # KVM is Linux-only
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;

      # Shared per-system definitions — computed once, used by
      # packages, checks, apps, and devShells.
      eachSystem = forAllSystems (
        system:
        let
          exactNickel = nickel-1-17-0.packages.${system}.default;
          pkgs = import nixpkgs {
            inherit system;
            overlays = [
              (import rust-overlay)
              (_final: _previous: { nickel = exactNickel; })
            ];
          };

          vmCohortRevision = "ab123e3673b6dd616b3df5d044026b5e85755149";
          vmCohortDependencyCheck =
            assert pkgs.lib.assertMsg (
              vm-cohort-src.rev == vmCohortRevision
            ) "ChaosControl VM Cohort Nix input revision drifted";
            pkgs.runCommand "chaoscontrol-vm-cohort-dependency"
              {
                nativeBuildInputs = [ pkgs.ripgrep ];
                src = self;
              }
              ''
                set -euo pipefail
                cd "$src"
                expected="${vmCohortRevision}"
                dependency_count=3
                manifest=crates/chaoscontrol-vm-cohort-adapter/Cargo.toml
                test "$(rg -o "$expected" "$manifest" | wc -l)" -eq "$dependency_count"
                lock_source="source = \"git+rad://z2QJLUqyAZnnHPiZQ1BFjLsX9ush3?rev=$expected#$expected\""
                test "$(rg -F -c "$lock_source" Cargo.lock)" -eq "$dependency_count"
                test "$(rg -c '^vm-cohort-(conformance|core|kvm) = \{ git = "rad://z2QJLUqyAZnnHPiZQ1BFjLsX9ush3", rev = "'"$expected"'"' "$manifest")" -eq "$dependency_count"
                if rg -n '^vm-cohort-(conformance|core|kvm) = .*\b(branch|tag|path)\s*=' "$manifest"; then
                  echo "VM Cohort Cargo dependencies include a moving ref or path fallback" >&2
                  exit 1
                fi
                test -f ${vm-cohort-src}/crates/vm-cohort-core/src/lib.rs
                test -f ${vm-cohort-src}/crates/vm-cohort-kvm/src/lib.rs
                test -f ${vm-cohort-src}/crates/vm-cohort-conformance/src/lib.rs
                if rg -n 'chaoscontrol_(fault|replay|explore|evidence)|chaoscontrol-fault|chaoscontrol-replay' \
                  ${vm-cohort-src}/crates; then
                  echo "ChaosControl policy types leaked into VM Cohort" >&2
                  exit 1
                fi
                touch "$out"
              '';
          # r[impl chaoscontrol.nickel_toolchain.cohort]
          # r[impl chaoscontrol.nickel_toolchain.compatibility]
          nickelCohortCheck =
            pkgs.runCommand "chaoscontrol-nickel-cohort-exact"
              {
                nativeBuildInputs = [
                  pkgs.gnugrep
                  pkgs.nickel
                  pkgs.ripgrep
                ];
                src = self;
              }
              ''
                set -euo pipefail
                cd "$src"
                test '${nickel-1-17-0.rev}' = '1320a983e6c3d1e2fb53dd2464b084b4903b1426'
                test "$(nickel --version)" = 'nickel-lang-cli nickel 1.17.0 (rev 1320a98)'
                if rg -n 'nickel 1\.15\.1|nixpkgs#nickel' \
                  crates contracts/evidence/fixtures/valid; then
                  echo 'old, ambient, or fallback Nickel evaluator remains' >&2
                  exit 1
                fi
                nickel export --format json contracts/evidence/examples/raft-run-config.ncl >/dev/null
                nickel export --format json contracts/evidence/examples/register-simulator-profile.ncl >/dev/null
                nickel export --format json contracts/evidence/examples/raft-campaign-profile.ncl >/dev/null
                nickel export --format json contracts/evidence/examples/raft-fault-schedule-profile.ncl >/dev/null
                nickel export --format json contracts/guest-determinism/fixtures/valid/bit-exact.valid.ncl >/dev/null
                nickel export --format json contracts/evidence/examples/spacewasm-full-abi-differential-profile.ncl \
                  > "$TMPDIR/spacewasm-full-abi-differential-profile.json"
                cmp "$TMPDIR/spacewasm-full-abi-differential-profile.json" \
                  contracts/evidence/examples/spacewasm-full-abi-differential-profile.json
                nickel export --format json \
                  contracts/evidence/receipts/mantle-spacewasm-molten-abi-7121cbbbc2d7.ncl >/dev/null
                for invalid in \
                  contracts/guest-determinism/fixtures/invalid/accepted-drift.invalid.ncl \
                  contracts/nickel-toolchain/fixtures/invalid/malformed.ncl \
                  contracts/nickel-toolchain/fixtures/invalid/missing-import.ncl \
                  contracts/evidence/fixtures/invalid/run-profile.unknown-field.invalid.ncl \
                  contracts/evidence/fixtures/invalid/run-profile.zero-budget.invalid.ncl \
                  contracts/evidence/fixtures/invalid/fault-schedule.unknown-action.invalid.ncl \
                  contracts/evidence/fixtures/invalid/spacewasm-full-abi-differential-profile.widened-hostcalls.invalid.ncl \
                  contracts/evidence/fixtures/invalid/spacewasm-full-abi-differential-profile.table.invalid.ncl \
                  contracts/evidence/fixtures/invalid/spacewasm-full-abi-differential-profile.reply-overflow.invalid.ncl \
                  contracts/evidence/fixtures/invalid/mantle-publication-receipt.unpinned-repository.invalid.ncl; do
                  if nickel export --format json "$invalid" >/dev/null 2>&1; then
                    echo "invalid Nickel fixture unexpectedly passed: $invalid" >&2
                    exit 1
                  fi
                done
                touch "$out"
              '';

          vmCohortAdoptionContractCheck =
            pkgs.runCommand "chaoscontrol-vm-cohort-adoption-contract"
              {
                nativeBuildInputs = [ pkgs.nickel ];
                src = self;
              }
              ''
                set -euo pipefail
                cd "$src"
                observed="$TMPDIR/vm-cohort-adoption.json"
                nickel export --format json contracts/vm-cohort-adoption/adoption.ncl > "$observed"
                cmp "$observed" contracts/vm-cohort-adoption/adoption.json
                for invalid in contracts/vm-cohort-adoption/fixtures/invalid/*.ncl; do
                  if nickel export --format json "$invalid" >/dev/null 2>&1; then
                    echo "invalid VM Cohort adoption profile passed: $invalid" >&2
                    exit 1
                  fi
                done
                touch "$out"
              '';

          rustToolchain = pkgs.rust-bin.stable.latest.default;
          cargoExactRevisions = import ./nix/cargo-exact-revisions.nix {
            inherit pkgs rustToolchain;
          };
          # Resolve locked flake inputs directly during Crane git vendoring so
          # hosts without local Radicle storage (~/.radicle/storage/...) build
          # reproducibly from the already-locked /nix/store inputs.
          lockedGitSources = [
            {
              urls = [
                "rad://z2QJLUqyAZnnHPiZQ1BFjLsX9ush3"
              ];
              input = vm-cohort-src;
            }
            {
              urls = [
                "rad://z2scC9MCm3pxk9mX4FEidRKabQ5LN"
                "https://seed.radicle.garden/z2scC9MCm3pxk9mX4FEidRKabQ5LN.git"
              ];
              input = campaign-src;
            }
            {
              urls = [
                "rad://zL2ncTUeASVYwcoGkEXv9JKgGbAF"
                "https://seed.radicle.garden/zL2ncTUeASVYwcoGkEXv9JKgGbAF.git"
              ];
              input = choregraph-history-src;
            }
          ];
          findLockedGitSource =
            git: rev:
            let
              matched = builtins.filter (
                entry: builtins.elem git entry.urls && entry.input.rev == rev
              ) lockedGitSources;
            in
            if matched == [ ] then null else (builtins.head matched).input;
          mkCraneScopeOverrides =
            _final: prev: {
              cargo = cargoExactRevisions;
              downloadCargoPackageFromGit =
                args@{ git, rev, ... }:
                let
                  lockedSrc = findLockedGitSource git rev;
                in
                if lockedSrc != null then
                  (prev.downloadCargoPackageFromGit args).overrideAttrs (_: {
                    src = lockedSrc;
                  })
                else
                  prev.downloadCargoPackageFromGit args;
            };
          # Metadata must preserve pathless Radicle package IDs in every host check.
          craneLib = ((crane.mkLib pkgs).overrideToolchain rustToolchain).overrideScope mkCraneScopeOverrides;

          # Keep Octet's compiler/Dylint cohort; repair only its Cargo client.
          mkOctetConsumerCheck =
            args:
            let
              upstreamRunner = octet.packages.${args.system}.cargo-octet;
              repairedRunner = upstreamRunner.overrideAttrs (previous: {
                buildCommand =
                  let
                    pathPrefix = ''--prefix PATH : "'';
                  in
                  assert pkgs.lib.hasInfix pathPrefix previous.buildCommand;
                  pkgs.lib.replaceStrings [ pathPrefix ] [ ''--prefix PATH : "${cargoExactRevisions}/bin:'' ]
                    previous.buildCommand;
              });
              upstreamCheck = octet.lib.mkConsumerCheck args;
              upstreamCommand = "${upstreamRunner}/bin/cargo-octet";
            in
            upstreamCheck.overrideAttrs (previous: {
              buildCommand =
                assert
                  builtins.replaceStrings [ upstreamCommand ] [ "" ] previous.buildCommand != previous.buildCommand;
                pkgs.lib.replaceStrings [ upstreamCommand ] [ "${repairedRunner}/bin/cargo-octet" ]
                  previous.buildCommand;
            });

          # Musl-targeting toolchain for statically-linked guest binaries
          muslRustToolchain = pkgs.rust-bin.stable.latest.default.override {
            targets = [ "x86_64-unknown-linux-musl" ];
          };
          muslCraneLib = ((crane.mkLib pkgs).overrideToolchain muslRustToolchain).overrideScope mkCraneScopeOverrides;
          muslCC = pkgs.pkgsCross.musl64.stdenv.cc;

          # Filter source to include Rust-relevant files, BPF sources, and
          # contract-backed test fixtures used by compile-time include_str!()
          # tests. Crane's cleanCargoSource strips non-Cargo JSON evidence by
          # default, which can make Nix checks fail while local Cargo passes.
          sourceFilter =
            path: type:
            let
              relPath = pkgs.lib.removePrefix "${toString ./.}/" (toString path);
              isEvidenceFixture = pkgs.lib.hasPrefix "contracts/evidence/fixtures/" relPath;
              isArchitectureFixture = pkgs.lib.hasPrefix "contracts/architecture-modules/fixtures/" relPath;
              isPropertyCoverageFixture = pkgs.lib.hasPrefix "contracts/property-coverage/" relPath;
              isDebugWorkspaceFixture = pkgs.lib.hasPrefix "contracts/debug-query-workspace/" relPath;
              isPersistedDebuggerProfile = pkgs.lib.hasPrefix "contracts/persisted-debugger/" relPath;
              isKvmReleaseMatrix = relPath == "contracts/kvm-release/matrix.json";
              isCampaignCutover = pkgs.lib.hasPrefix "contracts/campaign-cutover/" relPath;
              isFlakeInput = relPath == "flake.nix" || relPath == "flake.lock";
              isDocs = pkgs.lib.hasPrefix "docs/" relPath;
              isAssertionReadinessFixture = pkgs.lib.hasPrefix "crates/chaoscontrol-evidence/tests/fixtures/assertion-readiness/" relPath;
              isFrontierParityFixture = pkgs.lib.hasPrefix "crates/chaoscontrol-explore/tests/fixtures/frontier-parity/" relPath;
              isDogfoodCheckpointFixture = pkgs.lib.hasPrefix "dogfood-results/raft-20260506-095025/" relPath;
              isDogfoodAssertionHarnessFixture = relPath == "dogfood-results/local-assertion-harnesses.json";
              isMoltenCohortFixture = pkgs.lib.hasPrefix "fixtures/molten-cohort/" relPath;
              # Compiled into the full-ABI differential's admission ruleset.
              isFullAbiProfile =
                relPath == "contracts/evidence/examples/spacewasm-full-abi-differential-profile.json";
            in
            (craneLib.filterCargoSources path type)
            || isEvidenceFixture
            || isArchitectureFixture
            || isPropertyCoverageFixture
            || isDebugWorkspaceFixture
            || isPersistedDebuggerProfile
            || isKvmReleaseMatrix
            || isCampaignCutover
            || isFlakeInput
            || isDocs
            || isFullAbiProfile
            || isAssertionReadinessFixture
            || isFrontierParityFixture
            || isDogfoodCheckpointFixture
            || isDogfoodAssertionHarnessFixture
            || isMoltenCohortFixture
            || (builtins.match ".*\\.bpf\\.c$" path != null)
            || (builtins.match ".*\\.h$" path != null)
            || (builtins.match ".*\\.html$" path != null)
            || (builtins.match ".*\\.js$" path != null);

          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter = sourceFilter;
          };

          mkApp = description: program: {
            type = "app";
            inherit program;
            meta.description = description;
          };

          tigerstyleSrc = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter = path: type: (sourceFilter path type) || builtins.baseNameOf path == "dylint.toml";
          };
          vmCohortAdapterOctetWorkspace =
            pkgs.runCommand "chaoscontrol-vm-cohort-adapter-octet-workspace" { }
              ''
                mkdir -p "$out/src"
                cp ${./checks/vm-cohort-adapter-octet/Cargo.toml} "$out/Cargo.toml"
                cp ${./checks/vm-cohort-adapter-octet/Cargo.lock} "$out/Cargo.lock"
                cp ${./checks/vm-cohort-adapter-octet/dylint.toml} "$out/dylint.toml"
                cp -R ${./crates/chaoscontrol-vm-cohort-adapter/src}/. "$out/src/"
                substituteInPlace "$out/Cargo.toml" \
                  --replace-fail '@CHAOSCONTROL_SRC@' '${self}' \
                  --replace-fail '@VM_COHORT_SRC@' '${vm-cohort-src}'
              '';

          # Common build arguments shared across all crane invocations
          # VM Cohort's conformance crate includes its repository-level
          # config/generated/profile.json. Cargo sees it in the git checkout;
          # the vendored dependency tree must retain it at the vendor root.
          vmCohortVendorDir =
            let
              innerVendor = craneLib.vendorCargoDeps { inherit src; };
            in
            pkgs.runCommand "chaoscontrol-vendor-with-vm-cohort-config" { } ''
              cp -a ${innerVendor} "$out"
              chmod -R u+w "$out"
              sed -i "s|${innerVendor}|$out|g" "$out/config.toml"
              for _pass in 1 2 3 4; do
                while IFS= read -r link; do
                  target="$(readlink -f "$link")"
                  chmod u+w "$(dirname "$link")"
                  rm "$link"
                  cp -a "$target" "$link"
                  chmod -R u+w "$link"
                done < <(find "$out" -type l)
              done
              mkdir -p "$out/config/generated"
              cp ${vm-cohort-src}/config/generated/profile.json "$out/config/generated/profile.json"
            '';

          commonArgs = {
            inherit src;
            strictDeps = true;
            pname = "chaoscontrol";
            version = "0.1.0";
            cargoVendorDir = vmCohortVendorDir;

            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.llvmPackages.clang-unwrapped # BPF compilation
              pkgs.bpftools # bpftool (vmlinux.h generation)
            ];
            buildInputs = [
              pkgs.elfutils # libelf
              pkgs.zlib # zlib
              pkgs.libbpf # libbpf
            ];

            # libbpf-cargo needs unwrapped clang for BPF target
            CLANG = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
          };

          # Build only the cargo dependencies — cached across rebuilds
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          ociIntakeArtifacts = craneLib.buildDepsOnly (
            commonArgs
            // {
              pname = "chaoscontrol-oci-intake-deps";
              cargoExtraArgs = "-p chaoscontrol-evidence --bin oci-intake";
            }
          );
          guestDeterminismGateArtifacts = craneLib.buildDepsOnly (
            commonArgs
            // {
              pname = "chaoscontrol-guest-determinism-gate-deps";
              cargoExtraArgs = "-p chaoscontrol-evidence --bin guest-determinism-gate";
            }
          );
          spacewasmMoltenAbiDifferentialArtifacts = craneLib.buildDepsOnly (
            commonArgs
            // {
              pname = "chaoscontrol-spacewasm-molten-abi-differential-deps";
              cargoExtraArgs = "-p chaoscontrol-wasm-differential --features full-abi-wasmtime --bin spacewasm-molten-abi-differential";
            }
          );

          # Build the full workspace
          # doCheck = false — tests run via checks.tests instead.
          chaoscontrol = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoExtraArgs = "--workspace --bins";
              doCheck = false;
            }
          );

          ociIntake = craneLib.buildPackage (
            commonArgs
            // {
              pname = "chaoscontrol-oci-intake";
              cargoArtifacts = ociIntakeArtifacts;
              cargoExtraArgs = "-p chaoscontrol-evidence --bin oci-intake";
              doCheck = false;
              doNotPostBuildInstallCargoBinaries = true;
              installPhaseCommand = ''
                mkdir -p $out/bin
                cp target/release/oci-intake $out/bin/
              '';
            }
          );
          guestDeterminismGate = craneLib.buildPackage (
            commonArgs
            // {
              pname = "chaoscontrol-guest-determinism-gate";
              cargoArtifacts = guestDeterminismGateArtifacts;
              cargoExtraArgs = "-p chaoscontrol-evidence --bin guest-determinism-gate";
              doCheck = false;
              doNotPostBuildInstallCargoBinaries = true;
              installPhaseCommand = ''
                mkdir -p $out/bin
                cp target/release/guest-determinism-gate $out/bin/
              '';
            }
          );

          # The per-case full Molten ABI differential (`PROBE MODULE INPUT REPORT`).
          spacewasmMoltenAbiDifferential = craneLib.buildPackage (
            commonArgs
            // {
              pname = "chaoscontrol-spacewasm-molten-abi-differential";
              cargoArtifacts = spacewasmMoltenAbiDifferentialArtifacts;
              cargoExtraArgs = "-p chaoscontrol-wasm-differential --features full-abi-wasmtime --bin spacewasm-molten-abi-differential";
              doCheck = false;
              doNotPostBuildInstallCargoBinaries = true;
              installPhaseCommand = ''
                mkdir -p $out/bin
                cp target/release/spacewasm-molten-abi-differential $out/bin/
              '';
            }
          );

          # Build one ChaosControl-owned SpaceWasm example offline from a Mantle
          # bundle's exact source archive and vendor closure.
          mkSpacewasmProbe =
            {
              pname,
              bundle,
              toolchain,
              source,
              example,
              binary,
            }:
            pkgs.runCommand pname
              {
                nativeBuildInputs = [
                  toolchain
                  pkgs.b3sum
                  pkgs.gnutar
                  pkgs.gzip
                ];
              }
              ''
                set -eu
                export CARGO_HOME="$TMPDIR/cargo-home"
                export CARGO_NET_OFFLINE=true
                export CARGO_TARGET_DIR="$TMPDIR/target"
                sourceRoot="$TMPDIR/spacewasm-source"
                vendorRoot="$TMPDIR/vendor"
                archive=${bundle}/source/spacewasm-e24cf09355a90497148eb5029fdb8e3400bd63e3.tar.gz
                test "$(b3sum --no-names "$archive")" = \
                  0db57636fb83a8c47f0c55601236cab648dd5edfdd2567cae0619aa74b8c4da3
                mkdir -p "$CARGO_HOME" "$sourceRoot" "$vendorRoot"
                tar -xzf "$archive" --strip-components=1 -C "$sourceRoot"
                tar -xf ${bundle}/dependencies/vendor.tar -C "$vendorRoot"
                mkdir -p "$sourceRoot/.cargo" "$sourceRoot/examples"
                cat > "$sourceRoot/.cargo/config.toml" <<EOF
                [source.crates-io]
                replace-with = "vendored-sources"

                [source.vendored-sources]
                directory = "$vendorRoot"

                [net]
                offline = true
                EOF
                cp ${./tools/spacewasm-probe-allocator.rs} "$sourceRoot/examples/spacewasm-probe-allocator.rs"
                cp ${source} "$sourceRoot/examples/${example}.rs"
                cd "$sourceRoot"
                cargo build --locked --offline --release --no-default-features --example ${example}
                mkdir -p "$out/bin"
                cp "$CARGO_TARGET_DIR/release/examples/${example}" "$out/bin/${binary}"
              '';

          mantleSpacewasmBundle = mantle.packages.${system}.spacewasm-reference-bundle;
          mantleSpacewasmToolchain = mantle.packages.${system}.spacewasm-reference-rust-toolchain;
          spacewasmResumeProbe = mkSpacewasmProbe {
            pname = "chaoscontrol-spacewasm-resume-probe";
            bundle = mantleSpacewasmBundle;
            toolchain = mantleSpacewasmToolchain;
            source = ./tools/spacewasm-resume-probe.rs;
            example = "chaoscontrol_spacewasm_resume_probe";
            binary = "spacewasm-resume-probe";
          };

          moltenAbiBundle = mantle-molten-abi.packages.${system}.spacewasm-reference-bundle;
          moltenAbiBundler = mantle-molten-abi.packages.${system}.spacewasm-reference-bundler;
          # The consumer-owned SpaceWasm full-ABI host, from the published bundle.
          spacewasmMoltenAbiProbe = mkSpacewasmProbe {
            pname = "chaoscontrol-spacewasm-molten-abi-probe";
            bundle = moltenAbiBundle;
            toolchain = mantle-molten-abi.packages.${system}.spacewasm-reference-rust-toolchain;
            source = ./tools/spacewasm-molten-abi-probe.rs;
            example = "chaoscontrol_spacewasm_molten_abi_probe";
            binary = "spacewasm-molten-abi-probe";
          };

          # --- Guest binary builds (musl static) ---

          muslCommonArgs = {
            inherit src;
            strictDeps = true;
            pname = "chaoscontrol-guest";
            version = "0.1.0";

            CARGO_BUILD_TARGET = "x86_64-unknown-linux-musl";
            CARGO_BUILD_RUSTFLAGS = "-C target-feature=+crt-static";

            nativeBuildInputs = [
              pkgs.pkg-config
              muslCC
            ];
            buildInputs = [ ];

            # Disable BPF build script (not needed for guests)
            CLANG = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
          };

          muslCargoArtifacts = muslCraneLib.buildDepsOnly (
            muslCommonArgs
            // {
              # Only build deps for guest crates — avoids libbpf-sys
              # (chaoscontrol-trace needs libbpf, guests don't)
              cargoExtraArgs = builtins.concatStringsSep " " [
                "--target x86_64-unknown-linux-musl"
                "-p chaoscontrol-guest"
                "-p chaoscontrol-guest-determinism-probe"
                "-p chaoscontrol-raft-guest"
                "-p chaoscontrol-net-guest"
                "-p chaoscontrol-rust-workload-guest"
                "-p chaoscontrol-molten-guest"
                "-p chaoscontrol-molten-cohort-guest"
              ];
            }
          );

          # Build a single guest crate from the workspace
          mkGuestPackage =
            {
              pname,
              cargoExtraArgs ? "-p ${pname}",
              installPhaseCommand ? null,
              doNotPostBuildInstallCargoBinaries ? false,
            }:
            muslCraneLib.buildPackage (
              muslCommonArgs
              // {
                inherit pname doNotPostBuildInstallCargoBinaries;
                cargoArtifacts = muslCargoArtifacts;
                cargoExtraArgs = "${cargoExtraArgs} --target x86_64-unknown-linux-musl";
              }
              // pkgs.lib.optionalAttrs (installPhaseCommand != null) {
                inherit installPhaseCommand;
              }
            );

          guest-sdk = mkGuestPackage {
            pname = "chaoscontrol-guest";
            doNotPostBuildInstallCargoBinaries = true;
            installPhaseCommand = ''
              mkdir -p $out/bin
              cp target/x86_64-unknown-linux-musl/release/chaoscontrol-guest $out/bin/
            '';
          };
          guest-determinism-probe = mkGuestPackage {
            pname = "chaoscontrol-guest-determinism-probe";
            doNotPostBuildInstallCargoBinaries = true;
            installPhaseCommand = ''
              mkdir -p $out/bin
              cp target/x86_64-unknown-linux-musl/release/chaoscontrol-guest-determinism-probe \
                $out/bin/
            '';
          };
          guest-raft = mkGuestPackage { pname = "chaoscontrol-raft-guest"; };
          guest-net = mkGuestPackage { pname = "chaoscontrol-net-guest"; };
          guest-redb = mkGuestPackage { pname = "chaoscontrol-redb-guest"; };
          guest-rust-workload = mkGuestPackage { pname = "chaoscontrol-rust-workload-guest"; };
          guest-molten = mkGuestPackage {
            pname = "chaoscontrol-molten-guest";
            cargoExtraArgs = "-p chaoscontrol-molten-guest --bin chaoscontrol-molten-guest";
            doNotPostBuildInstallCargoBinaries = true;
            installPhaseCommand = ''
              mkdir -p $out/bin
              cp target/x86_64-unknown-linux-musl/release/chaoscontrol-molten-guest $out/bin/
            '';
          };
          guest-onixos-cohort = mkGuestPackage {
            pname = "chaoscontrol-onixos-cohort-guest";
            cargoExtraArgs = "-p chaoscontrol-molten-guest --bin chaoscontrol-onixos-cohort-guest";
            doNotPostBuildInstallCargoBinaries = true;
            installPhaseCommand = ''
              mkdir -p $out/bin
              cp target/x86_64-unknown-linux-musl/release/chaoscontrol-onixos-cohort-guest $out/bin/
            '';
          };
          guest-molten-cohort = mkGuestPackage { pname = "chaoscontrol-molten-cohort-guest"; };
          guest-supervisor = mkGuestPackage {
            pname = "chaoscontrol-sdk";
            cargoExtraArgs = "-p chaoscontrol-sdk --bin chaoscontrol-guest-supervisor";
            doNotPostBuildInstallCargoBinaries = true;
            installPhaseCommand = ''
              mkdir -p $out/bin
              cp target/x86_64-unknown-linux-musl/release/chaoscontrol-guest-supervisor $out/bin/
            '';
          };

          # --- Initrd builder ---

          mkChaosInitrd =
            {
              init, # guest binary derivation (must have bin/<name>)
              name ? "chaoscontrol-initrd",
              extraDirs ? [
                "dev"
                "proc"
                "sys"
                "sys/kernel/debug"
              ],
            }:
            pkgs.runCommand name
              {
                nativeBuildInputs = [ pkgs.cpio ];
              }
              ''
                mkdir -p root
                for d in ${pkgs.lib.concatStringsSep " " extraDirs}; do
                  mkdir -p "root/$d"
                done
                cp ${init}/bin/* root/init
                chmod +x root/init
                (cd root && find . -print0 | cpio --null -o -H newc --quiet) | gzip -9 > $out
              '';

          initrd-sdk = mkChaosInitrd {
            init = guest-sdk;
            name = "chaoscontrol-initrd-sdk";
          };
          initrd-determinism-probe = mkChaosInitrd {
            init = guest-determinism-probe;
            name = "chaoscontrol-initrd-determinism-probe";
          };
          initrd-raft = mkChaosInitrd {
            init = guest-raft;
            name = "chaoscontrol-initrd-raft";
          };
          initrd-net = mkChaosInitrd {
            init = guest-net;
            name = "chaoscontrol-initrd-net";
          };
          initrd-redb = mkChaosInitrd {
            init = guest-redb;
            name = "chaoscontrol-initrd-redb";
            extraDirs = [
              "dev"
              "proc"
              "sys"
              "sys/kernel/debug"
              "data"
            ];
          };
          initrd-rust-workload = mkChaosInitrd {
            init = guest-rust-workload;
            name = "chaoscontrol-initrd-rust-workload";
          };
          initrd-multiprocess =
            pkgs.runCommand "chaoscontrol-initrd-multiprocess"
              {
                nativeBuildInputs = [ pkgs.cpio ];
              }
              ''
                mkdir -p root/{dev,proc,sys,sys/kernel/debug,etc/chaoscontrol,data,run}
                cp ${guest-supervisor}/bin/chaoscontrol-guest-supervisor root/init
                cp ${./contracts/guest-processes/fixtures/valid/cooperating-processes.json} \
                  root/etc/chaoscontrol/process-manifest.json
                chmod +x root/init
                (cd root && find . -print0 | cpio --null -o -H newc --quiet) | gzip -9 > $out
              '';

          # Reviewed observation policy binds the exact built supervisor, never a
          # placeholder executable identity. The host consumes the same allowlist.
          debugObservationBundle =
            pkgs.runCommand "chaoscontrol-debug-observation-bundle"
              {
                nativeBuildInputs = [
                  pkgs.cpio
                  pkgs.nickel
                  pkgs.b3sum
                  pkgs.jq
                ];
              }
              ''
                mkdir -p root/{dev,proc,sys,sys/kernel/debug,etc/chaoscontrol,data,run}
                cp ${guest-supervisor}/bin/chaoscontrol-guest-supervisor root/init
                chmod +x root/init
                cp ${./contracts/guest-processes/fixtures/valid/cooperating-processes.json} \
                  root/etc/chaoscontrol/process-manifest.json
                b3sum --raw root/init | od -An -v -tu1 \
                  | jq -Rs '[scan("[0-9]+") | tonumber]' > digest.json
                printf '{ executable_blake3 = import "%s/digest.json" }\n' "$PWD" > binding.ncl
                nickel export --format json \
                  ${./contracts}/debug-query-workspace/examples/shared-state-observation.ncl binding.ncl \
                  --apply-contract ${./contracts}/debug-query-workspace/observation-profile.ncl > profile.json
                jq '[.]' profile.json > root/etc/chaoscontrol/observation-profiles.json
                mkdir -p "$out"
                cp root/etc/chaoscontrol/observation-profiles.json "$out/observation-profiles.json"
                cp profile.json "$out/profile.json"
                (cd root && find . -print0 | cpio --null -o -H newc --quiet) | gzip -9 > "$out/initrd"
              '';

          # --- Disk image builder ---

          redb-disk-image =
            pkgs.runCommand "redb-disk-image"
              {
                nativeBuildInputs = [ pkgs.e2fsprogs ];
              }
              ''
                dd if=/dev/zero of=$out bs=1M count=64
                mkfs.ext4 -F -q $out
              '';

          # Reviewed per-VM data device for the Molten cohort. Every VM gets its
          # own copy-on-write view of this empty ext4 image; the guest wrapper
          # mounts it at /var/lib/molten-cohort for Redb and endpoint state.
          moltenCohortDiskMiB = 256;
          molten-cohort-disk-image =
            pkgs.runCommand "molten-cohort-disk-image"
              {
                nativeBuildInputs = [ pkgs.e2fsprogs ];
              }
              ''
                dd if=/dev/zero of=$out bs=1M count=${toString moltenCohortDiskMiB}
                mkfs.ext4 -F -q -E root_owner=0:0 $out
              '';

          # Kernel TCP and data-device probe initrd: same wrapper, no node.
          initrd-molten-cohort-probe = import ./nix/molten-cohort-initrd.nix {
            inherit pkgs;
            wrapper = guest-molten-cohort;
            launch = ./fixtures/molten-cohort/probe-launch.json;
            name = "chaoscontrol-initrd-molten-cohort-probe";
          };

          # Node-mode wrapper archive. `scripts/molten-cohort-campaign` prepends
          # the per-campaign cohort input and Aspen's guest image to it.
          initrd-molten-cohort-node = import ./nix/molten-cohort-initrd.nix {
            inherit pkgs;
            wrapper = guest-molten-cohort;
            launch = ./fixtures/molten-cohort/node-launch.json;
            name = "chaoscontrol-initrd-molten-cohort-node";
          };

          # Per-VM data device for the 3-node OnixOS fleet cohort. Every VM gets
          # its own copy-on-write view of this empty ext4 image for Kiln, Mantle
          # CAS, and GRUB trial-boot generation state.
          onixosFleetCohortDiskMiB = 256;
          onixos-fleet-cohort-disk-image =
            pkgs.runCommand "onixos-fleet-cohort-disk-image"
              {
                nativeBuildInputs = [ pkgs.e2fsprogs ];
              }
              ''
                dd if=/dev/zero of=$out bs=1M count=${toString onixosFleetCohortDiskMiB}
                mkfs.ext4 -F -q -E root_owner=0:0 $out
              '';

          # Initrd for the 6-assertion OnixOS 3-node fleet cohort guest probe.
          initrd-onixos-fleet-cohort = mkChaosInitrd {
            init = guest-onixos-cohort;
            name = "chaoscontrol-initrd-onixos-fleet-cohort";
            extraDirs = [
              "dev"
              "proc"
              "sys"
              "sys/kernel/debug"
              "etc/onixos-cohort"
              "run"
              "root"
              "tmp"
              "var/lib/onixos-cohort"
            ];
          };

          # --- Kernel builder ---

          # Opt-in hardening allowlist for the guest kernel. The default kernel
          # keeps the upstream/defconfig surface; this profile follows the
          # reviewed Capsem comparison (docs/capsem-comparison.md) without
          # changing any existing kernel or check.
          hardenedKernelBase =
            with pkgs.lib.kernel;
            {
              # Additive hardening that does not fight the nixpkgs common
              # config. Whole-subsystem removals (MODULES, BPF/IO_URING,
              # debugfs, kallsyms, legacy ABI) need an allnoconfig base, which
              # is tracked separately and deliberately not attempted here.
              MAGIC_SYSRQ = no;
              LEGACY_PTYS = no;
              DEVPORT = no;
              INIT_ON_ALLOC_DEFAULT_ON = yes;
              SLAB_FREELIST_RANDOM = yes;
              SLAB_FREELIST_HARDENED = yes;
              SHUFFLE_PAGE_ALLOCATOR = yes;
              HARDENED_USERCOPY = yes;
              STRICT_KERNEL_RWX = yes;
              VMAP_STACK = yes;
              RANDOMIZE_BASE = yes;
              STACKPROTECTOR = yes;
              STACKPROTECTOR_STRONG = yes;
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isx86_64 {
              MITIGATION_PAGE_TABLE_ISOLATION = yes;
              MITIGATION_RETPOLINE = yes;
              RANDOMIZE_MEMORY = yes;
            };

          hardenedKernelConfig = pkgs.lib.mapAttrs (_: value: pkgs.lib.mkForce value) hardenedKernelBase;

          # Minimal allnoconfig-based kernel. Unlike the additive profile above,
          # this starts from everything disabled and enables only the symbols the
          # VMM boot path needs, so modules, debugfs, kallsyms, BPF, io_uring,
          # userfaultfd and legacy ABI are genuinely absent.
          hardenedMinimalKernelConfig =
            pkgs.runCommand "chaoscontrol-minimal-kernel-config"
              {
                nativeBuildInputs = with pkgs; [
                  bc
                  bison
                  flex
                  openssl
                  perl
                  gnumake
                  gcc
                  binutils
                  pkg-config
                  gnutar
                  xz
                ];
              }
              ''
                mkdir src
                tar -xf ${pkgs.linuxPackages_latest.kernel.src} --strip-components=1 -C src
                chmod -R u+w src
                cd src
                patchShebangs --build scripts
                make -s ARCH=x86_64 allnoconfig
                ./scripts/config --file .config \
                  --enable 64BIT --enable X86_64 --enable SMP \
                  --enable PRINTK --enable TTY --enable SERIAL_8250 \
                  --enable SERIAL_8250_CONSOLE --enable SERIAL_CORE \
                  --enable SERIAL_CORE_CONSOLE \
                  --enable BLK_DEV_INITRD --enable RD_GZIP --enable RD_CPIO \
                  --enable BINFMT_ELF --enable BINFMT_SCRIPT \
                  --enable DEVTMPFS --enable DEVTMPFS_MOUNT --enable TMPFS \
                  --enable PROC_FS --enable SYSFS --enable FUTEX \
                  --enable EPOLL --enable EVENTFD --enable SIGNALFD \
                  --enable UNIX --enable MULTIUSER \
                  --enable VIRTIO_MENU --enable VIRTIO --enable VIRTIO_MMIO \
                  --enable VIRTIO_MMIO_CMDLINE_DEVICES --enable VIRTIO_BLK \
                  --enable EXT4_FS --enable CRC32 \
                  --enable BLK_DEV --enable BLOCK \
                  --enable NO_HZ_COMMON --enable NO_HZ_IDLE \
                  --enable X86_IOPL_IOPERM \
                  --enable EXPERT \
                  --enable INIT_ON_ALLOC_DEFAULT_ON --enable VMAP_STACK \
                  --enable RANDOMIZE_BASE --enable STRICT_KERNEL_RWX \
                  --disable KALLSYMS --disable KALLSYMS_ALL \
                  --disable IO_URING --disable BPF_SYSCALL \
                  --disable DEBUG_FS --disable COMPAT --disable IA32_EMULATION
                make -s ARCH=x86_64 olddefconfig
                cp .config $out
              '';

          minimalBootInitrd =
            pkgs.runCommand "chaoscontrol-minimal-boot-initrd"
              {
                nativeBuildInputs = [
                  pkgs.cpio
                  pkgs.gzip
                ];
              }
              ''
                mkdir -p root
                cp ${pkgs.pkgsStatic.busybox}/bin/busybox root/busybox
                chmod 0755 root/busybox
                cat > root/init <<'INIT'
                #!/busybox sh
                /busybox mount -t proc proc /proc
                /busybox mount -t sysfs sysfs /sys
                /busybox mount -t devtmpfs devtmpfs /dev
                echo minimal-boot-ok
                /busybox poweroff -f
                INIT
                chmod 0755 root/init
                cd root
                find . -print0 | cpio --null -o -H newc \
                  | gzip -9 > $out
              '';

          hardenedMinimalKernel =
            (pkgs.linuxManualConfig {
              inherit (pkgs.linuxPackages_latest.kernel) src version modDirVersion;
              configfile = hardenedMinimalKernelConfig;
              allowImportFromDerivation = true;
              kernelPatches = [
                {
                  name = "runtime-tsc-capability";
                  patch = ./nix/linux-runtime-tsc-capability.patch;
                }
                {
                  name = "ftrace-offset-validation";
                  patch = ./nix/linux-ftrace-offset-validation.patch;
                }
              ];
            }).overrideAttrs
              (old: {
                # A non-modular manual kernel installs only bzImage; keep the ELF
                # vmlinux that ChaosControl's loader needs.
                postInstall = (old.postInstall or "") + ''
                  cp vmlinux $out/vmlinux
                '';
              });

          mkKernel =
            {
              virtioBlk ? true,
              virtioNet ? false,
              kcov ? false,
              hardening ? false,
              extraConfig ? { },
            }:
            let
              cfg =
                with pkgs.lib.kernel;
                (pkgs.lib.optionalAttrs (virtioBlk || virtioNet) {
                  VIRTIO = yes;
                  VIRTIO_MMIO = yes;
                })
                // (pkgs.lib.optionalAttrs virtioBlk {
                  VIRTIO_BLK = yes;
                  EXT4_FS = yes;
                })
                // (pkgs.lib.optionalAttrs virtioNet {
                  VIRTIO_NET = yes;
                  PACKET = yes;
                })
                // (pkgs.lib.optionalAttrs kcov {
                  KCOV = yes;
                  KCOV_INSTRUMENT_ALL = yes;
                  KCOV_ENABLE_COMPARISONS = yes;
                  DEBUG_FS = yes;
                })
                // (pkgs.lib.optionalAttrs hardening hardenedKernelConfig)
                // extraConfig;
              kernel = pkgs.linuxPackages_latest.kernel.override (original: {
                structuredExtraConfig = cfg;
                kernelPatches = (original.kernelPatches or [ ]) ++ [
                  {
                    name = "runtime-tsc-capability";
                    patch = ./nix/linux-runtime-tsc-capability.patch;
                  }
                  {
                    name = "ftrace-offset-validation";
                    patch = ./nix/linux-ftrace-offset-validation.patch;
                  }
                ];
              });
            in
            kernel;

          mkChaosKernel =
            {
              virtioBlk ? true,
              virtioNet ? false,
              kcov ? false,
              hardening ? false,
              extraConfig ? { },
            }:
            let
              kernel = mkKernel {
                inherit
                  virtioBlk
                  virtioNet
                  kcov
                  hardening
                  extraConfig
                  ;
              };
            in
            pkgs.runCommand "chaoscontrol-vmlinux" { } ''
              mkdir -p $out
              # Guest artifacts are hashed through a no-follow capability. Copy
              # the kernel bytes so the output leaf is a regular file rather
              # than a symlink into the kernel's dev output.
              cp --dereference ${kernel.dev}/vmlinux $out/vmlinux
              chmod 0444 $out/vmlinux
            '';
          # --- Accepted snapshot-backed replay dogfood wrappers ---

          defaultSnapshotProbeFailAfterValues = [
            25
            30
            35
            20
            40
          ];

          mkAcceptedSnapshotVerdictDogfood =
            {
              name,
              workload,
              kernel,
              initrd,
              assertionId,
              cmdlineTemplate,
              vms,
              rounds,
              branches,
              ticks,
              memoryMb,
              cohortProfile,
              evidencePrefix,
              runTimeout,
              exportTimeout,
              replayTimeout,
              failAfterValues ? defaultSnapshotProbeFailAfterValues,
              maxAttempts ? null,
              expectation ? null,
              diskImage ? null,
            }:
            let
              args = [
                "--workload"
                workload
                "--cohort"
                "${./contracts/fresh-workload-proofs/cohort.json}"
                "--evidence-prefix"
                evidencePrefix
                "--run-timeout"
                (toString runTimeout)
                "--export-timeout"
                (toString exportTimeout)
                "--repro-timeout"
                (toString replayTimeout)
                "--explore"
                "${chaoscontrol}/bin/chaoscontrol-explore"
                "--kernel"
                "${kernel}/vmlinux"
                "--initrd"
                "${initrd}"
              ]
              ++ pkgs.lib.optionals (diskImage != null) [
                "--disk-image"
                "${diskImage}"
              ]
              ++ [
                "--assertion-id"
                (toString assertionId)
                "--cmdline-template"
                cmdlineTemplate
                "--vms"
                (toString vms)
                "--rounds"
                (toString rounds)
                "--branches"
                (toString branches)
                "--ticks"
                (toString ticks)
                "--memory-mb"
                (toString memoryMb)
                "--fail-after-values"
                (pkgs.lib.concatMapStringsSep "," toString failAfterValues)
              ]
              ++ pkgs.lib.optionals (maxAttempts != null) [
                "--max-attempts"
                (toString maxAttempts)
              ];
            in
            pkgs.writeShellApplication {
              inherit name;
              runtimeInputs = [
                chaoscontrol
                pkgs.coreutils
              ];
              text = ''
                exec accepted-snapshot-verdict-dogfood ${pkgs.lib.escapeShellArgs args} "$@"
              '';
            };

          acceptedVerdictDogfoodExpectations = builtins.fromJSON (
            builtins.readFile ./dogfood-results/accepted-dogfood-expectations.json
          );
          acceptedVerdictDogfoodExpectationWorkloads = acceptedVerdictDogfoodExpectations.workloads;
          freshWorkloadProofCohort = builtins.fromJSON (
            builtins.readFile ./contracts/fresh-workload-proofs/cohort.json
          );
          freshWorkloadProofProfiles = builtins.listToAttrs (
            map (profile: {
              name = profile.workload;
              value = profile;
            }) freshWorkloadProofCohort.workloads
          );

          acceptedVerdictDogfoodWorkloads = {
            raft =
              let
                profile = freshWorkloadProofProfiles.raft;
              in
              {
                name = "raft-accepted-verdict-dogfood";
                workload = profile.workload;
                kernel = mkChaosKernel { virtioNet = true; };
                initrd = initrd-raft;
                assertionId = profile.assertion.compatibility_id;
                cmdlineTemplate = profile.cmdline_template;
                vms = profile.bounds.vms;
                rounds = profile.bounds.rounds;
                branches = profile.bounds.branches;
                ticks = profile.bounds.ticks;
                memoryMb = profile.bounds.memory_mib;
                runTimeout = profile.bounds.run_timeout_seconds;
                exportTimeout = profile.bounds.export_timeout_seconds;
                replayTimeout = profile.bounds.replay_timeout_seconds;
                cohortProfile = profile;
                evidencePrefix = "dogfood-results/raft-fresh-v2-proof-20260809";
                failAfterValues = [ profile.bounds.snapshot_probe_fail_after ];
                maxAttempts = profile.bounds.max_attempts;
                expectation = acceptedVerdictDogfoodExpectationWorkloads.raft;
              };
            redb =
              let
                profile = freshWorkloadProofProfiles.redb;
              in
              {
                name = "redb-accepted-verdict-dogfood";
                workload = profile.workload;
                kernel = mkChaosKernel { };
                initrd = initrd-redb;
                diskImage = redb-disk-image;
                assertionId = profile.assertion.compatibility_id;
                cmdlineTemplate = profile.cmdline_template;
                vms = profile.bounds.vms;
                rounds = profile.bounds.rounds;
                branches = profile.bounds.branches;
                ticks = profile.bounds.ticks;
                memoryMb = profile.bounds.memory_mib;
                runTimeout = profile.bounds.run_timeout_seconds;
                exportTimeout = profile.bounds.export_timeout_seconds;
                replayTimeout = profile.bounds.replay_timeout_seconds;
                cohortProfile = profile;
                evidencePrefix = "dogfood-results/redb-fresh-v2-proof-20260809";
                failAfterValues = [ profile.bounds.snapshot_probe_fail_after ];
                maxAttempts = profile.bounds.max_attempts;
                expectation = acceptedVerdictDogfoodExpectationWorkloads.redb;
              };
            net =
              let
                profile = freshWorkloadProofProfiles.net;
              in
              {
                name = "net-accepted-verdict-dogfood";
                workload = profile.workload;
                kernel = mkChaosKernel { virtioNet = true; };
                initrd = initrd-net;
                assertionId = profile.assertion.compatibility_id;
                cmdlineTemplate = profile.cmdline_template;
                vms = profile.bounds.vms;
                rounds = profile.bounds.rounds;
                branches = profile.bounds.branches;
                ticks = profile.bounds.ticks;
                memoryMb = profile.bounds.memory_mib;
                runTimeout = profile.bounds.run_timeout_seconds;
                exportTimeout = profile.bounds.export_timeout_seconds;
                replayTimeout = profile.bounds.replay_timeout_seconds;
                cohortProfile = profile;
                evidencePrefix = "dogfood-results/net-fresh-v2-proof-20260809";
                failAfterValues = [ profile.bounds.snapshot_probe_fail_after ];
                maxAttempts = profile.bounds.max_attempts;
                expectation = acceptedVerdictDogfoodExpectationWorkloads.net;
              };
            rust-workload =
              let
                profile = freshWorkloadProofProfiles."rust-workload";
              in
              {
                name = "rust-workload-accepted-verdict-dogfood";
                workload = profile.workload;
                kernel = mkChaosKernel { kcov = true; };
                initrd = initrd-rust-workload;
                assertionId = profile.assertion.compatibility_id;
                cmdlineTemplate = profile.cmdline_template;
                vms = profile.bounds.vms;
                rounds = profile.bounds.rounds;
                branches = profile.bounds.branches;
                ticks = profile.bounds.ticks;
                memoryMb = profile.bounds.memory_mib;
                runTimeout = profile.bounds.run_timeout_seconds;
                exportTimeout = profile.bounds.export_timeout_seconds;
                replayTimeout = profile.bounds.replay_timeout_seconds;
                cohortProfile = profile;
                evidencePrefix = "dogfood-results/rust-workload-fresh-v2-proof-20260809";
                failAfterValues = [ profile.bounds.snapshot_probe_fail_after ];
                maxAttempts = profile.bounds.max_attempts;
                expectation = acceptedVerdictDogfoodExpectationWorkloads."rust-workload";
              };
          };

          acceptedVerdictDogfood = pkgs.lib.mapAttrs (
            _: cfg: mkAcceptedSnapshotVerdictDogfood cfg
          ) acceptedVerdictDogfoodWorkloads;

          acceptedVerdictDogfoodConfig = pkgs.writeText "accepted-verdict-dogfood-config.json" (
            builtins.toJSON (
              pkgs.lib.mapAttrs (_: cfg: {
                workload = cfg.workload;
                assertion_id = cfg.assertionId;
                cmdline_template = cfg.cmdlineTemplate;
                fail_after_values = cfg.failAfterValues or defaultSnapshotProbeFailAfterValues;
                max_attempts = cfg.maxAttempts or null;
                expectation = cfg.expectation or null;
              }) acceptedVerdictDogfoodWorkloads
            )
          );

          vmDeterminismDrift = pkgs.writeShellApplication {
            name = "vm-determinism-drift";
            runtimeInputs = [
              chaoscontrol
              pkgs.coreutils
            ];
            text = ''
              usage() {
                cat <<'EOF'
              usage: vm-determinism-drift [--out DIR] [--runs N] [-- DETERMINISM_STRESS_ARGS...]

              Runs the bounded operator VM determinism drift gate with the current
              hide-tsc clock profile across the single-VM and controller cases. The
              default writes a JSON receipt and dlogs under
              ./dogfood-results/vm-determinism-drift-latest/. Extra arguments after
              -- are forwarded to determinism_stress.
              EOF
              }

              out="./dogfood-results/vm-determinism-drift-latest"
              runs="5"
              extra_args=()
              while [ "$#" -gt 0 ]; do
                case "$1" in
                  -h|--help)
                    usage
                    exit 0
                    ;;
                  --out)
                    if [ "$#" -lt 2 ]; then
                      echo "--out requires a directory" >&2
                      exit 2
                    fi
                    out="$2"
                    shift 2
                    ;;
                  --runs)
                    if [ "$#" -lt 2 ]; then
                      echo "--runs requires a count" >&2
                      exit 2
                    fi
                    runs="$2"
                    shift 2
                    ;;
                  --)
                    shift
                    extra_args=("$@")
                    break
                    ;;
                  *)
                    echo "unknown argument: $1" >&2
                    usage >&2
                    exit 2
                    ;;
                esac
              done

              mkdir -p "$out"
              determinism_stress \
                ${mkChaosKernel { }}/vmlinux \
                ${initrd-rust-workload} \
                "$runs" \
                --single-clock-profile hide-tsc \
                --receipt "$out/receipt.json" \
                --dlog-dir "$out/dlogs" \
                "''${extra_args[@]}"
              printf 'vm determinism drift receipt: %s\n' "$out/receipt.json"
            '';
          };

          vmDeterminismMatrix = pkgs.writeShellApplication {
            name = "vm-determinism-matrix";
            runtimeInputs = [
              chaoscontrol
              pkgs.coreutils
            ];
            text = ''
              usage() {
                cat <<'EOF'
              usage: vm-determinism-matrix [--out DIR] [--runs N] [-- DETERMINISM_STRESS_ARGS...]

              Runs the bounded operator hide-tsc determinism matrix rail. The rail
              executes the existing determinism_stress cases and emits both the
              legacy drift receipt and the bounded profile-matrix receipt plus a
              concise summary under ./dogfood-results/vm-determinism-matrix-latest/.
              EOF
              }

              out="./dogfood-results/vm-determinism-matrix-latest"
              runs="3"
              extra_args=()
              while [ "$#" -gt 0 ]; do
                case "$1" in
                  -h|--help)
                    usage
                    exit 0
                    ;;
                  --out)
                    if [ "$#" -lt 2 ]; then
                      echo "--out requires a directory" >&2
                      exit 2
                    fi
                    out="$2"
                    shift 2
                    ;;
                  --runs)
                    if [ "$#" -lt 2 ]; then
                      echo "--runs requires a count" >&2
                      exit 2
                    fi
                    runs="$2"
                    shift 2
                    ;;
                  --)
                    shift
                    extra_args=("$@")
                    break
                    ;;
                  *)
                    echo "unknown argument: $1" >&2
                    usage >&2
                    exit 2
                    ;;
                esac
              done

              mkdir -p "$out"
              determinism_stress \
                ${mkChaosKernel { }}/vmlinux \
                ${initrd-rust-workload} \
                "$runs" \
                --single-clock-profile hide-tsc \
                --receipt "$out/drift-receipt.json" \
                --matrix-receipt "$out/matrix-receipt.json" \
                --dlog-dir "$out/dlogs" \
                "''${extra_args[@]}"

              render-vm-determinism-matrix-summary \
                "$out/matrix-receipt.json" \
                "$out/summary.txt"
              printf 'vm determinism matrix receipt: %s\n' "$out/matrix-receipt.json"
              printf 'vm determinism matrix summary: %s\n' "$out/summary.txt"
            '';
          };

          replayReadiness = pkgs.writeShellApplication {
            name = "replay-readiness";
            runtimeInputs = [
              chaoscontrol
              pkgs.coreutils
              pkgs.nickel
            ];
            text = ''
              usage() {
                cat <<'EOF'
              usage: replay-readiness [--receipt PATH] [--dogfood raft|redb|net|rust-workload] [-- DOGFOOD_ARGS...]

              Runs committed replay readiness checks. With --receipt, writes a JSON
              operator receipt for CI/dashboard ingestion. With --dogfood, runs one
              selected accepted-verdict dogfood rail after checks pass. Selected dogfood
              is the slow KVM path and may build kernel/initrd/runtime artifacts if
              uncached.
              EOF
              }

              dogfood=""
              receipt=""
              dogfood_args=()
              while [ "$#" -gt 0 ]; do
                case "$1" in
                  -h|--help)
                    usage
                    exit 0
                    ;;
                  --receipt)
                    if [ "$#" -lt 2 ]; then
                      echo "--receipt requires a path" >&2
                      exit 2
                    fi
                    receipt="$2"
                    shift 2
                    ;;
                  --dogfood)
                    if [ "$#" -lt 2 ]; then
                      echo "--dogfood requires raft, redb, net, or rust-workload" >&2
                      exit 2
                    fi
                    dogfood="$2"
                    shift 2
                    ;;
                  --)
                    shift
                    dogfood_args=("$@")
                    break
                    ;;
                  *)
                    echo "unknown argument: $1" >&2
                    usage >&2
                    exit 2
                    ;;
                esac
              done

              started_at="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
              contract_registry_status="pending"
              evidence_contracts_status="pending"
              replay_proof_coverage_status="pending"
              readiness_promotion_status="pending"
              readiness_surface_drift_status="pending"
              readiness_report_status="pending"
              assertion_report_status="pending"
              assertion_promotion_status="pending"
              sdk_local_report_tracks_status="pending"
              sdk_assertion_quality_status="pending"
              consistency_fixtures_status="pending"
              artifact_sizes_status="pending"
              accepted_dogfood_config_status="pending"
              dogfood_status="skipped"
              dogfood_output=""
              dogfood_summary_json="null"
              invocation_cwd="$PWD"

              write_receipt() {
                local status="$1"
                local failed_phase="$2"
                local exit_code="$3"
                if [ -z "$receipt" ]; then
                  return 0
                fi
                mkdir -p "$(dirname "$receipt")"
                STATUS="$status" \
                FAILED_PHASE="$failed_phase" \
                EXIT_CODE="$exit_code" \
                STARTED_AT="$started_at" \
                FINISHED_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")" \
                DOGFOOD="$dogfood" \
                DOGFOOD_STATUS="$dogfood_status" \
                DOGFOOD_OUTPUT="$dogfood_output" \
                DOGFOOD_SUMMARY_JSON="$dogfood_summary_json" \
                CONTRACT_REGISTRY_STATUS="$contract_registry_status" \
                EVIDENCE_CONTRACTS_STATUS="$evidence_contracts_status" \
                REPLAY_PROOF_COVERAGE_STATUS="$replay_proof_coverage_status" \
                READINESS_PROMOTION_STATUS="$readiness_promotion_status" \
                READINESS_SURFACE_DRIFT_STATUS="$readiness_surface_drift_status" \
                READINESS_REPORT_STATUS="$readiness_report_status" \
                ASSERTION_REPORT_STATUS="$assertion_report_status" \
                ASSERTION_PROMOTION_STATUS="$assertion_promotion_status" \
                SDK_LOCAL_REPORT_TRACKS_STATUS="$sdk_local_report_tracks_status" \
                SDK_ASSERTION_QUALITY_STATUS="$sdk_assertion_quality_status" \
                CONSISTENCY_FIXTURES_STATUS="$consistency_fixtures_status" \
                ARTIFACT_SIZES_STATUS="$artifact_sizes_status" \
                ACCEPTED_DOGFOOD_CONFIG_STATUS="$accepted_dogfood_config_status" \
                DOGFOOD_EXPECTATIONS="${./dogfood-results/accepted-dogfood-expectations.json}" \
                materialize-replay-readiness-receipt "$receipt"
              }

              run_gate() {
                local name="$1"
                local status_var="$2"
                shift 2
                printf -v "$status_var" '%s' running
                if "$@"; then
                  printf -v "$status_var" '%s' pass
                else
                  rc=$?
                  printf -v "$status_var" '%s' fail
                  write_receipt failed "$name" "$rc"
                  exit "$rc"
                fi
              }

              prepare_dogfood_output() {
                if [ -z "$dogfood" ]; then
                  return 0
                fi
                local idx=0
                while [ "$idx" -lt "''${#dogfood_args[@]}" ]; do
                  case "''${dogfood_args[idx]}" in
                    --output)
                      next=$((idx + 1))
                      if [ "$next" -ge "''${#dogfood_args[@]}" ]; then
                        echo "--output requires a path" >&2
                        dogfood_status="fail"
                        write_receipt failed dogfood-selection 2
                        exit 2
                      fi
                      dogfood_output="''${dogfood_args[next]}"
                      case "$dogfood_output" in
                        /*) ;;
                        *)
                          dogfood_output="$invocation_cwd/$dogfood_output"
                          dogfood_args[next]="$dogfood_output"
                          ;;
                      esac
                      return 0
                      ;;
                    --output=*)
                      dogfood_output="''${dogfood_args[idx]#--output=}"
                      case "$dogfood_output" in
                        /*) ;;
                        *) dogfood_output="$invocation_cwd/$dogfood_output" ;;
                      esac
                      dogfood_args[idx]="--output=$dogfood_output"
                      return 0
                      ;;
                  esac
                  idx=$((idx + 1))
                done
                dogfood_output="$invocation_cwd/dogfood-results/replay-readiness-$dogfood-$(date -u +"%Y%m%d-%H%M%S")"
                dogfood_args=(--output "$dogfood_output" "''${dogfood_args[@]}")
              }

              capture_dogfood_summary() {
                if [ -z "$dogfood_output" ]; then
                  return 0
                fi
                if dogfood_summary_json="$(summarize-accepted-dogfood-output --json "$dogfood_output")"; then
                  summarize-accepted-dogfood-output "$dogfood_output"
                else
                  rc=$?
                  dogfood_summary_json="null"
                  return "$rc"
                fi
              }

              run_dogfood() {
                local runner="$1"
                dogfood_status="running"
                prepare_dogfood_output
                echo "dogfood output: $dogfood_output"
                if "$runner" "''${dogfood_args[@]}"; then
                  dogfood_status="pass"
                  capture_dogfood_summary || true
                  write_receipt passed "" 0
                else
                  rc=$?
                  dogfood_status="fail"
                  capture_dogfood_summary || true
                  write_receipt failed dogfood "$rc"
                  exit "$rc"
                fi
              }

              echo "== replay readiness: static checks =="
              cd ${self}
              run_gate contract-registry contract_registry_status check-contract-registry .
              run_gate evidence-contracts evidence_contracts_status check-evidence-contracts --root .
              run_gate replay-proof-coverage replay_proof_coverage_status check-replay-proof-coverage .
              run_gate readiness-promotion readiness_promotion_status check-readiness-promotion-gate --root .
              run_gate readiness-surface-drift readiness_surface_drift_status check-readiness-surface-drift .
              run_gate readiness-report readiness_report_status generate-replay-readiness-report --check .
              run_gate assertion-readiness-report assertion_report_status generate-assertion-readiness-report --check .
              run_gate assertion-readiness-boundary assertion_promotion_status check-assertion-readiness-boundary .
              run_gate sdk-local-report-tracks sdk_local_report_tracks_status check-sdk-local-report-tracks
              run_gate sdk-assertion-quality sdk_assertion_quality_status check-sdk-assertion-quality
              run_gate consistency-checker-fixtures consistency_fixtures_status check-consistency-fixtures .
              run_gate dogfood-artifact-sizes artifact_sizes_status check-dogfood-artifact-sizes
              run_gate accepted-dogfood-config accepted_dogfood_config_status check-accepted-dogfood-config --config ${acceptedVerdictDogfoodConfig} --expectations ${./dogfood-results/accepted-dogfood-expectations.json}
              echo "replay readiness checks passed"

              case "$dogfood" in
                "")
                  echo "no dogfood selected; pass --dogfood <workload> -- <args> for one slow KVM proof rail"
                  write_receipt passed "" 0
                  ;;
                raft)
                  run_dogfood ${acceptedVerdictDogfood.raft}/bin/raft-accepted-verdict-dogfood
                  ;;
                redb)
                  run_dogfood ${acceptedVerdictDogfood.redb}/bin/redb-accepted-verdict-dogfood
                  ;;
                net)
                  run_dogfood ${acceptedVerdictDogfood.net}/bin/net-accepted-verdict-dogfood
                  ;;
                rust-workload)
                  run_dogfood ${acceptedVerdictDogfood.rust-workload}/bin/rust-workload-accepted-verdict-dogfood
                  ;;
                *)
                  echo "unsupported dogfood workload: $dogfood" >&2
                  usage >&2
                  dogfood_status="fail"
                  write_receipt failed dogfood-selection 2
                  exit 2
                  ;;
              esac
            '';
          };

          scaffoldRustWorkload = pkgs.writeShellApplication {
            name = "scaffold-rust-workload";
            runtimeInputs = [
              chaoscontrol
              pkgs.coreutils
            ];
            text = ''
              usage() {
                echo "usage: scaffold-rust-workload DEST [WORKLOAD_NAME]" >&2
              }
              if [ "''${1:-}" = "-h" ] || [ "''${1:-}" = "--help" ]; then
                usage
                exit 0
              fi
              if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
                usage
                exit 2
              fi
              dest="$1"
              workload="''${2:-my-service}"
              if [ -e "$dest" ]; then
                echo "destination already exists: $dest" >&2
                exit 1
              fi
              CHAOSCONTROL_SCAFFOLD_TEMPLATE=${./docs/templates/rust-workload} \
                CHAOSCONTROL_SOURCE_ROOT=${self} \
                exec scaffold-rust-workload "$dest" "$workload"
            '';
          };

          freshRustWorkloadProof = pkgs.writeShellApplication {
            name = "fresh-rust-workload-proof";
            runtimeInputs = [
              pkgs.cargo
              pkgs.coreutils
              pkgs.rustc
              scaffoldRustWorkload
              acceptedVerdictDogfood.rust-workload
            ];
            text = ''
              usage() {
                cat <<'EOF'
              usage: fresh-rust-workload-proof --scaffold DIR --output DIR [--name NAME]

              Creates and builds a Rust workload scaffold, then runs the bounded
              downstream-shaped KVM snapshot/replay rail. The KVM result is a
              cohort-scoped onboarding classification, not proof for arbitrary
              scaffold code.
              EOF
              }

              scaffold=""
              output=""
              name="my-service"
              while [ "$#" -gt 0 ]; do
                case "$1" in
                  -h|--help)
                    usage
                    exit 0
                    ;;
                  --scaffold)
                    scaffold="$2"
                    shift 2
                    ;;
                  --output)
                    output="$2"
                    shift 2
                    ;;
                  --name)
                    name="$2"
                    shift 2
                    ;;
                  *)
                    echo "unknown argument: $1" >&2
                    usage >&2
                    exit 2
                    ;;
                esac
              done
              if [ -z "$scaffold" ] || [ -z "$output" ]; then
                usage >&2
                exit 2
              fi

              scaffold-rust-workload "$scaffold" "$name"
              cargo build --manifest-path "$scaffold/Cargo.toml"

              success_status=0
              no_bug_status=2
              set +e
              rust-workload-accepted-verdict-dogfood \
                --output "$output" \
                --evidence-prefix "$output"
              proof_status="$?"
              set -e
              case "$proof_status" in
                "$success_status")
                  echo "promotion classification: promoted-bounded"
                  echo "evidence: $output/accepted-snapshot-verdict-summary.json"
                  ;;
                "$no_bug_status")
                  echo "promotion classification: diagnostic-no-bug"
                  echo "evidence: $output/attempts-summary.json"
                  ;;
                *)
                  echo "promotion classification: blocked (rail exit $proof_status)" >&2
                  exit "$proof_status"
                  ;;
              esac
            '';
          };

          replayReadinessSummary = pkgs.writeShellApplication {
            name = "replay-readiness-summary";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-summary "$@"
            '';
          };

          replayReadinessDashboard = pkgs.writeShellApplication {
            name = "replay-readiness-dashboard";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-dashboard "$@"
            '';
          };

          replayReadinessTriage = pkgs.writeShellApplication {
            name = "replay-readiness-triage";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-triage "$@"
            '';
          };

          replayReadinessFleetIndex = pkgs.writeShellApplication {
            name = "replay-readiness-fleet-index";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-fleet-index "$@"
            '';
          };

          replayReadinessDecisionReceipt = pkgs.writeShellApplication {
            name = "replay-readiness-decision-receipt";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-decision-receipt "$@"
            '';
          };

          replayReadinessSchedulerReceipt = pkgs.writeShellApplication {
            name = "replay-readiness-scheduler-receipt";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-scheduler-receipt "$@"
            '';
          };

          inProcessSimulatorReceipt = pkgs.writeShellApplication {
            name = "in-process-simulator-receipt";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/in-process-simulator-receipt "$@"
            '';
          };

          localMultiHypervisorKvmSmoke = pkgs.writeShellApplication {
            name = "local-multi-hypervisor-kvm-smoke";
            runtimeInputs = [
              chaoscontrol
              replayReadiness
              replayReadinessSchedulerReceipt
            ];
            text = ''
              exec local-multi-hypervisor-kvm-smoke \
                --replay-readiness ${replayReadiness}/bin/replay-readiness \
                --scheduler-receipt ${replayReadinessSchedulerReceipt}/bin/replay-readiness-scheduler-receipt \
                "$@"
            '';
          };

          replayReadinessReadmeStatus = pkgs.writeShellApplication {
            name = "replay-readiness-readme-status";
            runtimeInputs = [ chaoscontrol ];
            text = ''
              exec ${chaoscontrol}/bin/replay-readiness-readme-status "$@"
            '';
          };

          # --- Simulation test runner ---

          mkChaosTest =
            {
              name,
              kernel, # output of mkChaosKernel ($out/vmlinux)
              initrd, # output of mkChaosInitrd (single .gz file)
              vms ? 3,
              rounds ? 50,
              branches ? 8,
              ticks ? 1000,
              seed ? 42,
              mode ? "hybrid",
              diskImage ? null,
              extraArgs ? "",
            }:
            pkgs.runCommand "chaoscontrol-test-${name}"
              {
                nativeBuildInputs = [ chaoscontrol ];
                requiredSystemFeatures = [ "kvm" ];
              }
              ''
                mkdir -p $out
                chaoscontrol-explore run \
                  --kernel ${kernel}/vmlinux \
                  --initrd ${initrd} \
                  --vms ${toString vms} \
                  --rounds ${toString rounds} \
                  --branches ${toString branches} \
                  --ticks ${toString ticks} \
                  --seed ${toString seed} \
                  --mode ${mode} \
                  ${pkgs.lib.optionalString (diskImage != null) "--disk-image ${diskImage}"} \
                  ${extraArgs} \
                  --output $out
              '';
        in
        {
          inherit
            pkgs
            craneLib
            src
            commonArgs
            cargoArtifacts
            chaoscontrol
            mkChaosInitrd
            mkChaosKernel
            mkChaosTest
            ;

          packages = {
            cargo-exact-revisions = cargoExactRevisions;
            debug-observation-bundle = debugObservationBundle;
            vm-cohort-octet-workspace = vmCohortAdapterOctetWorkspace;
            default = chaoscontrol;
            chaoscontrol-vmm = chaoscontrol;
            oci-intake = ociIntake;
            spacewasm-molten-abi-differential = spacewasmMoltenAbiDifferential;
            spacewasm-molten-abi-probe = spacewasmMoltenAbiProbe;
            guest-determinism-gate = guestDeterminismGate;

            inherit
              guest-sdk
              guest-determinism-probe
              guest-raft
              guest-net
              guest-redb
              guest-rust-workload
              guest-molten
              guest-onixos-cohort
              guest-molten-cohort
              guest-supervisor
              ;
            inherit
              initrd-sdk
              initrd-determinism-probe
              initrd-raft
              initrd-net
              initrd-redb
              initrd-rust-workload
              initrd-multiprocess
              initrd-molten-cohort-probe
              initrd-molten-cohort-node
              initrd-onixos-fleet-cohort
              ;
            inherit redb-disk-image molten-cohort-disk-image onixos-fleet-cohort-disk-image;

            raft-accepted-verdict-dogfood = acceptedVerdictDogfood.raft;
            redb-accepted-verdict-dogfood = acceptedVerdictDogfood.redb;
            net-accepted-verdict-dogfood = acceptedVerdictDogfood.net;
            rust-workload-accepted-verdict-dogfood = acceptedVerdictDogfood.rust-workload;
            accepted-verdict-dogfood-config = acceptedVerdictDogfoodConfig;
            replay-readiness = replayReadiness;
            scaffold-rust-workload = scaffoldRustWorkload;
            fresh-rust-workload-proof = freshRustWorkloadProof;
            vm-determinism-matrix = vmDeterminismMatrix;
            replay-readiness-summary = replayReadinessSummary;
            replay-readiness-dashboard = replayReadinessDashboard;
            replay-readiness-triage = replayReadinessTriage;
            replay-readiness-fleet-index = replayReadinessFleetIndex;
            replay-readiness-decision-receipt = replayReadinessDecisionReceipt;
            replay-readiness-scheduler-receipt = replayReadinessSchedulerReceipt;
            in-process-simulator-receipt = inProcessSimulatorReceipt;
            local-multi-hypervisor-kvm-smoke = localMultiHypervisorKvmSmoke;
            replay-readiness-readme-status = replayReadinessReadmeStatus;

            cargo-tigerstyle = octet.packages.${system}.cargo-tigerstyle;
            tigerstyle-standards = octet.packages.${system}.tigerstyle-standards;
            verified-logic = trellis.packages.${system}.verified-logic;

            determinism-probe-vmlinux = mkChaosKernel { };
            net-vmlinux = mkChaosKernel { virtioNet = true; };
            kcov-vmlinux = mkChaosKernel { kcov = true; };
            kcov-net-vmlinux = mkChaosKernel {
              virtioNet = true;
              kcov = true;
            };
            hardened-vmlinux = mkChaosKernel { hardening = true; };
            hardened-kernel-config = (mkKernel { hardening = true; }).configfile;
            hardened-minimal-kernel-config = hardenedMinimalKernelConfig;
            minimal-boot-initrd = minimalBootInitrd;
            hardened-minimal-vmlinux = pkgs.runCommand "chaoscontrol-hardened-minimal-vmlinux" { } ''
              mkdir -p $out
              cp --dereference ${hardenedMinimalKernel}/vmlinux $out/vmlinux
              chmod 0444 $out/vmlinux
            '';

            raft-sim = mkChaosTest {
              name = "raft-sim";
              kernel = mkChaosKernel { virtioNet = true; };
              initrd = initrd-raft;
              vms = 3;
              rounds = 5;
              branches = 4;
              ticks = 500;
              seed = 42;
              mode = "hybrid";
            };

            redb-sim = mkChaosTest {
              name = "redb-sim";
              kernel = mkChaosKernel { };
              initrd = initrd-redb;
              vms = 1;
              rounds = 5;
              branches = 4;
              ticks = 5000;
              seed = 42;
              mode = "hybrid";
              diskImage = redb-disk-image;
            };

            rust-workload-sim = mkChaosTest {
              name = "rust-workload-sim";
              kernel = mkChaosKernel { kcov = true; };
              initrd = initrd-rust-workload;
              vms = 1;
              rounds = 5;
              branches = 4;
              ticks = 500;
              seed = 42;
              mode = "fault-schedule";
            };

            rust-workload-local-report =
              pkgs.runCommand "rust-workload-local-report"
                {
                  nativeBuildInputs = [ chaoscontrol ];
                }
                ''
                  mkdir -p $out
                  export CHAOSCONTROL_SDK_LOCAL_OUTPUT=$out/sdk.jsonl
                  ${guest-rust-workload}/bin/chaoscontrol-rust-workload-guest
                  summarize-sdk-local-output \
                    --input $out/sdk.jsonl \
                    --output $out/report.json \
                    --evidence-class instrumentation-dry-run
                  check-sdk-assertion-quality --input $out/report.json > $out/assertion-quality.json
                '';

            # Generated documentation (mdBook + rustdoc)
            docs =
              let
                # Rustdoc for the full workspace
                rustdoc = craneLib.cargoDoc (
                  commonArgs
                  // {
                    inherit cargoArtifacts;
                    cargoDocExtraArgs = "--workspace --no-deps";
                    RUSTDOCFLAGS = "-D warnings";
                  }
                );
              in
              pkgs.runCommand "chaoscontrol-docs"
                {
                  nativeBuildInputs = [ pkgs.mdbook ];
                }
                ''
                  # Make CLI binaries findable for --help capture.
                  # generate.sh looks in CARGO_TARGET_DIR/{release,debug}/
                  mkdir -p $TMPDIR/cargo-target/release
                  for bin in ${chaoscontrol}/bin/*; do
                    ln -s $bin $TMPDIR/cargo-target/release/$(basename $bin)
                  done
                  export CARGO_TARGET_DIR=$TMPDIR/cargo-target

                  # Generate mdBook source from code
                  bash ${./docs/generate.sh} $TMPDIR/book

                  # Build mdBook
                  mdbook build $TMPDIR/book --dest-dir $out/book

                  # Copy rustdoc alongside
                  cp -r ${rustdoc}/share/doc $out/api
                '';
          };

          checks = {
            # Build the full workspace
            package = chaoscontrol;

            debug-query-workspace-contracts =
              pkgs.runCommand "chaoscontrol-debug-query-workspace-contracts"
                {
                  nativeBuildInputs = [
                    pkgs.nickel
                    pkgs.gnugrep
                  ];
                }
                ''
                  fixtures=${./contracts}/debug-query-workspace/fixtures
                  for fixture in "$fixtures"/valid/*.ncl; do
                    nickel export --format json "$fixture" > /dev/null
                  done
                  for fixture in "$fixtures"/invalid/*.ncl; do
                    if nickel export --format json "$fixture" > /dev/null 2> rejection; then
                      echo "invalid observation fixture accepted: $fixture" >&2
                      exit 1
                    fi
                    if ! grep -Fq 'contract broken' rejection; then
                      cat rejection >&2
                      echo "fixture did not reach its contract boundary: $fixture" >&2
                      exit 1
                    fi
                  done
                  profile=${./contracts}/persisted-debugger
                  nickel export --format json "$profile/exact-local-v1.ncl" --output profile.json
                  cmp profile.json "$profile/generated/exact-local-v1.json"
                  for fixture in "$profile"/fixtures/invalid/*.ncl; do
                    if nickel export --format json "$fixture" > /dev/null 2> rejection; then
                      echo "invalid exact-session profile accepted: $fixture" >&2
                      exit 1
                    fi
                    if ! grep -Fq 'contract broken' rejection; then
                      cat rejection >&2
                      exit 1
                    fi
                  done
                  touch "$out"
                '';

            # Repository-owned package, artifact, template, prior-grant, and
            # third-party license boundary.
            license-boundary =
              pkgs.runCommand "chaoscontrol-license-boundary"
                {
                  nativeBuildInputs = [ rustToolchain ];
                }
                ''
                  rustc ${self}/tools/check-license-boundary.rs -o check-license-boundary
                  ./check-license-boundary ${self}
                  touch "$out"
                '';

            # Exact VM Cohort Cargo, lock, Nix, package, and boundary identity.
            vm-cohort-dependency = vmCohortDependencyCheck;
            # Minimal allnoconfig-based kernel: modules, debugfs, kallsyms, BPF,
            # io_uring, userfaultfd and legacy ABI are absent rather than
            # overridden.
            hardened-minimal-kernel-config =
              let
                cfg = hardenedMinimalKernelConfig;
              in
              pkgs.runCommand "chaoscontrol-hardened-minimal-kernel-config-check"
                {
                  nativeBuildInputs = [ pkgs.gnugrep ];
                }
                ''
                  grep -q '^# CONFIG_MODULES is not set$' ${cfg}
                  grep -q '^# CONFIG_DEBUG_FS is not set$' ${cfg}
                  grep -q '^# CONFIG_KALLSYMS is not set$' ${cfg}
                  grep -q '^# CONFIG_BPF_SYSCALL is not set$' ${cfg}
                  grep -q '^# CONFIG_IO_URING is not set$' ${cfg}
                  grep -q '^# CONFIG_USERFAULTFD is not set$' ${cfg}
                  grep -q '^# CONFIG_IA32_EMULATION is not set$' ${cfg}
                  grep -q '^CONFIG_VIRTIO_BLK=y$' ${cfg}
                  grep -q '^CONFIG_EXT4_FS=y$' ${cfg}
                  grep -q '^CONFIG_VIRTIO_MMIO_CMDLINE_DEVICES=y$' ${cfg}
                  grep -q '^CONFIG_X86_IOPL_IOPERM=y$' ${cfg}
                  grep -q '^CONFIG_NO_HZ_IDLE=y$' ${cfg}
                  touch $out
                '';

            # Opt-in guest-kernel hardening profile. The default kernel and all
            # existing checks are unchanged; selecting this profile is a caller
            # decision, not a release promotion.
            hardened-kernel-config =
              let
                cfg = (mkKernel { hardening = true; }).configfile;
              in
              pkgs.runCommand "chaoscontrol-hardened-kernel-config-check"
                {
                  nativeBuildInputs = [ pkgs.gnugrep ];
                }
                ''
                  grep -q '^# CONFIG_MAGIC_SYSRQ is not set$' ${cfg}
                  grep -q '^# CONFIG_LEGACY_PTYS is not set$' ${cfg}
                  grep -q '^# CONFIG_DEVPORT is not set$' ${cfg}
                  grep -q '^CONFIG_INIT_ON_ALLOC_DEFAULT_ON=y$' ${cfg}
                  grep -q '^CONFIG_HARDENED_USERCOPY=y$' ${cfg}
                  grep -q '^CONFIG_STRICT_KERNEL_RWX=y$' ${cfg}
                  grep -q '^CONFIG_VMAP_STACK=y$' ${cfg}
                  grep -q '^CONFIG_RANDOMIZE_BASE=y$' ${cfg}
                  grep -q '^CONFIG_VIRTIO_BLK=y$' ${cfg}
                  grep -q '^CONFIG_EXT4_FS=y$' ${cfg}
                  touch $out
                '';

            vm-cohort-packaged-build = craneLib.cargoTest (
              commonArgs
              // {
                pname = "chaoscontrol-vm-cohort-packaged-build";
                cargoArtifacts = null;
                cargoExtraArgs = "-p chaoscontrol-vm-cohort-adapter --lib";
              }
            );
            vm-cohort-adoption-contract = vmCohortAdoptionContractCheck;
            nickel-cohort-exact = nickelCohortCheck;
            cargo-exact-revisions =
              pkgs.runCommand "cargo-exact-revision-controls"
                {
                  nativeBuildInputs = [
                    rustToolchain
                    pkgs.git
                    pkgs.coreutils
                  ];
                }
                ''
                  fixture_timeout_seconds=120
                  rustc --edition=2024 ${./tools/check-cargo-exact-revisions.rs} -o fixture
                  timeout "$fixture_timeout_seconds" ./fixture ${rustToolchain}/bin/cargo baseline
                  timeout "$fixture_timeout_seconds" ./fixture ${cargoExactRevisions}/bin/cargo candidate
                  touch "$out"
                '';

            # Clippy — deny warnings
            clippy = craneLib.cargoClippy (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoClippyExtraArgs = "--all-targets -- --deny warnings";
              }
            );

            # Rust formatting
            fmt = craneLib.cargoFmt {
              inherit src;
              pname = "chaoscontrol";
              version = "0.1.0";
            };

            # Unit tests (KVM integration tests are #[ignore] —
            # the Nix sandbox has no /dev/kvm)
            tests = craneLib.cargoTest (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoExtraArgs = "--lib";
              }
            );

            # r[impl chaoscontrol.state_machine_properties.fast_lane]
            # Portable bounded model agreement and Nickel profile projection.
            property-coverage =
              pkgs.runCommand "property-coverage-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.nickel
                  ];
                }
                ''
                  cd ${self}
                  mkdir -p "$out"
                  nickel export --format json contracts/property-coverage/profiles.ncl > "$out/profiles.json"
                  cmp "$out/profiles.json" contracts/property-coverage/profiles.json
                  for invalid in \
                    contracts/property-coverage/fixtures/invalid/zero-steps.invalid.ncl \
                    contracts/property-coverage/fixtures/invalid/overclaim.invalid.ncl
                  do
                    if nickel export "$invalid" >/dev/null 2>&1; then
                      echo "invalid property profile unexpectedly passed: $invalid" >&2
                      exit 1
                    fi
                  done
                  run-property-lane --lane fast --output "$out/fast-receipt.json"
                  cmp "$out/fast-receipt.json" dogfood-results/state-machine-property-coverage-20260809/fast-receipt.json
                '';

            # Cheap eBPF schema, profile, layout, accounting, and source guard rail.
            ebpf-trace-evidence =
              pkgs.runCommand "ebpf-trace-evidence-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.nickel
                  ];
                }
                ''
                  cd ${self}
                  ebpf-trace-evidence-selftest
                  nickel export contracts/evidence/examples/kvm-ebpf-trace-capture-profile.ncl >/dev/null
                  if nickel export contracts/evidence/fixtures/invalid/ebpf-trace-capture-profile.multi-producer-exact.invalid.ncl >/dev/null 2>&1; then
                    echo "invalid eBPF trace profile unexpectedly passed" >&2
                    exit 1
                  fi
                  touch $out
                '';

            # A tiny malicious guest must reach the production MMIO path without crashing the VMM.
            virtio-malicious-guest-kvm-smoke = craneLib.cargoTest (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoExtraArgs = "-p chaoscontrol-vmm --test virtio_kvm_smoke -- --ignored";
                requiredSystemFeatures = [ "kvm" ];
              }
            );

            # Keep optional profiling instrumentation compiling.
            profiling = craneLib.cargoClippy (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoClippyExtraArgs = "-p chaoscontrol-vmm -p chaoscontrol-explore --features profiling -- --deny warnings";
              }
            );

            # Rustdoc — deny warnings
            rustdoc = craneLib.cargoDoc (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoDocExtraArgs = "--workspace --no-deps";
                RUSTDOCFLAGS = "-D warnings";
              }
            );

            # Nix formatting
            nixfmt = pkgs.runCommand "nixfmt-check" { nativeBuildInputs = [ pkgs.nixfmt ]; } ''
              cd ${self}
              nixfmt --check flake.nix
              touch $out
            '';

            # RustSec dependency vulnerability audit over the locked workspace.
            dependency-audit =
              pkgs.runCommand "dependency-audit-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.cargo-audit
                  ];
                }
                ''
                  cargo-audit audit --no-fetch --stale --db ${advisory-db} --file ${self}/Cargo.lock --json > "$TMPDIR/audit.json"
                  check-cargo-audit-report \
                    --report "$TMPDIR/audit.json" \
                    --allowlist ${self}/audits/cargo-audit-warning-allowlist.json
                  mkdir -p "$out"
                  cp "$TMPDIR/audit.json" "$out/cargo-audit.json"
                  cp ${self}/audits/cargo-audit-warning-allowlist.json "$out/cargo-audit-warning-allowlist.json"
                '';

            # Cargo-deny dependency policy over license, ban, and source hygiene.
            dependency-policy = craneLib.cargoDeny (
              commonArgs
              // {
                cargoDenyExtraArgs = "--locked";
                cargoDenyChecks = "bans licenses sources";
                postBuild = ''
                  policy_control_timeout_seconds=120
                  rustc --edition=2024 ${./tools/check-campaign-dependency-policy.rs} -o policy-controls
                  timeout "$policy_control_timeout_seconds" ./policy-controls
                '';
              }
            );

            # Portable exact-snapshot descriptor, projection, and consumer fixture.
            snapshot-descriptor-contracts =
              pkgs.runCommand "snapshot-descriptor-contracts-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.nickel
                  ];
                }
                ''
                  cd ${self}
                  check-snapshot-descriptor-contracts --root . --check
                  snapshot-descriptor-fixture --out "$TMPDIR/snapshot-descriptor-fixture"
                  test -s "$TMPDIR/snapshot-descriptor-fixture/snapshot-descriptor.monolithic.json"
                  test -s "$TMPDIR/snapshot-descriptor-fixture/snapshot-descriptor.chunked.json"
                  test -s "$TMPDIR/snapshot-descriptor-fixture/snapshot-restore-receipt.json"
                  test -s "$TMPDIR/snapshot-descriptor-fixture/molten-shaped-snapshot-reference.json"
                  touch "$out"
                '';

            # Nickel-backed evidence contracts and committed dogfood receipt data.
            evidence-contracts =
              pkgs.runCommand "evidence-contracts-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.nickel
                  ];
                }
                ''
                  cd ${self}
                  check-contract-registry .
                  check-sim-core-purity .
                  check-architecture-boundaries .
                  check-rust-product-automation-source .
                  check-cargo-audit-report --selftest
                  summarize-accepted-dogfood-output \
                    ${self}/dogfood-results/raft-fresh-v2-proof-20260809 \
                    > "$TMPDIR/dogfood-summary.txt"
                  summarize-accepted-dogfood-output \
                    --json \
                    ${self}/dogfood-results/raft-fresh-v2-proof-20260809 \
                    > "$TMPDIR/dogfood-summary.json"
                  mkdir "$TMPDIR/malformed-summary"
                  printf '{invalid\n' > "$TMPDIR/malformed-summary/accepted-snapshot-verdict-summary.json"
                  if summarize-accepted-dogfood-output "$TMPDIR/malformed-summary"; then
                    echo "malformed dogfood summary unexpectedly passed" >&2
                    exit 1
                  fi
                  cp -R ${self}/dogfood-results/raft-20260506-131815 "$TMPDIR/materialize-dogfood"
                  chmod -R u+w "$TMPDIR/materialize-dogfood"
                  materialize-dogfood-receipt \
                    "$TMPDIR/materialize-dogfood" \
                    --git-revision fixture \
                    --replay-status accepted \
                    --replay-message no-bug \
                    --replay-exit-status 0
                  test -s "$TMPDIR/materialize-dogfood/run-config.json"
                  test -s "$TMPDIR/materialize-dogfood/receipt.json"
                  cp -R ${self}/dogfood-results/raft-20260506-131815 "$TMPDIR/materialize-legacy-diagnostic"
                  chmod -R u+w "$TMPDIR/materialize-legacy-diagnostic"
                  printf '{"schema":"chaoscontrol.frontier-policy-receipt.v1","frontier_policy":"legacy-diagnostic","release_eligible":false}\n' \
                    > "$TMPDIR/materialize-legacy-diagnostic/frontier-policy.json"
                  if materialize-dogfood-receipt \
                    "$TMPDIR/materialize-legacy-diagnostic" \
                    --git-revision fixture \
                    --replay-status accepted \
                    --replay-message no-bug \
                    --replay-exit-status 0; then
                    echo "legacy-diagnostic dogfood output unexpectedly materialized" >&2
                    exit 1
                  fi
                  CHAOSCONTROL_SCAFFOLD_TEMPLATE=${self}/docs/templates/rust-workload \
                    CHAOSCONTROL_SOURCE_ROOT=${self} \
                    scaffold-rust-workload "$TMPDIR/scaffold" parity-fixture
                  test -s "$TMPDIR/scaffold/chaoscontrol-scaffold.json"
                  if CHAOSCONTROL_SCAFFOLD_TEMPLATE=${self}/docs/templates/rust-workload \
                    CHAOSCONTROL_SOURCE_ROOT=${self} \
                    scaffold-rust-workload "$TMPDIR/scaffold" parity-fixture; then
                    echo "existing scaffold destination unexpectedly passed" >&2
                    exit 1
                  fi
                  if CHAOSCONTROL_SCAFFOLD_TEMPLATE=${self}/docs/templates/rust-workload \
                    CHAOSCONTROL_SOURCE_ROOT=${self} \
                    scaffold-rust-workload ${self}/write-must-fail parity-fixture; then
                    echo "read-only scaffold destination unexpectedly passed" >&2
                    exit 1
                  fi
                  check-evidence-contracts --root .
                  check-kvm-release-matrix --root .
                  check-profile-admission run contracts/evidence/fixtures/valid/run-profile.valid.json contracts/evidence/fixtures/valid/run-profile.projection-receipt.json
                  check-profile-admission simulator contracts/evidence/fixtures/valid/simulator-profile.valid.json contracts/evidence/fixtures/valid/simulator-profile.projection-receipt.json
                  check-profile-admission campaign contracts/evidence/fixtures/valid/campaign-profile.valid.json contracts/evidence/fixtures/valid/campaign-profile.projection-receipt.json
                  check-profile-admission schedule contracts/evidence/fixtures/valid/fault-schedule-profile.valid.json contracts/evidence/fixtures/valid/fault-schedule-profile.projection-receipt.json
                  nickel export --format json contracts/fresh-workload-proofs/cohort.ncl > "$TMPDIR/fresh-workload-proof-cohort.json"
                  cmp "$TMPDIR/fresh-workload-proof-cohort.json" contracts/fresh-workload-proofs/cohort.json
                  if nickel export contracts/fresh-workload-proofs/fixtures/invalid/missing-non-claim.invalid.ncl >/dev/null 2>&1; then
                    echo "invalid fresh workload proof cohort unexpectedly passed" >&2
                    exit 1
                  fi
                  check-replay-proof-coverage .
                  check-replay-proof-coverage --check-doc .
                  materialize-snapshot-chunks --selftest
                  check-readiness-promotion-gate --root .
                  check-readiness-surface-drift .
                  replay-readiness-triage --root . --sample-receipt --check docs/operator-triage-runbook.md
                  generate-replay-readiness-report --check .
                  generate-assertion-readiness-report --check .
                  check-assertion-readiness-boundary .
                  check-sdk-assertion-quality
                  check-dogfood-artifact-sizes
                  check-accepted-dogfood-config --config ${acceptedVerdictDogfoodConfig} --expectations ${./dogfood-results/accepted-dogfood-expectations.json}
                  touch $out
                '';

            # Full Molten ABI differential on every published Aspen-admitted member.
            # r[verify chaoscontrol.spacewasm_full_abi.validation]
            spacewasm-full-abi-differential =
              pkgs.runCommand "spacewasm-full-abi-differential-check"
                {
                  nativeBuildInputs = [
                    spacewasmMoltenAbiDifferential
                    pkgs.b3sum
                    pkgs.jq
                    pkgs.nickel
                  ];
                }
                ''
                  set -euo pipefail
                  mkdir -p "$out"
                  bundle=${moltenAbiBundle}
                  probe=${spacewasmMoltenAbiProbe}/bin/spacewasm-molten-abi-probe
                  tool=spacewasm-molten-abi-differential
                  contract=${self}/contracts/evidence/spacewasm-molten-abi-differential-report.ncl
                  expectFailure() {
                    label="$1"
                    shift
                    if "$@" > "$TMPDIR/$label.stdout" 2> "$TMPDIR/$label.stderr"; then
                      echo "$label control unexpectedly passed" >&2
                      exit 1
                    fi
                  }
                  checkContract() {
                    printf '(import "%s") | (import "%s")\n' "$1" "$contract" > "$TMPDIR/apply.ncl"
                    nickel export --format json "$TMPDIR/apply.ncl" > /dev/null
                  }

                  # Remeasure the published bundle and admit it only through its receipt.
                  ${moltenAbiBundler}/bin/mantle-spacewasm-reference verify "$bundle" > "$out/mantle-verify.json"
                  jq -e '.valid == true and .diagnostics == []' "$out/mantle-verify.json" > /dev/null
                  nickel export --format json \
                    ${self}/contracts/evidence/receipts/mantle-spacewasm-molten-abi-7121cbbbc2d7.ncl \
                    > "$out/publication-receipt.json"
                  "$tool" --classify-bundle "$bundle/manifest.json" "$out/publication-receipt.json" \
                    > "$out/bundle-admission.json"
                  jq -e '.bundle_admission.class == "evidence-bearing"' "$out/bundle-admission.json" > /dev/null
                  "$tool" --classify-bundle "$bundle/manifest.json" > "$TMPDIR/unreceipted.json"
                  jq -e '.bundle_admission == {"class":"diagnostic-only","reason":"no-receipt"}' \
                    "$TMPDIR/unreceipted.json" > /dev/null
                  jq '.mantle_revision = "67fe04fe88edce20cc1bdf3faa7e51fcd8bfbeef"' \
                    "$out/publication-receipt.json" > "$TMPDIR/stale-receipt.json"
                  "$tool" --classify-bundle "$bundle/manifest.json" "$TMPDIR/stale-receipt.json" \
                    > "$TMPDIR/stale.json"
                  jq -e '.bundle_admission.reason == "profile-unbound"' "$TMPDIR/stale.json" > /dev/null
                  jq '.cohort_identity_blake3 = "${pkgs.lib.fixedWidthString 64 "0" ""}"' \
                    "$out/publication-receipt.json" > "$TMPDIR/local-receipt.json"
                  "$tool" --classify-bundle "$bundle/manifest.json" "$TMPDIR/local-receipt.json" \
                    > "$TMPDIR/local.json"
                  jq -e '.bundle_admission.reason == "manifest-mismatch"' "$TMPDIR/local.json" > /dev/null

                  # The consumer's canonical input: Preserves `#t`.
                  printf '\201' > "$out/input.preserves"
                  inputDigest="$(b3sum --no-names "$out/input.preserves")"
                  probeDigest="$(b3sum --no-names "$probe")"
                  for entry in \
                    roundtrip:completed \
                    hostcall:completed \
                    invalid-pointer:invalid-output-pointer \
                    invalid-output:invalid-output \
                    memory-limit:memory-limit \
                    stack-limit:stack-limit \
                    trap:trap \
                    out-of-fuel:fuel-exhausted \
                    post-dealloc-state:completed; do
                    case="''${entry%%:*}"
                    expected="''${entry#*:}"
                    member="fixtures/wasm/molten-abi-$case.wasm"
                    memberDigest="$(jq -r --arg path "$member" \
                      '.members[] | select(.path == $path) | .digest_blake3' "$bundle/manifest.json")"
                    test "$(b3sum --no-names "$bundle/$member")" = "$memberDigest"
                    # As the consumer runs it: procfs paths and no ambient environment
                    # beyond the sandbox's temporary directory.
                    exec 3< "$probe" 4< "$bundle/$member" 5< "$out/input.preserves" 6> "$out/$case.json"
                    env -i TMPDIR="$TMPDIR" "$(command -v "$tool")" \
                      /proc/$$/fd/3 /proc/$$/fd/4 /proc/$$/fd/5 /proc/$$/fd/6
                    exec 3<&- 4<&- 5<&- 6>&-
                    # Every field the consumer checks, with its exact bounds object.
                    jq -e --arg module "$memberDigest" --arg input "$inputDigest" \
                      --arg probe "$probeDigest" --arg expected "$expected" '
                      .schema == "chaoscontrol.spacewasm-molten-abi-differential.v1"
                      and .evidence_class == "full-molten-abi-runtime-agreement"
                      and .source_archive_blake3 == "0db57636fb83a8c47f0c55601236cab648dd5edfdd2567cae0619aa74b8c4da3"
                      and .profile == "spacewasm-molten-abi-pilot"
                      and .wasm_feature_profile == "wasm1"
                      and .verdict == "match"
                      and .spacewasm_revision == "e24cf09355a90497148eb5029fdb8e3400bd63e3"
                      and .wasmtime_version == "49.0.5"
                      and .module_blake3 == $module
                      and .input_blake3 == $input
                      and .probe_blake3 == $probe
                      and .bounds == {"module_bytes":65536,"input_bytes":64512,"report_bytes":1048576,
                        "process_seconds":30,"reference_fuel":100000,"segment_fuel":1,
                        "uninterrupted_slice_fuel":1000,"memory_bytes":65536,"hostcalls":64,
                        "reference_stack_bytes":65536,"segments":100008}
                      and .reference == .interpreter.uninterrupted.row
                      and .reference == .interpreter.segmented.row
                      and .reference == .interpreter.streamed.row
                      and .reference.outcome == $expected
                      and (.reference.hostcalls | type) == "array"
                      and (.reference.globals | type) == "array"
                      and (.reference.memory_blake3 | type) == "string"
                    ' "$out/$case.json" > /dev/null
                    "$tool" --validate-report "$out/$case.json"
                    checkContract "$out/$case.json"
                  done
                  # Member-specific observations.
                  jq -e '.reference.output_hex == "81" and .reference.hostcalls == []' \
                    "$out/roundtrip.json" > /dev/null
                  jq -e '.reference.hostcalls | length == 1 and .[0].name == "assert"' \
                    "$out/hostcall.json" > /dev/null
                  jq -e '.reference.trap_class == "unreachable"' "$out/trap.json" > /dev/null
                  jq -e '.reference.output_hex == "ff"' "$out/invalid-output.json" > /dev/null
                  jq -e '.reference.globals == [{"type":"i32","bits":"00000001"}]' \
                    "$out/post-dealloc-state.json" > /dev/null
                  jq -e '.interpreter.segmented.fuel.fuel_granted == 100000
                    and .interpreter.uninterrupted.fuel.fuel_granted == 100000' \
                    "$out/out-of-fuel.json" > /dev/null
                  # The stack bound, not the fuel bound, ends the recursion.
                  jq -e '.reference_fuel_consumed < 100000
                    and .interpreter.segmented.fuel.fuel_granted < 100000' \
                    "$out/stack-limit.json" > /dev/null

                  # Negative controls: inputs, modules and probes outside the contract.
                  roundtrip="$bundle/fixtures/wasm/molten-abi-roundtrip.wasm"
                  printf '\201\201' > "$TMPDIR/two-values.preserves"
                  expectFailure noncanonical-input "$tool" "$probe" "$roundtrip" \
                    "$TMPDIR/two-values.preserves" "$TMPDIR/noncanonical.json"
                  grep -F 'input is not canonical Preserves' "$TMPDIR/noncanonical-input.stderr" > /dev/null
                  expectFailure hostless-module "$tool" "$probe" "$bundle/fixtures/wasm/mvp-positive.wasm" \
                    "$out/input.preserves" "$TMPDIR/hostless.json"
                  grep -F 'outside molten.wasm.abi.v1' "$TMPDIR/hostless-module.stderr" > /dev/null
                  expectFailure wrong-probe "$tool" ${spacewasmResumeProbe}/bin/spacewasm-resume-probe \
                    "$roundtrip" "$out/input.preserves" "$TMPDIR/wrong-probe.json"
                  grep -F 'probe failed' "$TMPDIR/wrong-probe.stderr" > /dev/null

                  # Negative controls: reports that overclaim or drift from the contract.
                  report="$out/roundtrip.json"
                  jq '.claims = ["spacewasm-correctness"]' "$report" > "$TMPDIR/claims.json"
                  jq '.bounds.reference_stack_bytes = 524288' "$report" > "$TMPDIR/stack.json"
                  jq '.non_claims -= ["not-release-eligibility"]' "$report" > "$TMPDIR/release.json"
                  jq '.interpreter.streamed.row.memory_blake3 = "${pkgs.lib.fixedWidthString 64 "0" ""}"' \
                    "$report" > "$TMPDIR/forged.json"
                  for forged in claims stack release forged; do
                    expectFailure "$forged-report" "$tool" --validate-report "$TMPDIR/$forged.json"
                    expectFailure "$forged-contract" checkContract "$TMPDIR/$forged.json"
                  done
                '';

            # Exact, remeasured SpaceWasm MVP differential evidence against Wasmtime.
            spacewasm-mvp-differential =
              pkgs.runCommand "spacewasm-mvp-differential-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.nickel
                    pkgs.wasmtime
                    pkgs.b3sum
                    pkgs.jq
                    spacewasmResumeProbe
                  ];
                }
                ''
                  mkdir -p "$out"
                  nickel export --format json \
                    ${self}/contracts/evidence/examples/spacewasm-mvp-differential-profile.ncl \
                    > "$out/profile.json"
                  cmp "$out/profile.json" \
                    ${self}/contracts/evidence/examples/spacewasm-mvp-differential-profile.json
                  if nickel export --format json \
                    ${self}/contracts/evidence/fixtures/invalid/spacewasm-mvp-differential-profile.post-mvp.invalid.ncl \
                    > /dev/null 2>&1; then
                    echo "post-MVP negative profile unexpectedly passed" >&2
                    exit 1
                  fi
                  # Admission denial controls against the pinned producer bundle.
                  # Each stale value is the one admitted before the stable-evidence
                  # producer repair; each control must fail at its named rule.
                  expectAdmissionDenial() {
                    label="$1"
                    expected="$2"
                    profile="$3"
                    revision="$4"
                    if chaoscontrol-wasm-differential \
                      --profile "$profile" \
                      --mantle-revision "$revision" \
                      --bundle ${mantleSpacewasmBundle} \
                      --wasmtime ${pkgs.wasmtime}/bin/wasmtime \
                      --out "$TMPDIR/$label-report.json" \
                      --artifacts "$TMPDIR/$label-modules" \
                      2> "$TMPDIR/$label.stderr"; then
                      echo "$label control unexpectedly passed admission" >&2
                      exit 1
                    fi
                    if ! grep -F -- "$expected" "$TMPDIR/$label.stderr" > /dev/null; then
                      echo "$label control failed for another reason:" >&2
                      cat "$TMPDIR/$label.stderr" >&2
                      exit 1
                    fi
                  }
                  staleMantleRevision=a141fcbaafe41f9a413a81275a33fe915bfca370
                  jq '.bundle_manifest_blake3 = "13058ea2d9913348a203cceff7b58d98b6446610ac80518dc3359b8d7ee57472"' \
                    "$out/profile.json" > "$TMPDIR/stale-manifest-profile.json"
                  jq '.bundle_identity_blake3 = "260f66f8df52b89f5673cbf3f2702d49d3413d45d47ab2baca994185d29e5cb3"' \
                    "$out/profile.json" > "$TMPDIR/stale-identity-profile.json"
                  jq '.spacewasm_runner_blake3 = "be8aeb698afdecf6fb608910980292517ed952f122b6447705d4bdae485b0221"' \
                    "$out/profile.json" > "$TMPDIR/stale-runner-profile.json"
                  expectAdmissionDenial wrong-pin "Mantle producer revision drift" \
                    "$out/profile.json" "$staleMantleRevision"
                  expectAdmissionDenial stale-manifest "bundle manifest digest mismatch" \
                    "$TMPDIR/stale-manifest-profile.json" ${mantle.rev}
                  expectAdmissionDenial stale-identity "Mantle bundle identity does not match the admitted profile" \
                    "$TMPDIR/stale-identity-profile.json" ${mantle.rev}
                  expectAdmissionDenial stale-runner "SpaceWasm runner identity drift" \
                    "$TMPDIR/stale-runner-profile.json" ${mantle.rev}
                  chaoscontrol-wasm-differential \
                    --profile "$out/profile.json" \
                    --mantle-revision ${mantle.rev} \
                    --bundle ${mantleSpacewasmBundle} \
                    --wasmtime ${pkgs.wasmtime}/bin/wasmtime \
                    --out "$out/report.json" \
                    --artifacts "$out/modules"
                  jq -e '
                    [.comparisons[] | select(.case_id == "mvp-positive" or .case_id == "streaming-positive")]
                    | length == 2
                    and .[0].module_blake3 == .[1].module_blake3
                    and all(.[]; .verdict == "match")
                  ' "$out/report.json" > /dev/null
                  spacewasm-resume-probe \
                    "$out/modules/generated-valid-0000.wasm" \
                    "$out/resume-report.raw.json" \
                    --maximum-allocation-bytes "$(jq -r .bounds.maximum_interpreter_allocation_bytes "$out/profile.json")"
                  moduleDigest="$(b3sum --no-names "$out/modules/generated-valid-0000.wasm")"
                  probeDigest="$(b3sum --no-names ${spacewasmResumeProbe}/bin/spacewasm-resume-probe)"
                  profileIdentity="$(jq -r .profile_identity_blake3 "$out/report.json")"
                  jq --sort-keys \
                    --arg moduleDigest "$moduleDigest" \
                    --arg probeDigest "$probeDigest" \
                    --arg profileIdentity "$profileIdentity" \
                    '. + {
                      module_blake3: $moduleDigest,
                      probe_blake3: $probeDigest,
                      profile_identity_blake3: $profileIdentity,
                      evidence_role: "diagnostic-only",
                      non_claims: [
                        "not-portable-interpreter-state",
                        "not-spacewasm-correctness",
                        "not-webassembly-conformance"
                      ]
                    }' \
                    "$out/resume-report.raw.json" > "$out/resume-report.json"
                  jq -e --slurpfile profile "$out/profile.json" '
                    .schema == "chaoscontrol.spacewasm-resume-probe.v2"
                    and .verdict == "resume-match"
                    and .source_revision == $profile[0].spacewasm_revision
                    and .segment_fuel == $profile[0].runtime.spacewasm_resume_segment_fuel
                    and .maximum_segments == $profile[0].runtime.maximum_resume_segments
                    and .maximum_allocation_bytes == $profile[0].bounds.maximum_interpreter_allocation_bytes
                    and .schedule.inputs.kind == "one-byte"
                    and .observations.segmented.raw.segments > 1
                    and .observations.segmented.raw.segments <= .maximum_segments
                    and .comparisons.resume_first_difference == null
                    and .comparisons.streaming_first_difference == null
                    and .comparisons.streaming_resume_first_difference == null
                    and ([.observations[] |
                      .normalized_terminal.outcome == "finished"
                      and .raw.return_buffer_contract_ok
                      and .raw.allocation_live_after_drop_bytes == 0
                    ] | all)
                  ' "$out/resume-report.json" > /dev/null
                  rm "$out/resume-report.raw.json"
                '';

            # CI/dashboard-facing replay readiness receipt plus stable summary line.
            replay-readiness =
              pkgs.runCommand "replay-readiness-check"
                {
                  nativeBuildInputs = [
                    replayReadiness
                    replayReadinessSummary
                    replayReadinessDashboard
                    replayReadinessTriage
                    replayReadinessFleetIndex
                    replayReadinessDecisionReceipt
                    replayReadinessSchedulerReceipt
                    inProcessSimulatorReceipt
                  ];
                }
                ''
                  mkdir -p "$out"
                  receipt="$out/replay-readiness-receipt.json"
                  replay-readiness --receipt "$receipt"
                  replay-readiness-summary "$receipt" | tee "$out/replay-readiness-summary.txt"
                  replay-readiness-dashboard "$receipt" --output "$out/replay-readiness-dashboard.html"
                  replay-readiness-triage "$receipt" --root ${self} --output "$out/operator-triage-runbook.md"
                  replay-readiness-fleet-index --output "$out/fleet-triage-index.html" "$receipt"
                  replay-readiness-decision-receipt --sample --output "$out/decision-receipt.json"
                  replay-readiness-decision-receipt --check "$out/decision-receipt.json" > "$out/decision-receipt-summary.txt"
                  replay-readiness-scheduler-receipt --sample --output "$out/scheduler-receipt.json"
                  replay-readiness-scheduler-receipt --check "$out/scheduler-receipt.json" > "$out/scheduler-receipt-summary.txt"
                  in-process-simulator-receipt --sample --output "$out/in-process-simulator-receipt.json" > "$out/in-process-simulator-summary.txt"
                  in-process-simulator-receipt --check "$out/in-process-simulator-receipt.json" >> "$out/in-process-simulator-summary.txt"
                  replay-readiness-scheduler-receipt \
                    --materialize-ci-plans "$out" \
                    --replay-readiness "$(command -v replay-readiness)"
                  replay-readiness-scheduler-receipt --run-plan "$out/scheduler-execution-plan.json" --output "$out/scheduler-execution-receipt.json" > "$out/scheduler-execution-summary.txt"
                  replay-readiness-scheduler-receipt --check-execution "$out/scheduler-execution-receipt.json" >> "$out/scheduler-execution-summary.txt"
                  replay-readiness-scheduler-receipt --run-fleet-plan "$out/fleet-scheduler-plan.json" --output "$out/fleet-scheduler-receipt.json" > "$out/fleet-scheduler-summary.txt"
                  replay-readiness-scheduler-receipt --check-fleet "$out/fleet-scheduler-receipt.json" >> "$out/fleet-scheduler-summary.txt"
                  replay-readiness-scheduler-receipt --run-multi-hypervisor-plan "$out/local-multi-hypervisor-campaign-plan.json" --output "$out/local-multi-hypervisor-campaign-receipt.json" > "$out/local-multi-hypervisor-campaign-summary.txt"
                  replay-readiness-scheduler-receipt --check-multi-hypervisor "$out/local-multi-hypervisor-campaign-receipt.json" >> "$out/local-multi-hypervisor-campaign-summary.txt"
                  replay-readiness-scheduler-receipt --render-multi-hypervisor-dashboard "$out/local-multi-hypervisor-campaign-receipt.json" --output "$out/local-multi-hypervisor-dashboard.html" >> "$out/local-multi-hypervisor-campaign-summary.txt"
                  replay-readiness-scheduler-receipt --run-hosted-shared-state-plan "$out/hosted-shared-state-plan.json" --output "$out/hosted-shared-state-receipt.json" > "$out/hosted-shared-state-summary.txt"
                  replay-readiness-scheduler-receipt --check-hosted-shared-state "$out/hosted-shared-state-receipt.json" >> "$out/hosted-shared-state-summary.txt"
                  replay-readiness-scheduler-receipt --run-networked-hosted-plan "$out/networked-hosted-scheduler-plan.json" --output "$out/networked-hosted-scheduler-receipt.json" > "$out/networked-hosted-scheduler-summary.txt"
                  replay-readiness-scheduler-receipt --check-networked-hosted "$out/networked-hosted-scheduler-receipt.json" >> "$out/networked-hosted-scheduler-summary.txt"
                  test -s "$receipt"
                  test -s "$out/replay-readiness-summary.txt"
                  test -s "$out/replay-readiness-dashboard.html"
                  test -s "$out/operator-triage-runbook.md"
                  test -s "$out/fleet-triage-index.html"
                  test -s "$out/decision-receipt.json"
                  test -s "$out/decision-receipt-summary.txt"
                  test -s "$out/scheduler-receipt.json"
                  test -s "$out/scheduler-receipt-summary.txt"
                  test -s "$out/in-process-simulator-receipt.json"
                  test -s "$out/in-process-simulator-summary.txt"
                  test -s "$out/scheduler-execution-plan.json"
                  test -s "$out/scheduler-execution-receipt.json"
                  test -s "$out/scheduler-execution-summary.txt"
                  test -s "$out/fleet-scheduler-plan.json"
                  test -s "$out/fleet-scheduler-receipt.json"
                  test -s "$out/fleet-scheduler-summary.txt"
                  test -s "$out/fleet-scheduler-state.json"
                  test -s "$out/fleet-scheduled-run-1.json"
                  test -s "$out/fleet-scheduled-run-2.json"
                  test -s "$out/local-multi-hypervisor-campaign-plan.json"
                  test -s "$out/local-multi-hypervisor-campaign-receipt.json"
                  test -s "$out/local-multi-hypervisor-campaign-summary.txt"
                  test -s "$out/local-multi-hypervisor-dashboard.html"
                  test -s "$out/local-multi-hypervisor-campaign-state.json"
                  test -s "$out/local-multi-hypervisor-run-1.json"
                  test -s "$out/local-multi-hypervisor-run-2.json"
                  test -s "$out/hosted-shared-state-plan.json"
                  test -s "$out/hosted-shared-state-receipt.json"
                  test -s "$out/hosted-shared-state-summary.txt"
                  test -s "$out/hosted-shared-queue-state.json"
                  test -s "$out/hosted-shared-decision-store.json"
                  test -s "$out/hosted-run-1.json"
                  test -s "$out/hosted-run-2.json"
                  test -s "$out/networked-hosted-scheduler-plan.json"
                  test -s "$out/networked-hosted-scheduler-receipt.json"
                  test -s "$out/networked-hosted-scheduler-summary.txt"
                  test -s "$out/networked-hosted-queue-state.json"
                  test -s "$out/networked-hosted-decision-store.json"
                  test -s "$out/networked-run-1.json"
                  test -s "$out/networked-run-2.json"
                  test -s "$out/scheduled-run-1.json"
                  test -s "$out/scheduled-run-2.json"
                '';

            # Cheap CI/report guard for the latest packaged hide-TSC VM drift receipt.
            vm-determinism-drift-receipt =
              pkgs.runCommand "vm-determinism-drift-receipt-check"
                {
                  nativeBuildInputs = [ chaoscontrol ];
                }
                ''
                  mkdir -p "$out"
                  check-vm-determinism-drift-receipt \
                    ${./dogfood-results/vm-determinism-drift-latest/receipt.json} \
                    > "$out/summary.txt"
                  cp ${./dogfood-results/vm-determinism-drift-latest/receipt.json} "$out/receipt.json"
                  test -s "$out/summary.txt"
                  test -s "$out/receipt.json"
                '';

            # KVM-required three-guest proof of kernel TCP over the virtio-net
            # fabric, the per-VM data device, VMM observation collection, the
            # guest-execution intake and disposable campaign signing. Transport
            # and storage evidence only: no Molten node runs.
            molten-cohort-kernel-tcp =
              let
                seed = 42;
                vms = 3;
                setupTicks = 200000;
                ticks = 400000;
                # Host wait to observe an in-KVM guest halt; wall time only.
                hostWatchdogUs = 1000;
                # projection_ref("command-index:1"); pinned by a wrapper unit test.
                boundaryRef = "blake3:0c71b4e13c08837deebd5ee6f57d7510543f4b8fff3c18e88d1b3e5ced5d401f";
                sourceRevision = self.rev or self.dirtyRev or "unrevisioned-path-flake";
                launch = ./fixtures/molten-cohort/probe-launch.json;
              in
              pkgs.runCommand "molten-cohort-kernel-tcp-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.b3sum
                    pkgs.jq
                    pkgs.openssh
                  ];
                  requiredSystemFeatures = [ "kvm" ];
                }
                ''
                  set -euo pipefail
                  mkdir -p "$out"
                  guest-cohort-run \
                    --kernel ${mkChaosKernel { virtioNet = true; }}/vmlinux \
                    --initrd ${initrd-molten-cohort-probe} \
                    --disk-image ${molten-cohort-disk-image} \
                    --vms ${toString vms} --seed ${toString seed} \
                    --setup-ticks ${toString setupTicks} --ticks ${toString ticks} \
                    --host-watchdog-us ${toString hostWatchdogUs} \
                    --stop-when-drained --out "$out/run" | tee "$out/run.txt"
                  for vm in $(seq 0 $((${toString vms} - 1))); do
                    grep -q "molten-cohort-probe guest=$vm tcp=ok storage=ok" "$out/run/serial/vm-$vm.log"
                  done

                  jq .observation_profile ${launch} > profile.json
                  jq .probe_workload ${launch} > workload.json
                  wrapper="blake3:$(b3sum --no-names ${guest-molten-cohort}/bin/chaoscontrol-molten-cohort-guest)"
                  launch_ref="blake3:$(b3sum --no-names ${launch})"
                  revision="blake3:$(printf '%s' '${sourceRevision}' | b3sum --no-names)"
                  jq -n --arg w "$wrapper" --arg l "$launch_ref" --arg r "$revision" \
                    '[range(0; ${toString vms}) | {guest_id: ., executable_ref: $w,
                      source_revision_ref: $r, adapter_ref: $w, launch_contract_ref: $l}]' \
                    > sources.json

                  guest-execution-bundle trust-init --campaign-id molten-cohort-kernel-tcp-probe \
                    --sources sources.json --out trust
                  guest-execution-bundle export --run "$out/run" --profile profile.json \
                    --workload workload.json --sources sources.json \
                    --boundary ${boundaryRef} --trust trust --out "$out/bundle" | tee "$out/export.txt"
                  guest-execution-bundle trust-retire --trust trust
                  test ! -e trust/campaign-key
                  guest-execution-bundle verify --bundle "$out/bundle" | tee "$out/verify.txt"
                  jq -e '.verdict == "pass" and .claim == "bounded-guest-observations"
                    and .evidence_class == "guest-execution"
                    and (.non_claims | index("production-trust") != null)' "$out/bundle/bundle.json"

                  # Negative controls: a changed signed bundle and a changed
                  # retained observation file must both fail verification.
                  cp -r "$out/bundle" tampered-bundle
                  chmod -R u+w tampered-bundle
                  jq '.verdict = "fail"' "$out/bundle/bundle.json" > tampered-bundle/bundle.json
                  if guest-execution-bundle verify --bundle tampered-bundle; then
                    echo "tampered bundle verified" >&2; exit 1
                  fi
                  cp -r "$out/bundle" tampered-observations
                  chmod -R u+w tampered-observations
                  jq '.[0].dropped = 1' "$out/bundle/run/observations.json" \
                    > tampered-observations/run/observations.json
                  if guest-execution-bundle verify --bundle tampered-observations; then
                    echo "tampered observations verified" >&2; exit 1
                  fi
                  echo "negative controls rejected" > "$out/negative-controls.txt"
                '';

            # KVM-required smoke gate for the snapshot-backed Raft replay rail.
            snapshot-replay-smoke =
              pkgs.runCommand "snapshot-replay-smoke-check"
                {
                  nativeBuildInputs = [
                    chaoscontrol
                    pkgs.coreutils
                  ];
                  requiredSystemFeatures = [ "kvm" ];
                }
                ''
                  cd ${./.}
                  KERNEL=${mkChaosKernel { virtioNet = true; }}/vmlinux \
                    INITRD=${initrd-raft} \
                    OUT=$out \
                    CHAOSCONTROL_CUTOVER_RECEIPT=${./contracts/campaign-cutover/receipt.json} \
                    ${pkgs.bash}/bin/bash ${./scripts/snapshot-replay-smoke.sh}
                '';

            local-multi-hypervisor-kvm-smoke =
              pkgs.runCommand "local-multi-hypervisor-kvm-smoke-check"
                {
                  nativeBuildInputs = [ localMultiHypervisorKvmSmoke ];
                  requiredSystemFeatures = [ "kvm" ];
                }
                ''
                  cd ${self}
                  tmp=$(mktemp -d)
                  passed=""
                  for attempt in 1 2 3; do
                    mkdir -p "$tmp/$attempt"
                    if local-multi-hypervisor-kvm-smoke --out "$tmp/$attempt"; then
                      passed="$tmp/$attempt"
                      break
                    fi
                    mkdir -p "$out/failed-attempt-$attempt"
                    cp -a "$tmp/$attempt"/. "$out/failed-attempt-$attempt"/
                  done
                  test -n "$passed"
                  cp -a "$passed"/. "$out"/
                  test -s "$out/campaign-plan.json"
                  test -s "$out/campaign-receipt.json"
                  test -s "$out/campaign-state.json"
                  test -s "$out/summary.txt"
                '';

            # Track the local sibling proof/style repos used by this workspace.
            tigerstyle-policy-registry = octet.checks.${system}.policy-registry;
            vm-cohort-adapter-octet-deny-all =
              (mkOctetConsumerCheck {
                inherit system;
                src = vmCohortAdapterOctetWorkspace;
                cargoLock = ./checks/vm-cohort-adapter-octet/Cargo.lock;
                packages = [ "chaoscontrol-vm-cohort-adapter" ];
                cargoExtraArgs = "--all-targets --all-features";
                nativeBuildInputs = [ pkgs.stdenv.cc ];
              }).overrideAttrs
                (_previous: {
                  DYLINT_RUSTFLAGS = "--deny warnings";
                });
            snapshot-descriptor-octet-deny-all =
              (mkOctetConsumerCheck {
                inherit system;
                src = tigerstyleSrc;
                cargoLock = ./Cargo.lock;
                packages = [ "chaoscontrol-snapshot-descriptor" ];
                cargoExtraArgs = "--all-targets --all-features";
                nativeBuildInputs = [ pkgs.stdenv.cc ];
              }).overrideAttrs
                (_previous: {
                  DYLINT_RUSTFLAGS = "--deny warnings";
                });
            tigerstyle-chaoscontrol-focused = mkOctetConsumerCheck {
              inherit system;
              src = tigerstyleSrc;
              cargoLock = ./Cargo.lock;
              nativeBuildInputs = [
                pkgs.llvmPackages.clang-unwrapped
                pkgs.bpftools
                pkgs.pkg-config
                pkgs.stdenv.cc
              ];
              buildInputs = [
                pkgs.elfutils
                pkgs.zlib
                pkgs.libbpf
              ];
              packages = [
                "chaoscontrol-protocol"
                "chaoscontrol-sdk"
                "chaoscontrol-fault"
                "chaoscontrol-vmm"
                "chaoscontrol-trace"
                "chaoscontrol-explore"
                "chaoscontrol-dashboard"
                "chaoscontrol-replay"
                "chaoscontrol-evidence"
                "chaoscontrol-guest"
                "chaoscontrol-raft-guest"
                "chaoscontrol-guest-net"
                "chaoscontrol-net-guest"
                "chaoscontrol-redb-guest"
                "chaoscontrol-rust-workload-guest"
              ];
              cargoExtraArgs = "--lib";
            };
            verified-logic-verus-proofs = trellis.checks.${system}.verus-proofs;

            # Simulation tests live in packages, not checks — they take
            # 10+ minutes and need /dev/kvm.  Run explicitly:
            #   nix build .#raft-sim
            #   nix build .#redb-sim
            #   nix run .#explore-raft
            #   nix run .#explore-redb
          };

          apps = {
            default = mkApp "Boot a ChaosControl VM from explicit kernel/initrd arguments." "${chaoscontrol}/bin/boot";
            boot = mkApp "Boot a ChaosControl VM from explicit kernel/initrd arguments." "${chaoscontrol}/bin/boot";
            guest-determinism-gate = mkApp "Run the bounded guest OS bit-exact drift gate." "${guestDeterminismGate}/bin/guest-determinism-gate";
            snapshot-demo = mkApp "Run the local ChaosControl snapshot demo." "${chaoscontrol}/bin/snapshot_demo";
            explore = mkApp "Run the ChaosControl explorer with caller-supplied arguments." "${chaoscontrol}/bin/chaoscontrol-explore";
            oci-intake = mkApp "Lower a bounded image topology into a guest process bundle." "${ociIntake}/bin/oci-intake";
            scaffold-rust-workload = mkApp "Copy the Rust workload harness template and write explicit local/VM promotion commands." "${scaffoldRustWorkload}/bin/scaffold-rust-workload";
            explore-raft =
              let
                wrapper = pkgs.writeShellApplication {
                  name = "explore-raft";
                  runtimeInputs = [ chaoscontrol ];
                  text = ''
                    chaoscontrol-explore run \
                      --kernel ${mkChaosKernel { virtioNet = true; }}/vmlinux \
                      --initrd ${initrd-raft} \
                      --vms 3 --rounds 100 --branches 8 --ticks 1000 \
                      --seed 42 --mode hybrid \
                      "$@"
                  '';
                };
              in
              mkApp "Run the bounded Raft exploration wrapper." "${wrapper}/bin/explore-raft";
            explore-redb =
              let
                wrapper = pkgs.writeShellApplication {
                  name = "explore-redb";
                  runtimeInputs = [ chaoscontrol ];
                  text = ''
                    chaoscontrol-explore run \
                      --kernel ${mkChaosKernel { }}/vmlinux \
                      --initrd ${initrd-redb} \
                      --disk-image ${redb-disk-image} \
                      --vms 1 --rounds 100 --branches 8 --ticks 5000 \
                      --seed 42 --mode hybrid \
                      "$@"
                  '';
                };
              in
              mkApp "Run the bounded redb exploration wrapper." "${wrapper}/bin/explore-redb";
            explore-sdk =
              let
                wrapper = pkgs.writeShellApplication {
                  name = "explore-sdk";
                  runtimeInputs = [ chaoscontrol ];
                  text = ''
                    chaoscontrol-explore run \
                      --kernel ${mkChaosKernel { }}/vmlinux \
                      --initrd ${initrd-sdk} \
                      --vms 1 --rounds 50 --branches 8 --ticks 500 \
                      --seed 42 --mode fault-schedule \
                      "$@"
                  '';
                };
              in
              mkApp "Run the SDK guest exploration wrapper." "${wrapper}/bin/explore-sdk";
            rust-workload-local-report =
              let
                wrapper = pkgs.writeShellApplication {
                  name = "rust-workload-local-report";
                  runtimeInputs = [
                    guest-rust-workload
                    chaoscontrol
                    pkgs.coreutils
                  ];
                  text = ''
                    out="''${1:-./chaoscontrol-rust-workload-local-report}"
                    mkdir -p "$out"
                    export CHAOSCONTROL_SDK_LOCAL_OUTPUT="$out/sdk.jsonl"
                    rm -f "$CHAOSCONTROL_SDK_LOCAL_OUTPUT"
                    chaoscontrol-rust-workload-guest
                    summarize-sdk-local-output \
                      --input "$CHAOSCONTROL_SDK_LOCAL_OUTPUT" \
                      --output "$out/report.json" \
                      --evidence-class instrumentation-dry-run
                    printf 'local report: %s\n' "$out/report.json"
                  '';
                };
              in
              mkApp "Generate the local rust-workload SDK instrumentation report." "${wrapper}/bin/rust-workload-local-report";
            explore-rust-workload =
              let
                wrapper = pkgs.writeShellApplication {
                  name = "explore-rust-workload";
                  runtimeInputs = [
                    chaoscontrol
                    pkgs.coreutils
                  ];
                  text = ''
                    out="''${1:-./chaoscontrol-rust-workload-vm-report}"
                    shift || true
                    mkdir -p "$out"
                    printf '{"schema":"chaoscontrol.vm_campaign.classification.v1","evidence_class":"bounded-vm-campaign","initrd":"%s","replay_boundary":"campaign output may contain VM execution evidence; standalone replay proof still requires replay/minimization artifacts"}\n' \
                      "${initrd-rust-workload}" > "$out/evidence-classification.json"
                    chaoscontrol-explore run \
                      --kernel ${mkChaosKernel { kcov = true; }}/vmlinux \
                      --initrd ${initrd-rust-workload} \
                      --vms 1 --rounds 5 --branches 4 --ticks 500 \
                      --seed 42 --mode fault-schedule \
                      --output "$out" \
                      "$@"
                    printf 'vm campaign output: %s\n' "$out"
                  '';
                };
              in
              mkApp "Run the bounded rust-workload VM campaign wrapper." "${wrapper}/bin/explore-rust-workload";
            raft-accepted-verdict-dogfood = mkApp "Run the accepted-verdict Raft dogfood proof rail." "${acceptedVerdictDogfood.raft}/bin/raft-accepted-verdict-dogfood";
            redb-accepted-verdict-dogfood = mkApp "Run the accepted-verdict redb dogfood proof rail." "${acceptedVerdictDogfood.redb}/bin/redb-accepted-verdict-dogfood";
            net-accepted-verdict-dogfood = mkApp "Run the accepted-verdict network dogfood proof rail." "${acceptedVerdictDogfood.net}/bin/net-accepted-verdict-dogfood";
            rust-workload-accepted-verdict-dogfood = mkApp "Run the accepted-verdict rust-workload dogfood proof rail." "${acceptedVerdictDogfood.rust-workload}/bin/rust-workload-accepted-verdict-dogfood";
            fresh-rust-workload-proof = mkApp "Build a Rust scaffold and run the bounded onboarding proof classification." "${freshRustWorkloadProof}/bin/fresh-rust-workload-proof";
            check-kvm-release-matrix = mkApp "Validate the typed KVM release matrix and adversarial receipt fixtures." "${chaoscontrol}/bin/check-kvm-release-matrix";
            kvm-release-matrix = mkApp "Run the required bounded KVM release matrix and emit one receipt." "${chaoscontrol}/bin/run-kvm-release-matrix";
            fuzz-smoke = mkApp "Run a bounded libFuzzer smoke over guest-controlled protocol frames and virtio planners (nightly toolchain, network required)." "${
              pkgs.writeShellApplication {
                name = "fuzz-smoke";
                runtimeInputs = [
                  pkgs.rust-bin.nightly.latest.default
                  pkgs.clang
                  pkgs.git
                  pkgs.coreutils
                ];
                text = ''
                  exec bash ${./scripts/fuzz-smoke.sh} "$@"
                '';
              }
            }/bin/fuzz-smoke";
            minimal-boot-smoke = mkApp "Boot the minimal allnoconfig kernel with a static busybox init and require its marker." "${
              pkgs.writeShellApplication {
                name = "minimal-boot-smoke";
                runtimeInputs = [
                  pkgs.coreutils
                  pkgs.gnugrep
                ];
                text = ''
                  set -euo pipefail
                  log="$(mktemp)"
                  pid=""
                  cleanup() {
                    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
                      kill -TERM "$pid" 2>/dev/null || true
                      sleep 1
                      kill -KILL "$pid" 2>/dev/null || true
                      wait "$pid" 2>/dev/null || true
                    fi
                    rm -f "$log"
                  }
                  trap cleanup EXIT
                  ${chaoscontrol}/bin/boot ${hardenedMinimalKernel}/vmlinux ${minimalBootInitrd} >"$log" 2>&1 &
                  pid=$!
                  marker=0
                  for _ in $(seq 1 60); do
                    if grep -q 'minimal-boot-ok' "$log"; then
                      marker=1
                      break
                    fi
                    if ! kill -0 "$pid" 2>/dev/null; then
                      break
                    fi
                    sleep 1
                  done
                  if [ "$marker" -ne 1 ]; then
                    echo "minimal boot smoke: init marker missing" >&2
                    tail -40 "$log" >&2
                    exit 1
                  fi
                  for _ in $(seq 1 20); do
                    if ! kill -0 "$pid" 2>/dev/null; then
                      break
                    fi
                    sleep 1
                  done
                  if kill -0 "$pid" 2>/dev/null; then
                    echo "minimal boot smoke: VM did not stop after the init halt" >&2
                    tail -20 "$log" >&2
                    exit 1
                  fi
                  status=0
                  wait "$pid" || status=$?
                  if [ "$status" -ne 0 ]; then
                    echo "minimal boot smoke: VM exited with status $status" >&2
                    tail -20 "$log" >&2
                    exit "$status"
                  fi
                  if grep -q 'Power off not available: System halted instead' "$log"; then
                    echo "minimal boot smoke: ok (init ran; VM halted instead of powering off)"
                  else
                    echo "minimal boot smoke: ok (init ran)"
                  fi
                '';
              }
            }/bin/minimal-boot-smoke";
            replay-readiness = mkApp "Run committed replay readiness gates and optionally one dogfood rail." "${replayReadiness}/bin/replay-readiness";
            vm-determinism-drift = mkApp "Run the bounded hide-tsc VM determinism drift gate and emit a receipt." "${vmDeterminismDrift}/bin/vm-determinism-drift";
            vm-determinism-matrix = mkApp "Run the bounded hide-tsc VM determinism matrix rail and emit receipts." "${vmDeterminismMatrix}/bin/vm-determinism-matrix";
            replay-readiness-summary = mkApp "Summarize a replay readiness receipt." "${replayReadinessSummary}/bin/replay-readiness-summary";
            replay-readiness-dashboard = mkApp "Render a replay readiness receipt as an HTML dashboard." "${replayReadinessDashboard}/bin/replay-readiness-dashboard";
            replay-readiness-triage = mkApp "Render a local operator triage runbook from a replay readiness receipt." "${replayReadinessTriage}/bin/replay-readiness-triage";
            replay-readiness-fleet-index = mkApp "Render a static multi-receipt fleet triage index." "${replayReadinessFleetIndex}/bin/replay-readiness-fleet-index";
            replay-readiness-decision-receipt = mkApp "Write or validate a bounded local replay-readiness decision receipt." "${replayReadinessDecisionReceipt}/bin/replay-readiness-decision-receipt";
            replay-readiness-scheduler-receipt = mkApp "Write or validate a bounded local replay-readiness scheduler receipt." "${replayReadinessSchedulerReceipt}/bin/replay-readiness-scheduler-receipt";
            in-process-simulator-receipt = mkApp "Emit or validate a bounded in-process simulator receipt." "${inProcessSimulatorReceipt}/bin/in-process-simulator-receipt";
            local-multi-hypervisor-kvm-smoke = mkApp "Run the bounded local KVM multi-hypervisor replay-readiness smoke rail." "${localMultiHypervisorKvmSmoke}/bin/local-multi-hypervisor-kvm-smoke";
            replay-readiness-readme-status = mkApp "Check README replay-readiness status against a receipt." "${replayReadinessReadmeStatus}/bin/replay-readiness-readme-status";
          };

          devShell = pkgs.mkShell {
            buildInputs = [
              cargoExactRevisions
              (pkgs.rust-bin.stable.latest.default.override {
                extensions = [
                  "rust-src"
                  "rust-analyzer"
                ];
                targets = [ "x86_64-unknown-linux-musl" ];
              })
              pkgs.cargo-watch
              pkgs.cargo-edit
              pkgs.nickel

              # eBPF tracing harness
              pkgs.clang
              pkgs.libbpf
              pkgs.bpftools
              pkgs.elfutils
              pkgs.zlib
              pkgs.pkg-config

              # Guest binary (musl static linking)
              pkgs.pkgsCross.musl64.stdenv.cc

              # Local sibling proof/style tools
              octet.packages.${system}.cargo-tigerstyle
              octet.packages.${system}.tigerstyle-standards
              trellis.packages.${system}.verified-logic

              # Nix formatting (matches CI check)
              pkgs.nixfmt
            ];

            nativeBuildInputs = [ pkgs.pkg-config ];

            CLANG = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";

            shellHook = ''
              export PATH="$PWD/scripts:$PATH"

              echo "ChaosControl development environment"
              echo "Rust: $(rustc --version)"
              echo "Clang: $(clang --version | head -1)"
              echo ""
              echo "Commands:"
              echo "  cargo build              Build VMM + tools"
              echo "  cargo test               Run unit tests"
              echo "  cargo clippy             Lint"
              echo ""
              echo "Guests & Initrds (Nix):"
              echo "  nix build .#guest-raft   Build Raft guest binary"
              echo "  nix build .#initrd-raft  Build Raft initrd image"
              echo "  nix build .#guest-sdk    Build SDK guest binary"
              echo "  nix build .#guest-net    Build net guest binary"
              echo ""
              echo "Exploration:"
              echo "  nix run .#explore-raft   Run Raft exploration (builds everything)"
              echo "  nix run .#explore        Run explorer with manual args"
              echo ""
              echo "Kernels:"
              echo "  nix build .#net-vmlinux       Virtio-net kernel"
              echo "  nix build .#kcov-vmlinux      KCOV kernel"
              echo "  nix build .#kcov-net-vmlinux  Both"
              echo ""
              echo "CI:"
              echo "  nix flake check          All checks (build, test, clippy, fmt)"
              echo "  nix build .#raft-sim     Run simulation test (needs KVM, ~10 min)"
            '';
          };
        }
      );
    in
    {
      packages = forAllSystems (system: eachSystem.${system}.packages);
      checks = forAllSystems (system: eachSystem.${system}.checks);
      apps = forAllSystems (system: eachSystem.${system}.apps);
      devShells = forAllSystems (system: {
        default = eachSystem.${system}.devShell;
      });
      lib = forAllSystems (system: {
        inherit (eachSystem.${system}) mkChaosInitrd mkChaosKernel mkChaosTest;
      });
    };
}
