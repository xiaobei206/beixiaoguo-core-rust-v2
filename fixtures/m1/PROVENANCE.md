# M1 fixture provenance

Work item: M1 model and serialization contracts.

The M1 corpus is a set of hand-authored, offline JSON contract fixtures for DTO
serialization, optional/null fields, defaults, device metadata and registration
response parsing. Values visible in the corpus are deterministic test constants:
for example, the device is labelled `Synthetic` / `Model-X`, and UUID-like
identifiers are reserved examples. They are not production identities.

No live service response, account/session cookie, credential, media payload, Go
source, or Go test file is included. The pinned Go Core snapshot is used only as
a behavioural reference; fixture inputs and expected output JSON are authored
as independent test data. The global M8 manifest pins every M1 file by its Git
blob object ID, and `verify-m8` rechecks exact file identity and corpus coverage.

Verification: `cargo run --locked -p parity-cli -- verify-m1 fixtures/m1` and
`cargo run --locked -p parity-cli -- verify-m8`.

This provenance note documents the checked-in synthetic intent; the independent
M8 auditor must still complete the global fixture review under PM-FIXTURE-029.
It does not grant upstream source/reuse rights or close AUD-M0-002.
