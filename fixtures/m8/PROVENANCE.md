# M8 global fixture audit contract

The fixture manifest inventories 120 regular files across fixtures/m1 through
fixtures/m7 as the candidate corpus: **116 files inherited from the verified M8
base** and **four M8-authored provenance supplements**. The base revision is
`5bf7a6325001b95307760f2cfc32022947fa1570`. The independent M8 audit checked all 116 inherited entries
against that base tree and confirmed their Git blob IDs matched.

The following provenance supplements were absent at the base revision and were
first introduced together by M8 bootstrap commit
`1a2876b276c724b79175cd80b82055d9e4f52c24` (whose parent is the base revision):

- m1/PROVENANCE.md
- m2/PROVENANCE.md
- m3/PROVENANCE.md
- m7/PROVENANCE.md

The manifest source map records that distinction explicitly. These four files
are M8-created documentation supplements; they must not be described as files
that existed at the M8 base. Their origin revision records when they entered
this repository, not independent proof of authorship, copyright ownership,
source rights or permission to redistribute.

The current `fixture_manifest.json` does not pin per-file `git_blob_sha1`
values. Its verifier checks the declared path set, rejects symlinks and
oversized files, checks provenance records, scans for obvious secret
markers/non-reserved URLs, and executes the existing M1–M7 semantic fixture
verifiers. These checks are not exact-byte Git-object pins, signatures,
provenance certificates or proof of legal rights. The workspace MSRV is
Rust 1.88.0; release/CI toolchains must stay aligned with that declaration.

New guest-cookie cases in guest_cookie_cases.json are synthetic
input/expected-behaviour pairs for the M6 accepted follow-up; they contain no
live cookies. M8 itself and these new files are intentionally outside the
m1–m7 manifest to avoid self-reference.

This mechanism establishes a manifest path-set contract and basic static
guardrails only. It does not prove exact-byte fixture identity, that every
historical fixture was originally authored independently, third-party rights,
live upstream behaviour, or substitute for independent Auditor review. Those
limitations describe what the fixture verifier proves; they are not additional
release gates. Release eligibility is determined by the configured CI and
Release workflow, without a separate PM-FIXTURE-029 or AUD-M0-002 approval step.
