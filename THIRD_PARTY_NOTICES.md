# Third-Party Notices

## mm3a-studio snapshot

- Source: https://github.com/awsl1414/mm3a-studio
- Snapshot commit: `746bfdeae278b9779f6c08145112338cd19f9d0f`
- Location: `reference/mm3a-studio/`
- Snapshot date: 2027-01-01

The upstream README and package metadata describe the project as MIT-licensed. However, at the time this snapshot was taken:

- no `LICENSE` file was present in the repository tree;
- the GitHub API returned `license: null`;
- no release or tag was present (the README nevertheless advertises `v1.0.0`).

The snapshot is included only as local engineering reference so that an agent can work without network access to the original repository. **Do not publicly redistribute this snapshot or derived code until the upstream license and the origin/rights of the embedded firmware patch material are confirmed.** No license is granted to the proprietary MOONDROP firmware; `firmware-cache/` is git-ignored and must remain local.

Our own files in this repository are private work-in-progress unless a license is added by the owner.


## Locally reused sources (mm3aExtra)

The following copies are maintained as our own working code and are derived from the upstream snapshot above (upstream HEAD `746bfde`, 2027-01-01):

- `crates/mm3a-fot/` — copy of `reference/mm3a-studio/crates/mm3a-fot/` (container parser/repacker, bundle patcher, BLE FF15 OTA state machine). `crates/mm3a-fw` extends it with the `v2-mini` profile and CLI.
- `crates/mm3a-protocol/` — copy of `reference/mm3a-studio/crates/mm3a-protocol/` (zero-I/O USB HID / BLE GAIA / NVRAM protocol types). Used for HID frame codecs and constants.
- `firmware/` — copy of `reference/mm3a-studio/firmware/` minus `__pycache__` (profiles, bundles, RV32IMC assembly patches, Python build/verification tools, baseline manifest). `v2-mini` additions live only here and in our crates.

The same redistribution caveat as above applies to these copies. They are local work-in-progress, not a license grant.

- `crates/mm3a-transport/` — copy of `reference/mm3a-studio/crates/mm3a-transport/` (async HID/BLE transport traits, native BLE GATT FF12/FF14/FF15 and GAIA 1100 paths, device identity gates). Used by `mm3a-fw flash` for the BLE FF15 OTA transport.
- `docs/research/reports/06-firmware-3way-diff-sleep-power-usb-dfu.md` and `docs/research/reports/11-unified-firmware-v2-blueprint.md` — copies of the two upstream analysis reports referenced by `firmware/baselines/manifest.json`, so the vendored `manifest_loader.py` documentation-path validation works self-contained.
