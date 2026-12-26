# M2 fixture provenance

Work item: M2 device registration, signing-input validation and transport defaults.

All M2 entries are hand-authored synthetic parser/contract vectors. Registration
responses use invented device/install IDs and sentinel EGDI values. Signing
vectors intentionally use reserved `.invalid` endpoints and fixed timestamps to
exercise route/query validation, including malformed and duplicate query fields.
Transport defaults and rejection codes are local test inputs rather than copied
HTTP captures.

No real signing secret, access token, account identifier, live response, Go
implementation source, or Go test bytes are included. The Go Core is a behaviour
reference only; it is not the origin of these JSON payload bytes. The M8 fixture
manifest validates the declared directory inventory and provenance/safety checks;
schema v2 does not pin per-file Git blob object IDs.

Verification: `cargo run --locked -p parity-cli -- verify-m2 fixtures/m2` and
`cargo run --locked -p parity-cli -- verify-m8`.

PM-FIXTURE-029 remains open until independent M8 review confirms this corpus-wide
provenance assessment. This note is not a source-rights determination; AUD-M0-002
remains a mandatory pre-public-release gate.
