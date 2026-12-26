# M3 fixture provenance

Work item: M3 catalog, search, series, danmaku and response/error parity.

M3 JSON files are deterministic offline test vectors for catalog and API DTOs.
The corpus includes response-shaped payloads, expected normalized models,
empty/missing/malformed-field cases and synthetic service-error envelopes.
Identifiers such as the 7100… / 7200… values, sample titles and profile fields
are test sentinels; they are not asserted to be live content or real accounts.
The M8 corpus verifier checks the declared path set and provenance metadata, and
rejects non-reserved network URLs and obvious credential material. Manifest schema
v2 does not pin exact Git blob identities for each checked-in file.

The fixtures are independent test data, not captured upstream responses and not
copied Go source/tests. The pinned Go implementation remains a compatibility
reference only. No account token, cookie, password, signing secret, real device
profile or commercial media is intended or required by these tests.

Verification: `cargo run --locked -p parity-cli -- verify-m3 fixtures/m3` and
`cargo run --locked -p parity-cli -- verify-m8`.

This is a candidate provenance statement; independent AUDITOR must still make the
PM-FIXTURE-029 global decision. No source/reuse rights are granted here, and
AUD-M0-002 remains open until rights and redistribution authority are verified.
