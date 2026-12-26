# M7 fixture provenance

Work item: M7-FFI-MOBILE-001.

The M7 fixtures are hand-authored synthetic contracts. `abi_contract.json`
defines bounded, public ABI method names and input/timeout limits;
`version_manifest.json` exercises schema/target/digest validation with
`.invalid` URLs, repeated placeholder digests and tiny sentinel sizes; and
`fixture_provenance.json` records the per-file origin and SHA-256 of the two
contract payloads. None is a distributable package manifest or release asset.

No production AAR/XCFramework, published asset digest, real credential/device
identifier, DRM KeyMaterial, Go implementation code or Go test source is part of
these fixtures. The M8 manifest inventories files under fixtures/m1–m7 and checks
provenance, non-reserved URLs and obvious secret markers; schema v2 does not pin
per-file Git blob object IDs.

Verification: `cargo run --locked -p parity-cli -- verify-m7` and
`cargo run --locked -p parity-cli -- verify-m8`.

This evidence remains synthetic/offline. Independent audit must complete
PM-FIXTURE-029, and AUD-M0-002 remains a separate pre-release source-rights gate.
