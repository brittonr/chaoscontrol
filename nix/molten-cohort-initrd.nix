# Assemble ChaosControl's newc archive for one Molten cohort guest initrd
# (contract `chaoscontrol.molten-cohort-guest.v1`,
# docs/molten-cohort-guest-contract.md): the static wrapper as /init and the
# admitted launch file.
#
# A node-mode campaign (`scripts/molten-cohort-campaign`) places two more
# archives before this one: the per-campaign cohort input and Aspen's
# `image/molten-guest.cpio` (/molten/bin/molten-guest-node and its runtime-only
# /nix/store closure), both uncompressed. Linux unpacks concatenated archives
# in order and no path overlaps, so no side rewrites another's paths.
{
  pkgs,
  wrapper,
  launch,
  name ? "chaoscontrol-initrd-molten-cohort",
}:
pkgs.runCommand name
  {
    nativeBuildInputs = [
      pkgs.cpio
      pkgs.jq
    ];
  }
  ''
    mkdir -p root/{dev,proc,sys,sys/kernel/debug,etc/molten-cohort,run,root,tmp,var/lib/molten-cohort}
    cp ${wrapper}/bin/chaoscontrol-molten-cohort-guest root/init
    chmod 0755 root/init
    jq -e '.schema == "chaoscontrol.molten-cohort-launch.v1"' ${launch} > /dev/null
    cp ${launch} root/etc/molten-cohort/launch.json
    (cd root && find . -print0 | sort -z | cpio --null -o -H newc --quiet) | gzip -9n > $out
  ''
