# Release Source-Rights and License Inventory — owner risk disposition

Status: **CLOSED / OWNER-ACCEPTED UNVERIFIED**  
AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE: CLOSED  
PM-FIXTURE-029_GLOBAL_AUDIT: CLOSED  
resolved_build_tool_license_gate: CLOSED  
NOTICE_ATTRIBUTION_GATE: CLOSED  
Work item: `RELEASE-RIGHTS-LICENSE-GATES-001`  
Release-pipeline remediation base SHA: `8e713ab94963be450059e11098081e382c3ea08a`

This document records the owner's explicit decision to close four internal release gates while leaving source-rights and third-party license details UNVERIFIED. No independent source-similarity, fixture-rights or complete dependency-license audit is claimed. CLOSED means OWNER-ACCEPTED RISK; it is not proof that all third-party terms have been satisfied and grants no rights belonging to others.

## 1. Repository license and dependency policy

- Root `LICENSE` declares MIT. Workspace Cargo manifests currently inherit `license = "MIT"`.
- `deny.toml` allows MIT, Apache-2.0, ISC, BSD-2-Clause, BSD-3-Clause, Zlib, Unicode-3.0, MPL-2.0, CDLA-Permissive-2.0 and OpenSSL license identifiers; wildcard dependencies and unknown registries/Git sources are denied, while multiple versions warn. Rust Fast CI runs the configured cargo-deny advisory, ban, license and source checks. This policy documents the configured allow-list, not independent legal clearance of every resolved artifact.
- The original M8 fixture Git-blob SHA-1 function used bounded safe Rust and the standard library without adding a Cargo dependency. Later PR #13 CENC integration pins `zeroize = 1.9.2` in `core-media` and `core-ffi` for key-buffer zeroization. The exact PR #13 candidate passed configured Cargo advisory/license/source checks; those automated checks do not substitute for an independent full source-rights or third-party licensing opinion.
- The live exact-candidate Rust Fast CI result, Cargo.lock dependency inventory, resolved license text and any transitive build/test tool license still need independent review on the final code SHA. A repository MIT declaration does not transfer copyright or third-party rights.

## 2. Upstream/reference sources

| Source / material | Intended use documented by the project | Evidence currently available | Decision |
|---|---|---|---|
| `xiaobei206/beixiaoguo-core` Go Core | Behaviour and compatibility reference; pinned M0 baseline is intended to anchor parity comparisons | Owner states Go Core and Rust Core are the owner's own projects and Rust implementation was planned as self-built from the start | **OWNER-ACCEPTED / UNVERIFIED** — no independent code-similarity audit is claimed |
| `Amor5207/lvguo-core` | GPL-3.0 technical reference only; project charter says clean-room abstraction, not a runtime dependency | Project documents the intended boundary; this owner disposition is not an independent source-diff/similarity audit | **OWNER-ACCEPTED / UNVERIFIED** — reference use is accepted as a project-owner risk decision; no third-party code is declared legally cleared |
| Other upstream data, captured responses, cookies, credentials, commercial media or DRM material | Not intended to be embedded in the repository or release | M1–M8 corpus uses an exact-file manifest and static markers; these checks are evidence, not proof of original provenance | **OWNER-ACCEPTED / UNVERIFIED** — owner accepts residual fixture-origin uncertainty without independent per-file rights review |
| Rust crates and build tools | Dependency use governed by Cargo manifests/lockfile and the configured cargo-deny license allow-list | CI keeps cargo-deny checks and package evidence collectors; some vendor/toolchain terms and missing metadata are not independently reviewed here | **OWNER-ACCEPTED / UNVERIFIED** — unknown metadata is not represented as confirmed compliant |

## 3. Fixture and generated-file provenance

- `fixtures/m8/fixture_manifest.json` distinguishes 116 regular files inherited from base `5bf7a6325001b95307760f2cfc32022947fa1570` from four M8-authored supplements (`m1/PROVENANCE.md`, `m2/PROVENANCE.md`, `m3/PROVENANCE.md`, and `m7/PROVENANCE.md`). Those four files were absent at the base and were first added by M8 bootstrap commit `1a2876b276c724b79175cd80b82055d9e4f52c24`, whose parent is the base. The manifest records this origin map; its commit IDs and blob hashes do not independently prove authorship, copyright ownership or redistribution rights.
- New provenance files describe intended synthetic-only fixtures; existing M4/M5/M6/M7 provenance records are retained. The manifest detects byte drift and path-set changes. Git blob IDs are not cryptographic signatures and cannot substantiate authorship or legal rights.
- M7 public C headers are generated from the FFI public API by the pinned cbindgen tool. The final release must retain the generator version, regenerate/compare the header, and include its license/attribution if required.
- Package/SDK docs, the AAR and XCFramework must be generated from the exact approved code SHA. CI artifacts and synthetic manifests are not distributable release assets unless separately verified and authorized.

## 4. Maintainer decision and practical boundary

The project owner explicitly requests that the four gates below be closed without waiting for an independent legal/source audit. The owner's stated project facts are that Go Core and Rust Core are the owner's own projects, the Rust implementation was planned as self-built from the start, and other repositories were technical references rather than an instruction to copy their source. These are owner-supplied facts; this record does not claim an independent similarity audit.

- The upstream-source gate is closed by the owner's acceptance of source-origin risk. This is not a claim that any third-party source becomes licensed by the owner's decision.
- The fixture gate is closed by owner risk acceptance. The manifest and provenance files remain useful engineering evidence but are not represented as legal proof.
- The resolved build/tool license gate is closed as an internal release blocker by owner risk acceptance. CI still runs the configured cargo-deny checks; inventory collectors still preserve declared licenses and missing metadata. Unknown toolchain/vendor terms are not reclassified as reviewed.
- The NOTICE/attribution gate is closed as an independent-review blocker by owner risk acceptance. Collected third-party license/NOTICE files remain part of the release evidence/package. This record does not claim each dependency's obligations were individually verified.

A per-release maintainer approval must still bind the exact source SHA, tag and immutable asset bundle. Artifact hashes, source/tag identity checks, reproducible packaging and applicable automated tests remain. This file does not itself authorize a particular future tag or attest that third-party license details were independently verified.

## 5. Current gate disposition

All four gate fields in the canonical block at the top of this document are **CLOSED / OWNER-ACCEPTED UNVERIFIED**. This is a maintainer risk disposition, not an independent audit result or legal opinion.

- `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE`: **CLOSED by owner risk acceptance; source similarity and third-party source rights remain unverified**.
- `PM-FIXTURE-029_GLOBAL_AUDIT`: **CLOSED by owner risk acceptance; no independent per-file rights audit is claimed**.
- `resolved_build_tool_license_gate`: **CLOSED by owner risk acceptance; automated Cargo checks remain, full toolchain license review is unverified**.
- `NOTICE_ATTRIBUTION_GATE`: **CLOSED by owner risk acceptance; no claim is made that every third-party notice requirement was independently reviewed**.
- `AUD-M6-007_TECHNICALLY_REMEDIATED_REVIEWER_ACCEPTED`: the independent Reviewer accepted the Go-compatible Set-Cookie remediation and synthetic regression evidence. This technical compatibility disposition does not close source-rights or fixture-provenance gates.
- `AUD-M7-018_ANDROID_API24_PACKAGE_ALTERNATIVE_REVIEWER_ACCEPTED`: the independent Reviewer accepted the documented API-24 package alternative (`minSdk = 24`, ABIs `arm64-v8a` and `x86_64`) based on the exact-head build/package and consumer smoke evidence. This is not a claim of API-23 or physical-device support.
- This gate-closure decision alone does not authorize a particular tag or publication. A release still requires exact-source/tag owner approval and normal CI/asset-integrity checks.


## 6. Release-pipeline generated evidence and retained decisions

The release candidate pipeline now defines machine-generated evidence for the exact source commit; it does not turn the evidence into a legal decision.

- The package step resolves the Cargo graph using `cargo metadata --all-features --locked` plus the checked-in `Cargo.lock`. It emits an SPDX 2.3 JSON SBOM and a TSV containing the declared license expression/source/checksum and copied license/NOTICE paths. Collection honors Cargo metadata's explicit license_file and performs a deterministic bounded nested scan (depth, entry, file-count and byte caps); symlinks and path-traversal paths are rejected, and missing paths or scan-limit omissions remain unresolved.
- The Android runner records the actual Rust/Java/Gradle/CMake/Android SDK and NDK versions reported during the build, plus Gradle build-environment and release/runtime dependency reports. The iOS runner records the actual macOS, Xcode, Swift, Rust and iOS/iOS Simulator SDK versions reported during the XCFramework build. These are runner-time observations; moving runner images or action tags may change them.
- The assembled candidate job requires the AAR, XCFramework archive, C header, SDK documentation archive, SPDX SBOM and the license/toolchain inventories, verifies the package containers, calculates SHA-256 for every assembled top-level file, and uploads a non-publishing Actions artifact. A checksum file attached to a future Release is intended to describe the exact attached files, not the workflow ZIP or source tree.
- A public tag build additionally rejects unresolved Cargo license identifiers or missing license/notice text discovered for registry/Git packages. This check cannot prove that every external build tool's terms have been satisfied, that all notices are legally sufficient, or that any upstream source/fixture has redistribution rights. The Android, Apple and action/toolchain inventories still require independent human license/NOTICE review against the exact candidate and asset set.
- The pipeline deliberately does not create `docs/RELEASE_RIGHTS_APPROVAL.md`, set an approval status, create a tag, or publish from a branch push, pull request or manual dispatch. Tag publication remains fail-closed unless a separately authorized approval document binds `status: APPROVED`, the exact code SHA, the exact tag, a substantive scope and reviewable authorization evidence.

The earlier independent-review blocking text is superseded by the maintainer decision in Sections 4–5: all four gates are CLOSED as OWNER-ACCEPTED UNVERIFIED. The inventory remains informative evidence and does not claim independent review.


## 7. Android/Gradle dependency and toolchain license evidence collector

The release-pipeline remediation adds `bindings/scripts/collect-gradle-license-inventory.py` and a synthetic unit test. On the native Android release runner, after the actual Gradle reports and toolchain version inventory are produced, the collector:

- Parses exact resolved coordinates from the Gradle build/plugin classpath, release runtime dependency graph, and Android test runtime graph, preserving the report filename, source line, and whole-report SHA-256 as evidence.
- Reads matching cached Maven POM files, records the POM SHA-256, declared license names/URLs, and follows parent POM metadata where it is available. Missing POMs, missing license declarations, and unresolved parent metadata are surfaced as `NOASSERTION`; they are never guessed from the component name.
- Copies available LICENSE/LICENCE/COPYING/NOTICE/PATENTS/COPYRIGHT and conventional license-directory files from the resolved cached JAR/AAR/ZIP artifacts into a timestamp-normalized evidence ZIP. The inventory records when no applicable text is found. Archive scanning is size- and count-limited.
- Records the Android SDK package XML for the configured platform-tools, Android 35 platform, build-tools 35.0.0, NDK 27.2.12479018 and SDK CMake 3.22.1 packages. If a package XML references a local SDK license acceptance file, the collector records its SHA-256 as an **acceptance hash only**; that hash is not represented as the full license text.
- Separates Gradle build/plugin classpath, production runtime dependency graph, test runtime dependency graph and CI-host tool/SDK rows. Graph membership is not used to assert a component is embedded in the AAR; the packaged AAR is inspected independently.
- Writes `android-component-license-inventory.tsv`, `android-component-license-files.zip`, `android-component-license-report.md` and `android-component-license-summary.json`. The release candidate assembler requires these files, confirms they match the Cargo package metadata's exact source SHA, checks the review status is still OPEN, tests the license ZIP, and includes them in the final top-level SHA-256 manifest.
- Runs synthetic tests offline for resolved-version selection, POM license parsing, license/NOTICE extraction, SDK package/license-hash mapping, scope attribution, ZIP normalization, and visible missing-metadata behavior.

The collector is evidence generation, not a license validator or legal approval. It deliberately leaves its review status at `OPEN_PENDING_INDEPENDENT_REVIEW`. Vendor terms for the JDK, Gradle distribution/plugins, Android SDK/NDK/build tools, Xcode/Swift/Apple SDKs and GitHub Actions still require independent version-specific review; toolchain version output alone is not a license text. A clean Cargo `cargo-deny` result is not the cross-platform license audit. All four gates above are CLOSED as OWNER-ACCEPTED UNVERIFIED; no independent license/NOTICE review is claimed.


## 8. Two-phase immutable bundle review and publish-only authorization

The Release workflow keeps bundle construction, authorization, and publication as separate operations. It has three dispatch modes; the safe default is preflight-only.

1. **Non-publishing exact-source preflight.** preflight-only verifies that source_sha is a well-formed 40-character SHA equal to the dispatched ref and checkout. It can run on a development branch to verify formatting, Clippy, workspace build/tests, M1–M8 fixtures, V103 registration/heartbeat parity, generated header/ABI, cargo-deny, SPDX and package/authorization regression tests. This mode does not build Android/iOS release assets, assemble or upload the immutable release bundle, create a tag, or publish a Release.
2. **Build the exact release candidate.** An authorized operator dispatches .github/workflows/release.yml from main with mode=build-candidate, exact source_sha, and semantic release_tag. The workflow requires github.ref == refs/heads/main, the selected source SHA to equal the dispatched main SHA, and main not to move before build starts. It builds the exact source SHA, including Android AAR, iOS 15 XCFramework, generated C header, SDK documentation, Cargo/Gradle/toolchain/license evidence and SPDX SBOM. Assembly requires the exact 20-file asset set, adds source/run/workflow/validator provenance, computes SHA256SUMS.txt, verifies every hash, and uploads the non-publishing release-candidate-bundle artifact. It creates no tag, per-release authorization, GitHub Release, or public assets.
3. **Record the exact-bundle owner disposition.** After the build run completes, the maintainer records schema-version-2 docs/RELEASE_LICENSE_DISPOSITION.json on main, bound to the source SHA, tag, build run ID, artifact ID/digest, bundle-manifest SHA-256 and each required evidence-file SHA-256. OWNER_ACCEPTED_UNVERIFIED explicitly records risk acceptance without claiming independent component review; an independently approved disposition must cover every required review row, unresolved exception and toolchain/NOTICE file. The maintainer separately records docs/RELEASE_RIGHTS_APPROVAL.md on main, binding the exact source SHA/tag and scope. The publish-only job validates the configured main-protection/owner-waiver disposition and binds its SHA/inventory hash into authorization provenance; general gate status does not replace authorization of the exact source/tag/artifact for a specific release.
4. **Publish-only from the authorization snapshot.** The operator dispatches mode=publish-only from main, supplying the same source SHA/tag and original build run/artifact IDs. This job verifies the successful exact-source build run and immutable artifact digest, downloads that artifact, validates source/tag binding, and confirms the workflow, validator and packaging scripts have not drifted. It reads the current authorization snapshot from main and rejects changes to the source SHA, tag, approval/disposition, governance waiver/protection evidence, main SHA, artifact digest, manifest, evidence hashes, or validator identity.
5. **Byte-for-byte publication.** After fail-closed validation, the publisher publishes the already-authorized bundle without rebuilding any asset, downloads the actual Release assets, and compares the exact file set and every SHA-256 with the immutable bundle. If the artifact expires, the build and exact-bundle disposition must be repeated for the new run/artifact/manifest.

All release asset-build, bundle-assembly and publish jobs require github.ref == refs/heads/main; only the non-publishing verification mode can target a development branch. A successful Rust/mobile CI or preflight is not itself a per-release authorization and cannot publish a tag or release.
## 9. Version-2 authorization contract and owner risk disposition

The release authorization validator is `bindings/scripts/validate-release-authorization.py`; synthetic non-publishing end-to-end tests are in `bindings/scripts/test-release-authorization.py`. The schema-version-2 disposition may record an independent review (`APPROVED`) or owner risk acceptance (`OWNER_ACCEPTED_UNVERIFIED`). Both paths bind the exact source/tag and immutable artifact evidence; the owner path does not claim per-component review.

- Exact `source_sha` and `approved_tag`.
- Exact `build_run_id`, `build_artifact_id`, GitHub Actions `build_artifact_digest` (`sha256:<64 lowercase hex>`) and `bundle_manifest_sha256`.
- SHA-256 for the exact required evidence-file set, including `release-build-provenance.txt`, all Android component inventory/report/license archive/summary outputs, Cargo/Gradle/Android/Apple/Rust toolchain evidence, SBOM, package metadata and third-party license/NOTICE outputs.
- For the independent-review disposition only: every Android/Gradle/SDK/toolchain `review_key`, including rows with unresolved license metadata or missing copied license text.
- For the independent-review disposition only: one complete, scope-specific exception entry for every unresolved row and explicit disposition of each toolchain/NOTICE file. The owner-risk path records no fabricated per-row review or exception; its exact evidence hashes and risk-acceptance statement remain mandatory.

For the independent APPROVED disposition, unresolved Cargo inventory rows are rejected when the declared license is missing/NOASSERTION or a registry/Git package has no copied LICENSE/NOTICE text. The Cargo inventory has no per-package independent exception ledger, so Android/Gradle exception records cannot bypass this check. The OWNER_ACCEPTED_UNVERIFIED path retains unresolved Cargo rows and their exact evidence hashes without claiming independent per-package review or license compliance; it remains the explicit owner-risk path, not legal clearance.

The publish-only validator separately confirms that the maintainer approval, owner/independent disposition and rights inventory

This engineering change does not itself create a tag or publish a Release. The four canonical gate fields are CLOSED by explicit owner risk acceptance; their verification status remains UNVERIFIED. Every specific public release still requires maintainer approval bound to the exact source SHA, tag, immutable build artifact, and asset hashes. A synthetic test, CI run, generated inventory, Git blob ID, or artifact digest is not a copyright grant, third-party license clearance, or legal opinion.

- `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` — upstream source and redistribution rights.
- `PM-FIXTURE-029_GLOBAL_AUDIT` — provenance, authorship and rights for the full fixture corpus.
- `resolved_build_tool_license_gate` — resolved build/test/runtime tool and dependency licensing.
- `NOTICE_ATTRIBUTION_GATE` — complete attribution and NOTICE obligations.

A successful synthetic test, CI run, generated inventory, Git blob ID, Actions artifact digest or technical audit is not a copyright grant, rights approval or legal opinion. No merge, public tag, Release, public SDK asset or DONE status is authorized by this remediation.

## CI-only SPDX 2.3 validation toolchain — inventoried, not independently reviewed

The release verification workflow uses pinned `spdx-tools==0.8.5` for complete SPDX 2.3 parsing/document validation and `license-expression==30.4.4` for repeatable license/exception identifier validation. These Python tools are used only in CI and are not packaged into the Android AAR or iOS XCFramework. Their transitive runtime dependencies and applicable notices remain in scope for the `resolved_build_tool_license_gate` and `NOTICE_ATTRIBUTION_GATE`, which are CLOSED by owner risk acceptance but remain unverified; this technical validation change is not a license approval or distribution authorization. All four rights/license gate blockers are CLOSED by owner risk acceptance; verification remains UNVERIFIED.


## Maintainer decision — RGL-037 main branch protection

Status: **CLOSED / OWNER-ACCEPTED UNVERIFIED**

The maintainer explicitly declines to make GitHub main-branch protection a release prerequisite. The maintainer states that repository code-write access is limited to the maintainer and the Rotator execution identity, and accepts the residual governance risk of an unprotected main branch. This collaborator/access statement is a maintainer assertion; this record does not claim that GitHub collaborator permissions or branch-protection settings were independently verified.

The machine-readable authorization is maintained in `docs/RELEASE_GOVERNANCE_DISPOSITION.md`. The release validator requires that disposition from the current main checkout and binds its SHA-256 into the exact-bundle authorization provenance. This waiver closes only RGL-037 as owner-accepted unverified risk; it does not authorize a release, grant third-party rights, or bypass exact-source/tag approval, CI, immutable-artifact identity, cargo-deny checks, asset checksums or final published-byte verification.
