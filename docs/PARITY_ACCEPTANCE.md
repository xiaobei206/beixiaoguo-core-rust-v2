# PARITY_ACCEPTANCE — 兼容与阶段验收证据账本

这是 AUDITOR/REVIEWER 的机检证据入口。cargo test 全绿不等于业务兼容全绿。每项 PASS 必须同时具备精确 source SHA、适用命令/Fixture、真实 GitHub Actions 证据和独立角色结论；不得用 CI 绿色替代上游/真机验证。

永久自动接力与失败恢复规则见 [ROTATOR_AUTOMATION_POLICY.md](ROTATOR_AUTOMATION_POLICY.md)。此政策不降低任何 KEEP 或验收要求；CI 绿、DEVELOPER 自检均不能代替独立 AUDITOR 与 REVIEWER。

## 强制检查

1. 每项 KEEP API 与精确 Go 源码映射，无遗漏；KEEP 不允许删除或降级。
2. JSON key、大小写、类型、缺省值、null/省略/空字符串语义、数字边界和未知字段处理。
3. 分页、游标、排序、超时、重试、取消、错误码和请求预算。
4. 设备生成/注册/激活/持久化/拒绝/轮换/恢复生命周期。
5. 签名算法族、签名输入规范化、Header/Query/Body 与请求顺序。
6. 播放路线优先级/终止条件/Dynamic-DASH/身份隔离/每 stream KeyMaterial 语义。
7. UPGRADE 能力的独立测试、峰值内存/并发/磁盘行为与取消回收。
8. Fixture 已脱敏/合成；无真实凭证或密钥。
9. MIT-only 根许可证、Cargo package license、依赖许可、来源权利和 NOTICE 要求分开审核。
10. 代码 SHA 与文档 SHA 分开标记；后续文档提交不会刷新既有代码测试证明。

## 证据表（逐阶段追加，不覆盖历史）

| Milestone | 矩阵 ID | 命令/Fixture | code_sha | CI Run URL/结论 | AUDITOR | REVIEWER | 限制/未验证 |
|---|---|---|---|---|---|---|---|
| M0 | seed/workspace/source baseline | `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo build --workspace --all-targets --locked`; `cargo test --workspace --all-targets --locked`; cargo-deny policy | `dab91c5b333481443a3abc4815652ef610ec1872` | [Rust Fast CI #47655349891](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47655349891) — completed/success, exact head SHA; Format, Clippy, Build, Test, dependency license/advisory steps all success | PENDING | PENDING | First attempt `bdcc5e1` failed only because virtual workspace had no targets; buildable anchor added in `dab91c5`. Local Cargo unavailable. M0 does not claim business migration or real upstream/device acceptance; Go source/test checkpoint `b4e4685d1f41246b2d418c68322853c4b88a3541`. |
| M1 | core-model | `parity-cli verify-m1` | PENDING | PENDING | PENDING | PENDING | 待实现 |
| M2 | protocol device/sign | `parity-cli verify-m2` | PENDING | PENDING | PENDING | PENDING | 合成签名向量 |
| M3 | protocol APIs | `parity-cli verify-m3` | PENDING | PENDING | PENDING | PENDING | 离线 Fake Server |
| M4 | playback/DRM | `parity-cli verify-m4` | PENDING | PENDING | PENDING | PENDING | 真实服务待验 |
| M5 | media/CENC/Range | `parity-cli verify-m5` | PENDING | PENDING | PENDING | PENDING | 合成媒体向量 |
| M6 | runtime/RPC | `parity-cli verify-m6` | PENDING | PENDING | PENDING | PENDING | 压测方法待定义 |
| M7 | FFI/bindings | `mobile-bindings-ci.yml` | PENDING | PENDING | PENDING | PENDING | CI 不等于真机 |
| M8 | audit/RC/release | 全部必需 Workflow | PENDING | PENDING | PENDING | PENDING | Release 另行核验 |
| M1 (append-only final review) | core-model; PM-DEVICE-004; PM-ERROR-006; PM-CATALOG-009; PM-FIXTURE-029 relevant M1 DTO/config/error subset | `parity-cli verify-m1`; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo build --workspace --all-targets --locked`; `cargo test --workspace --all-targets --locked`; `fixtures/m1/*` | `96be1a8e94fd9441f7a3c3964a9b477a38e4d2fd` | [Rust Fast CI #47675166022](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47675166022) — completed/success; head_sha exactly equals code_sha; panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success; 17 core-model + 1 parity-cli unit + 3 CLI integration tests passed | PASS — report commit `67f947692893b092b3272f60e6a834e43eb63106`, audited candidate `96be1a8e94fd9441f7a3c3964a9b477a38e4d2fd` | PASS — independently verified code SHA, three-commit diff, report and exact-head CI on 2026-12-06 | M1 technical acceptance only; fixtures synthetic; no live-upstream or physical-device claim. Global `AUD-M0-002` remains an open mandatory pre-Release source-rights gate. |
 
| M2 (append-only final review) | PM-CLIENT-002; PM-DEVICE-004; PM-DEVICE-005; PM-HTTP-SIGN-007; PM-SIGN-008; PM-FIXTURE-029 (M2 subset) | `parity-cli verify-m1`; `parity-cli verify-m2`; `fixtures/m2/signing_vectors.json`; full workspace fmt/clippy/build/test and cargo-deny | Candidate `9c3dece32bb0e1ff4367044a27662a4dc396f1fe`; merged main `09389e7eba680838db6587e457ea9b970df9bbb4` | [Candidate Rust Fast CI #47691757865](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47691757865) — exact candidate SHA completed/success; [post-merge main Rust Fast CI #47692830541](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47692830541) — exact live main SHA completed/success; 61 passed / 0 failed on both | PASS — audit7 report commit `c1950d34a02fd28d64f12311f573557f9b5fbf78`, AUD-M2-011 verified fixed | PASS — Reviewer decision #3; report commit `64c07fdc7688d61194dea31d87d03ae2ac0f3a08`; PR #2 merged at exact accepted tree | M2 technical acceptance only; synthetic fixtures/Fake Transport; no live-upstream or physical-device claim. Global AUD-M0-002 remains an open mandatory pre-Release source-rights gate. Documentation-only acceptance commit has no workflow_dispatch run because the available connector exposes no Actions dispatch write; no CI is claimed on the docs commit itself. |


| M3 (developer remediation candidate; independent re-audit pending) | PM-CATALOG-009–PM-CATALOG-021; PM-DANMAKU-022; PM-FIXTURE-029 (M3 subset) | `parity-cli verify-m3` (executed by `verify::m3_tests::verifies_checked_in_m3_search_fixtures` and both M3 CLI integration tests); `fixtures/m3/*`; Danmaku malformed-row/type fixtures | code_sha `e494157210bd8e0a579ad11c6e8aa82c1140bafb` | [Rust Fast CI #47727272070](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47727272070) — completed/success on exact head SHA; panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success; 113 passed / 0 failed | PENDING — Developer remediation submitted; independent AUDITOR must re-check the complete candidate and close/retain findings | PENDING — reviewer decision not yet made | Synthetic/de-identified fixtures and offline protocol verification only; no live-upstream or physical-device claim. AUD-M3-001 remediation distinguishes null rows from malformed typed payloads and rejects non-string text even when the row has no offset. PM-CATALOG-017 remains KEEP: M3 only has bounded plan/tracker primitives; M6 must wire one non-resettable operation budget through device preflight, every chunk and every fallback attempt, with an integration Fake-Transport limit test. Global AUD-M0-002 source-rights gate remains mandatory before public Release. |


| M3 (Danmaku invalid-ID remediation candidate; independent re-audit pending) | PM-DANMAKU-022; PM-FIXTURE-029 (M3 Danmaku subset; AUD-M3-005/AUD-M3-006) | `parity-cli verify-m3` (core-protocol M3 verifier unit test plus default and explicit M3 CLI integration tests); `fixtures/m3/danmaku_malformed_id_response.json`; companion expected fixture | code_sha `bc3e674501736d8474cfd0d78c54b21ec2faf0cf` | [Rust Fast CI #47729117653](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47729117653) — completed/success; `head_sha` exactly equals code_sha; release panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory checks all success; 17 core-model + 74 core-protocol + 10 series-batch + 4 series-detail + 1 parity-cli unit + 7 CLI integration tests — **113 passed / 0 failed** | PENDING — fresh independent AUDITOR review required for `bc3e674...`; prior audit only covered `e494157...` | PENDING — new candidate has not been reviewed | Synthetic/offline only; malformed object-valued `comment_id` is skipped without losing the immediately adjacent valid numeric-ID row; missing/null/string/numeric conversion semantics and existing ID size/control filters are preserved. Earlier SHA `69ba357...` had a Format-only CI failure, corrected by rustfmt commit `bc3e674...`. PM-CATALOG-017 remains an M6 KEEP gate; AUD-M0-002 remains mandatory before public Release. |

| M4 (developer candidate; independent audit pending) | PM-PLAYBACK-023/024/030; PM-IDENTITY-025 (M4); PM-FIXTURE-029 (M4 playback/Passport fixture subset) | `cargo test --workspace --all-targets --locked`; `parity-cli::tests::verifies_checked_in_m4_dynamic_dash_and_drm_fixtures`; route × terminal-status resolver tests; synthetic Dynamic/DASH, DTO-null and Spade fixtures | code_sha `8cb90f0d46cdb04a6ee89ccd5068561b28dab4c4` | [Rust Fast CI #47747905180](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47747905180) — completed/success; exact head SHA; panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success; core-model 17 + core-playback 66 + core-protocol 74 + series-batch 10 + series-detail 4 + parity-cli unit 4 + CLI integration 9 = **184 passed / 0 failed** | PENDING — independent AUDITOR must review the exact candidate diff, all M4 KEEP, test evidence, fixtures, lifecycle/security and source-rights boundary | PENDING — no Reviewer decision yet | Synthetic/de-identified fixtures only. The M4-specific fixture subset is documented here; global PM-FIXTURE-029 remains `PENDING_FIXTURE_AUDIT`. The route matrix exercises Legacy terminal semantics only with explicit test-only FakeLegacySigner; production Legacy signing remains gated. No real service/physical-device playback claim. AUD-M0-002 remains mandatory before public Release. |


| M4 (developer remediation candidate; independent audit/reviewer pending) | PM-PLAYBACK-023/024/030; PM-IDENTITY-025 (M4); PM-FIXTURE-029 (M4 playback/Passport fixture subset) | Full workspace Format/Clippy/Build/Test plus dependency license/advisory policy; `parity-cli::tests::verifies_checked_in_m4_dynamic_dash_and_drm_fixtures`; route × terminal-status Fake-Transport matrix; Passport registration/activation → retry → Dynamic/DASH → per-stream Spade-key E2E; identity owner/waiter/invalidation/close/late-publication tests | code_sha `c041719980f7e7bd02c4c2e1fdb8a0a8ae1a2c34` (single consolidated implementation commit) | [Rust Fast CI #47749997271](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47749997271) — completed/success; exact `head_sha` equals code_sha; job 146400393812; release panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success; core-model 17 + core-playback 68 + core-protocol 74 + series-batch 10 + series-detail 4 + parity-cli unit 4 + CLI integration 9 = **186 passed / 0 failed** | PENDING — independent AUDITOR must verify the exact PR #4 base diff, pinned Go source, source-to-test mapping, route/error/JSON/identity/DRM KEEP, fixtures and license boundaries | PENDING — independent Reviewer decision not yet made | Developer remediation adds a 4,000 ms Passport activation-specific timeout (capped by configured transport timeout) and parent-linked, independently cancelable refresh-flight token matching owner cancellation without letting cache invalidation cancel the caller's whole operation. E2E asserts 15,000 ms registration and 4,000 ms for both activation attempts through activation HTTP 503, VideoTab 110001 identity rotation, same-route Dynamic/DASH and selected-stream Spade derivation. Synthetic/de-identified fixtures and offline validation only. Passport provider remains opt-in; Android/iOS app-host/default-phone CSPRNG wiring is unproven; production Legacy signer remains gated; no real service/device/physical playback claim. Global PM-FIXTURE-029 remains `PENDING_FIXTURE_AUDIT`; AUD-M0-002 mandatory before public Release. |



## Final M3 acceptance evidence and current M4 candidate (append-only)

| Milestone | KEEP scope | Evidence exercised | Candidate / merge SHAs | Exact CI evidence | Independent AUDITOR | Independent REVIEWER | Boundaries / open gates |
| --- | --- | --- | --- | --- | --- | --- | --- |
| M3 (final independent Reviewer acceptance; append-only) | PM-CATALOG-009–PM-CATALOG-021; PM-DANMAKU-022; PM-CATALOG-017 retained as an M6-owned KEEP follow-up | `parity-cli verify-m3`; `fixtures/m3/*`; malformed Danmaku ID/type fixtures; full workspace policy and test suite | Accepted code SHA `bc3e674501736d8474cfd0d78c54b21ec2faf0cf`; final reviewed PR head `500f773c4f9b26a5b5a4be5bd538b21582751f3c`; merged main `cb43301f2655d391210a92c4b8a24c63e6bcb60f` | Candidate [Rust Fast CI #47729117653](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47729117653), job `146334134934`, exact candidate SHA, completed/success, 113 passed/0 failed; final PR head [Rust Fast CI #47729257993](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47729257993), job `146334598507`, exact PR-head SHA, completed/success, 113 passed/0 failed; required panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps passed | PASS — independent audit report commit `20755e99fbeba2b5dc58b65bdae12c46a6369ebf`; report `audits/M3-PROTOCOL-API-PARITY-001-2026-12-06-reaudit-bc3e674.md`; P0=0, P1=0; `AUD-M3-003` retained | PASS — final Reviewer report commit `711d1fd6e2b516d28eaf713352d612127d186543`; report `reviews/M3-PROTOCOL-API-PARITY-001-2026-12-06-reviewer-final.md`; PR #3 merged at exact reviewed head | M3 technical acceptance only; offline synthetic fixtures/Fake Server; no live-upstream or physical-device claim. `PM-CATALOG-017` remains a required M6 KEEP: one non-resettable request budget must cover preflight, every chunk and fallback attempt, with aggregate Fake-Transport integration proof. Global `PM-FIXTURE-029` remains pending; `AUD-M0-002` source-rights gate remains mandatory before public Release. |

| M4 (current developer candidate; audit/reviewer pending) | PM-PLAYBACK-023/024/030; PM-IDENTITY-025 (M4); M4 playback/Passport subset of PM-FIXTURE-029 | Full workspace Format, Clippy, Build, Test and dependency policy; route × terminal-status Fake-Transport tests; Passport registration/activation 503 → VideoTab 110001 identity refresh → B-origin 404 → A-origin success → Dynamic/DASH and selected-stream Spade derivation; owner-cancel/publication race test; DTO null/omitempty and secret-redaction fixtures | Code-bearing candidate SHA `36acb166f3c40148f941440d512a6366c7cdbd56`; parent code candidate `48032030d08a8264f098a217929d9503d0819d6c`; current PR head before this ledger-only commit equals code SHA; merge SHA: none | [Rust Fast CI #47753015330](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47753015330), exact `head_sha=36acb166f3c40148f941440d512a6366c7cdbd56`, job `146409991525`, completed/success; release panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success; core-model 17 + core-playback 69 + core-protocol 74 + series-batch 10 + series-detail 4 + parity-cli unit 4 + CLI integration 9 = **187 passed / 0 failed** | PENDING — independent AUDITOR must verify the complete current PR #4 diff, pinned Go checkpoint, per-KEEP source-to-test mapping, route/error/JSON/identity/DRM behavior, provenance and rights boundaries | PENDING — independent Reviewer decision not yet made | Offline synthetic/Fake-Transport evidence only. VideoTab preserves configured two-origin retry after identity refresh; the E2E asserts the fallback attempts reuse the refreshed device identity. The cancellation publication linearization test is deterministic. Native Android/iOS app-host CSPRNG wiring and production Legacy signer remain unproven. Global PM-FIXTURE-029 remains PENDING_FIXTURE_AUDIT and AUD-M0-002 remains a mandatory pre-public-release rights gate. PM-CATALOG-017 stays an M6 KEEP. No live upstream or physical playback claim. |

| M4 (final independent Reviewer acceptance; append-only) | PM-PLAYBACK-023/024/030; PM-IDENTITY-025 (M4); M4 subset of PM-FIXTURE-029 | `parity-cli verify-m4`; route × terminal-status Fake Transport matrix; Passport registration/activation recovery → VideoTab identity refresh → bounded B-origin 404/A-origin success → Dynamic/DASH parse/selection/diagnostics → selected-stream Spade derivation; DTO null/omitempty and key-redaction fixtures; owner/waiter/invalidate/close/late-publication tests; seven-fixture SHA-256 provenance | Code SHA `36acb166f3c40148f941440d512a6366c7cdbd56`; independently reviewed PR head `3f3c41b9422679f897fb4e181ab6d907602f35e8`; PR #4 squash-merged at main SHA `128ba6b04a6b4670dd7f1124cc34d68a74ac9e06` | Code candidate [Rust Fast CI #47753015330](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47753015330), job `146409991525`, exact code SHA, completed/success; final PR head [Rust Fast CI #47753147625](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47753147625), job `146410400520`, exact PR-head SHA, completed/success; post-merge main [Rust Fast CI #47754815380](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47754815380), job `146415662662`, exact merge SHA, completed/success; current main lockfile-reconciliation head `6909d726887ec2860bd75f3ee8322996a22a0bcd`, [Rust Fast CI #47754837935](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47754837935), job `146415892753`, completed/success. Each full suite verified 187 passed / 0 failed; panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps succeeded. | PASS — independent audit report `audits/M4-PLAYBACK-DRM-001-2026-12-06-reaudit-36acb16.md`, report commit `7404234c9ecece985c79b48abe5decd4f5ff9265`; M4-scoped P0=0, P1=0, P2=0 | PASS — independent Reviewer report `reviews/M4-PLAYBACK-DRM-001-2026-12-06-reviewer-final.md`, report/state commit `d248b914ad3fe7b73b15baaece7a9589f6f93ff3`; PR #4 merged at reviewed head `3f3c41b9422679f897fb4e181ab6d907602f35e8` | Technical M4 acceptance only; synthetic/offline tests, no live-upstream, production-account, physical-device or physical-playback claim. `PM-CATALOG-017` remains an M6 KEEP; global `PM-FIXTURE-029` remains `PENDING_FIXTURE_AUDIT`; `AUD-M0-002` remains mandatory before public Release. Production Legacy signer remains absent/gated and Android/iOS host CSPRNG wiring remains unproven. Governance P2 `ROTATOR-OPS-P2-001` is accepted only as a non-blocker for M4 merge and remains a **hard gate before M5 branch creation** because PR #1 and stale refs require an authorized safe cleanup. |


| M5 (developer candidate; independent Auditor/Reviewer pending) | RU-001 | `core-media` bounded MP4 box-tree parsing; AES-128 CTR at sample-relative offsets; `DecryptRequest` bounded chunk ranges; seekable `CencReader`; `parity-cli verify-m5`; synthetic encrypted sample, MP4 boxes and malformed-header fixtures | Code-bearing candidate SHA `4cf596ab978900fed3a21f717a70a52ef1f5d6a6`; parent `50647ab3747984680abae6827807495b1aaa62f8`; PR #5 was at this exact head for the code CI | [Rust Fast CI #47800211579](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47800211579), job `146564003868`, exact `head_sha=4cf596ab978900fed3a21f717a70a52ef1f5d6a6`, completed/success; release panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory checks all success; **194 passed / 0 failed** across workspace/unit/integration tests, including four `core-media` tests and M5 default/explicit CLI verifier tests | PENDING — independent audit of the full exact PR #5 diff; confirm RU-001 implementation, CENC offset/block semantics, parser bounds/overflow, chunk-memory cap/no media filesystem, fixture provenance and MIT-only dependency/license scope; verify exact CI evidence; report P0/P1/P2 | PENDING — separate Reviewer decision after Auditor result and exact live PR-head recheck | Synthetic/offline vectors only; no real encrypted title, live service, production DRM key, physical device or playback claim. `PM-CATALOG-017` remains an M6 KEEP; `PM-FIXTURE-029` remains pending fixture audit; `AUD-M0-002` remains mandatory before public Release. |

任何状态变更须附精确 SHA 和 CI run；不得将 PENDING 改成 PASS 而没有证据。


## Branch-governance live reconciliation — 2026-12-07 (append-only)

A repeated live GitHub API inventory immediately before M5 branch creation returned exactly `main` and `rotator-state`, with zero open PRs. This execution node did not delete, force-update or repoint any stale ref; the actor responsible for refs no longer being listed is unknown. The single active M5 branch `rotator/m5-media-cenc-range-20261207` was then created from exact main SHA `e5c99a51d8f09bd0754a489dc82150191d47773b`, and Draft PR #5 is the only active M5 PR. The historical M4 governance note above records the earlier observation; this reconciliation records the later live inventory without asserting any undocumented deletion.


## M5 remediation batch — AUD-M5-001/002/003 (append-only, 2026-12-07)

| Milestone | KEEP scope | Evidence exercised | Code SHA | Exact code CI | AUDITOR | REVIEWER | Boundaries / open gates |
|---|---|---|---|---|---|---|---|
| M5 developer remediation candidate | RU-001; AUD-M5-001 (P1), AUD-M5-002 (P2), AUD-M5-003 (P2) | `core-media`: preflight `offset + len` and last AES counter block before mutation; no-partial-mutation counter-exhaustion and range-overflow tests; `source_offset + sample_len` overflow rejection; valid extended-size, size-zero, UUID/extended UUID, meta FullBox child-offset, source-size-cap and parent-bound tests. `parity-cli verify-m5` now reads `fixtures/m5/cenc_8byte_iv.json`, validates source layout and checks independent Python-cryptography AES-CTR bytes for seven ranges and random seeks; existing 16-byte IV oracle retained. | `a9b4f15ba59f7c8f7f3a0887177277fbea5793ce` | [Rust Fast CI #47802671448](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47802671448), job `146572493769`, `head_sha` exactly matches code SHA; completed/success. Panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps all succeeded; workspace test binaries: **197 passed / 0 failed**; cargo-deny advisories/bans/licenses/sources all `ok`. Initial candidate `2e7395508ce27481a72f6b671712acbb4e8926f0` was rejected by Format only; rustfmt corrections are in the current code SHA and the full workflow then passed. | PENDING — independent Auditor must review the exact current PR #5 diff and all three findings, including implementation and independent vector provenance | PENDING — separate Reviewer required after audit and a fresh exact PR-head CI check | CI evidence is offline/synthetic only; no production media, live service, DRM key, physical device or real playback claim. Local Rust toolchain was unavailable, so no local Rust command is claimed. `PM-CATALOG-017` remains an M6 KEEP; `PM-FIXTURE-029` remains pending global fixture audit; `AUD-M0-002` remains mandatory before public Release. Ledger documentation change has not yet been validated on its resulting PR HEAD. |



## M5 exact ledger-head CI follow-up — append-only (2026-12-07)

The M5 remediation evidence row above was committed at PR-head SHA `05ab0a08d2272c2dd72f826bd69168bc44233a39`. After that ledger commit, Rust Fast CI [#47802864153](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47802864153), job `146573154726`, completed successfully with `head_sha` exactly matching that commit. Panic/unsafe policy, Format, Clippy, Build, Test, and dependency license/advisory steps all passed; the full workspace reported **197 passed / 0 failed**, and cargo-deny advisories/bans/licenses/sources were all `ok`.

The earlier row's final-column note that this ledger revision had not yet been validated described the state when it was first written; the exact-head run above supersedes that interim status for SHA `05ab0a08d2272c2dd72f826bd69168bc44233a39`. This follow-up is itself a docs-only update; its resulting PR HEAD must still receive and pass its own exact-SHA workflow. Its live SHA/run are to be recorded in `ROTATOR_STATE.md` before independent audit.



## M5 AUD-M5-004 verifier-hardening candidate — append-only (2026-12-07)

| Milestone | KEEP / finding | Evidence exercised | Code SHA | Exact code CI | AUDITOR | REVIEWER | Boundaries / open gates |
|---|---|---|---|---|---|---|---|
| M5 verifier-hardening remediation candidate | RU-001; AUD-M5-004 (P2) | `parity-cli verify-m5` now rejects missing, empty, shortened or changed range sets; enforces the full-sample, non-aligned and AES-block-crossing byte ranges for both IV modes; preserves all seven 8-byte-IV test points (starts 3, 15, 16 and 29); rejects empty sample/plaintext/ciphertext/source/MP4 fixtures and incomplete expected top-level/nested box assertions. Added negative regression for empty, missing and undersized range arrays. The 16-byte-IV synthetic fixture adds a full 143-byte sample range. | `fdabe1771221a6404d69f6b14a2b04a84c2f4559` | [Rust Fast CI #47806518079](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47806518079), job `146585737144`, exact `head_sha` matches code SHA, completed/success. Release panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps all succeeded; workspace test binaries: **198 passed / 0 failed**; cargo-deny advisories/bans/licenses/sources all `ok`. Pre-format batch SHA `ad9d164d8455e9446e6832779022d72062b869c0` failed Format only; rustfmt corrections are included in the current candidate. | PENDING — independent Auditor must re-review the exact current PR diff and confirm AUD-M5-004 closure; also report the RU-001 matrix/status gate as still open | PENDING — separate Reviewer only after Auditor result and a fresh exact current PR-head check | Synthetic/offline evidence only. Main `docs/PARITY_MATRIX.md` still marks RU-001 `PLANNED`; that path is outside the current M5 allowlist and is not changed here. M5 cannot be declared fully accepted or merged until authorized RU-001 disposition. `PM-CATALOG-017` remains an M6 KEEP; `PM-FIXTURE-029` remains pending global Fixture audit; `AUD-M0-002` remains mandatory before public Release. No live-upstream, production DRM, device or playback claim. |

The documentation-only ledger update does not change code SHA `fdabe1771221a6404d69f6b14a2b04a84c2f4559`; an exact workflow on the resulting PR HEAD is still required before independent audit handoff.

 
## M5 final acceptance evidence — maintainer-authorized RU-001 disposition (append-only, 2026-12-07)

**Maintainer authorization:** The maintainer's 2026-12-07 explicit decision authorizes this one-row `docs/PARITY_MATRIX.md` RU-001 status update and this append-only acceptance record. No other matrix row or KEEP entry is changed.

| Milestone | RU-001 evidence | Code SHA / pre-update PR HEAD | Exact CI evidence | Independent AUDITOR | REVIEWER | Limits and retained gates |
|---|---|---|---|---|---|---|
| M5 — RU-001 implementation and acceptance candidate | `parity-cli verify-m5`; bounded MP4 parser (64 MiB source cap, 16K Box cap, depth 16); extended-size, size-zero, UUID/extended UUID, meta FullBox and parent-bound parser cases; AES-128 CTR for 8/16-byte IV; independently generated synthetic ciphertext; 16-byte-IV sample (143 bytes, source offset 11) and 8-byte-IV sample (108 bytes, source offset 13); each fixture requires seven exact byte ranges and random-seek comparisons; non-aligned/block-crossing ranges; counter/source overflow preflight and no-partial-mutation; max 1 MiB decrypt chunk and over-limit rejection; Read/Seek/Write-only media API with no media file creation path. | Code SHA `fdabe1771221a6404d69f6b14a2b04a84c2f4559`; PR #5 pre-update HEAD `3f0a32926214f9afa0ddb3310c61d029544416bb` | Code SHA [Rust Fast CI #47806518079](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47806518079), job `146585737144`, exact head match, completed/success; 198 passed / 0 failed; panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory all success. Pre-update PR-head [Rust Fast CI #47806894750](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47806894750), job `146587030697`, exact HEAD match, completed/success. The resulting authorized docs-only PR HEAD CI is recorded in `rotator-state` after it completes. | PASS — `audits/M5-MEDIA-CENC-RANGE-001-2026-12-07-reaudit-fdabe177.md`; AUDIT_PASS_WITH_EXTERNAL_RU001_ACCEPTANCE_GATE, P0=0/P1=0/P2=0; AUD-M5-001–004 closed in candidate. | PASS — final Reviewer decision after independent re-fetch of PR #5 HEAD `52cd0471f95482ced0bac5198d4575fa1785bb1a` and exact Rust Fast CI #47817909501 / job 146624671288, completed/success (198 passed / 0 failed). This final ledger-only update's own exact PR-head CI is recorded in rotator-state before merge. | Synthetic/offline proof only; chunk/source/box/depth caps are enforced and boundary-tested, not a measured process RSS benchmark. No live service, production DRM, real media, physical device or playback claim. `PM-CATALOG-017` remains an M6 KEEP; `PM-FIXTURE-029` remains pending global fixture audit; `AUD-M0-002` remains mandatory before public Release. |

## M5 final merged acceptance and exact merge-SHA CI — append-only (2026-12-07)

| Milestone | KEEP / RU scope and evidence | Code / reviewed PR / merge SHA | Exact CI evidence | Independent AUDITOR | REVIEWER | Boundaries and retained gates |
|---|---|---|---|---|---|---|
| M5 — final accepted RU-001 | RU-001: bounded MP4 metadata parser (64 MiB source cap, 16K Box cap, nesting depth 16); checked ordinary/extended-size/size-zero/UUID/extended UUID/meta FullBox and parent bounds; AES-128 CTR with 8-byte/16-byte IVs at arbitrary sample-relative offsets; independent synthetic ciphertext; 16-byte-IV 143-byte sample at source offset 11 and 8-byte-IV 108-byte sample at offset 13; seven exact byte-range plus random-seek checks per vector; non-aligned/block-crossing ranges; counter/source overflow and no-partial-mutation tests; bounded decrypt chunks (max 1 MiB); caller-owned Read/Seek/Write path, no media file creation; `parity-cli verify-m5`. Maintainer authorized the single RU-001 status-cell update and append-only acceptance record. | Code SHA `fdabe1771221a6404d69f6b14a2b04a84c2f4559`; final reviewed PR #5 HEAD `c47dbc7a3fc40425fb9af3dc5f27c1113ec6d29e`; squash merge / main code SHA `923e9e81f14373d7ed035da2237f1690dc63cd9d`. | Code SHA [Rust Fast CI #47806518079](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47806518079), job `146585737144`; final PR HEAD [Rust Fast CI #47818298210](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47818298210), job `146625984194`; exact merged main SHA — push [Rust Fast CI #47818545712](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47818545712), job `146626820527`, and workflow_dispatch [Rust Fast CI #47818572768](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47818572768), job `146627274677`. Every run has exact `head_sha` equal to its evidence SHA; all are completed/success; panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory succeeded. Each full run's test log shows **198 passed / 0 failed**; cargo-deny advisories/bans/licenses/sources all `ok`. | PASS — `audits/M5-MEDIA-CENC-RANGE-001-2026-12-07-reaudit-fdabe177.md`; technical decision `AUDIT_PASS_WITH_EXTERNAL_RU001_ACCEPTANCE_GATE`, P0=0/P1=0/P2=0, AUD-M5-001–004 closed. | PASS — post-merge independent HEAD/PR/CI/ledger verification; final report `reviews/M5-MEDIA-CENC-RANGE-001-2026-12-07-reviewer-final.md` is persisted with the state checkpoint on `rotator-state`. PR #5 is CLOSED/MERGED. | Synthetic/offline evidence only; no live service, real commercial media, production DRM, physical-device or playback claim. Limits are enforced and boundary-tested, not measured process RSS. `PM-CATALOG-017` remains an M6 KEEP; `PM-FIXTURE-029` remains pending global Fixture audit; `AUD-M0-002` remains mandatory before public Release. No local cargo/rustc/rustfmt preflight is claimed. |



## M6 batched candidate — RU-002 / RU-003 / PM-CATALOG-017 (2026-12-07)

| Milestone | Matrix / Upgrade IDs | Command / Fixtures | Code SHA | Exact CI | AUDITOR | REVIEWER | Limits / open gates |
|---|---|---|---|---|---|---|---|
| M6 runtime/RPC candidate | RU-002, RU-003; PM-CLIENT-001, PM-CLIENT-002, PM-CATALOG-017; RU-001 integration boundary | `parity-cli verify-m6`; `fixtures/m6/runtime_limits.json`, `fixtures/m6/range_cases.json`; core-runtime lifecycle/cache/prefetch and multi-request DoSigned shared-budget tests; rpc-http loopback/206/416 tests | `71f50e9ce660a0d07f69a0ce71215c8864c5f70c` | Rust Fast CI run `47843882363`, job `146714381793`, completed/success; exact head SHA equals code SHA `71f50e9ce660a0d07f69a0ce71215c8864c5f70c`; panic/unsafe policy, Format, Clippy, Build, Test, dependency license/advisory all success | PENDING — independent AUDITOR must inspect the exact final PR head | PENDING — separate REVIEWER only after Auditor | Not accepted by this entry. Synthetic/offline only; no production network, live media, physical device or performance/RSS claim. `ManagedRoundTripper::close` is an explicit adapter contract tested with a fake only; no production socket-pool adapter is present. ProfileStore persistence remains the existing M1/M2 host boundary; signed exchanges reuse `V103Signer` with an injected `SignatureBackend` through `CoreOperation::execute_signed`, while this runtime does not own/persist profiles, credentials or signing material. `MediaSource` is a host boundary and must return a seekable reader (the host may adapt M5 `CencReader`) and cooperate with cancellation. PM-CATALOG-017's Rust plan/parser/budget KEEP remains in place and the non-resettable batch budget is re-exposed, but actual multi-endpoint host fallback orchestration is not claimed. PM-FIXTURE-029 global fixture audit and AUD-M0-002 pre-public-release source-rights gate remain open. |

## M6 remediation candidate — independent re-audit pending (append-only, 2026-12-07)

| Milestone | Findings / KEEP scope | Batch evidence | Code SHA / pre-ledger PR HEAD | Exact code CI | Independent AUDITOR | Independent REVIEWER | Boundaries / retained gates |
|---|---|---|---|---|---|---|---|
| M6 runtime/RPC remediation | AUD-M6-001 / PM-CATALOG-017; AUD-M6-002 loopback RPC security; AUD-M6-003 fixture provenance; RU-002 / RU-003; PM-CLIENT-001 / PM-CLIENT-002; RU-001 integration boundary retained | Operation-owned `CatalogSeriesBatchOperation` shares one non-cloneable budget across device preflight, ordered batch chunks, host fallback and legacy fallback; FakeTransport proves aggregate request count and that exhaustion blocks the last fallback before transport. RPC uses a per-instance CSPRNG capability for every non-health route, exact loopback Host/Origin checks and JSON-only control RPC; regression checks rejected unauthenticated/foreign-origin/forged-host/non-JSON requests do not mutate prefetch state. Synthetic M6 fixture SHA-256 provenance is recorded in `fixtures/m6/PROVENANCE.md`. | Code SHA `5845c7b27df0550b33be0f89200ce65b5c556635`; PR #6 pre-ledger HEAD was the same SHA. | [Rust Fast CI #47852549594](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47852549594), job `146744769408`, exact `head_sha=5845c7b27df0550b33be0f89200ce65b5c556635`, completed/success. Panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps all succeeded; workspace test binaries: **216 passed / 0 failed**. Pre-format batch `3cefcaeb8e9bdf39aa78adce838958262da0325c` failed Format only; rustfmt corrections are included in the code SHA whose exact workflow passed. | PENDING — independent AUDITOR must re-audit the exact post-ledger PR #6 HEAD and verify closure/retention of AUD-M6-001–003, full KEEP mapping, capability lifecycle, source/licence boundary and exact-SHA CI | PENDING — separate REVIEWER only after Auditor decision and fresh exact PR-head verification | Synthetic/offline evidence only. No real upstream, production media, DRM KeyMaterial, physical device, measured RSS or playback claim. The runtime phase API and FakeTransport test prove budget accounting, not production endpoint orchestration. `PM-FIXTURE-029` remains pending global fixture audit; `AUD-M0-002` remains mandatory before public Release. |

The M6 remediation row supersedes the earlier M6 candidate evidence row for the current implementation. This append-only ledger commit is documentation-only; its resulting PR HEAD requires its own exact-SHA workflow before independent AUDITOR handoff. The code SHA and code CI evidence above are unchanged.


## M6 remediation candidate — typed SeriesBatch execution (append-only, 2026-12-07)

| Milestone | Findings / KEEP scope | Batch implementation and tests | Candidate / code SHA | Exact-SHA CI | Independent AUDITOR | Independent REVIEWER | Boundaries / retained gates |
|---|---|---|---|---|---|---|---|
| M6 runtime/RPC remediation | AUD-M6-001; candidate fixes for AUD-M6-004 and AUD-M6-005; PM-CATALOG-017, PM-CLIENT-001, PM-CLIENT-002 remain KEEP | A typed, one-shot `CatalogSeriesBatchOperation` owns a single non-resettable request budget. The actual flow constructs and parses registration, activation, primary batch, allowlisted API-host backup, and allowlisted legacy fallback exchanges through the bounded HTTP client; it enforces per-operation budget cap, preflight-before-chunks, ordered chunks, one-shot lifecycle, redirect denial, signing-route validation, requested-result membership, and stable result order. Synthetic Fake-RoundTripper integration tests `m6_series_batch_executes_real_preflight_chunks_and_both_fallbacks` and `m6_series_batch_budget_exhaustion_stops_before_legacy_transport` exercise both fallback routes and prove budget exhaustion prevents the final fallback from reaching transport. The parity-cli verifier commentary was corrected to distinguish its plan-level budget primitive from the actual runtime integration tests. | Code / pre-ledger PR HEAD `aafd75d97d59eb66dc9abe230b131a0e5c5fde6f` | [Rust Fast CI #47862582688](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47862582688), job `146780311362`; completed/success with exact `head_sha=aafd75d97d59eb66dc9abe230b131a0e5c5fde6f`. Panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps succeeded; workspace test binaries report **217 passed / 0 failed**. | PENDING — independently audit the complete post-ledger PR #6 HEAD and verify closure/retention of AUD-M6-001, AUD-M6-004 and AUD-M6-005 against live evidence | PENDING — independent REVIEWER only after Auditor pass and fresh exact-head verification | Synthetic/offline evidence only. No upstream live request, production identity, real media, DRM, physical device, playback or performance/RSS claim. Local `cargo`/`rustc`/`rustfmt` are unavailable; no local Cargo command is claimed. CI exercised `tests::verifies_checked_in_m6_runtime_and_range_fixtures` and the two runtime integration tests; the standalone `parity-cli verify-m6` process command was not separately invoked locally. `PM-FIXTURE-029` remains pending global fixture audit; `AUD-M0-002` remains mandatory before public Release. |

This is an append-only candidate entry. It does not mark any finding independently closed and does not authorize merge or release. The ledger commit changes the PR HEAD; re-check the workflow attached to that exact new HEAD, persist its exact run/job/SHA in `rotator-state`, and then hand the complete diff to the independent AUDITOR. The runtime fake is synthetic and is not evidence of live-service interoperability.


## M6 AUD-M6-006 / AUD-M6-007 remediation candidate — device lifecycle boundary (append-only, 2026-12-07)

| Milestone | Findings / KEEP scope | Remediation and synthetic acceptance evidence | Code SHA | Exact code CI | Independent AUDITOR | Independent REVIEWER | Boundaries / retained gates |
|---|---|---|---|---|---|---|---|
| M6 runtime/RPC remediation | Candidate response to AUD-M6-006 (P1) and AUD-M6-007 (P2); retain PM-CLIENT-001, PM-CLIENT-002 and PM-CATALOG-017 | CatalogSeriesBatchOperation classifies v1.0.3 BaseResp.StatusCode 263175/263176 before the catalog parser can treat an empty payload as a successful result. A typed rejected-chunk outcome discards partial rows and triggers at most one host-mediated identity replacement; the full logical batch restarts at chunk zero under the same non-resettable operation request budget. The host lifecycle contract owns serialized profile persistence, compare-before-rotate recovery, heartbeat due/attempt policy and one-time activation for an unchanged identity. Runtime registration/heartbeat/activation callbacks all consume that same request budget. Registration, heartbeat and activation responses merge only the allowlisted ttreq, store-region and store-region-src Set-Cookie values. New synthetic coverage checks both rejection codes and successful replacement/retry, terminal repeated rejection, exhaustion during recovery/retry, guest-cookie propagation, scheduled heartbeat timestamps and activation reuse; existing aggregate fallback/budget tests remain enabled. | 3dfab0ef403f4f5431074613487085cad763b3a8 | [Rust Fast CI #47870755747](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47870755747), job 146809238739, completed/success with exact head_sha=3dfab0ef403f4f5431074613487085cad763b3a8; panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory all passed; workspace test binaries reported **221 passed / 0 failed**; cargo-deny advisories/bans/licenses/sources all ok. | PENDING — independent Auditor must inspect the complete exact PR #6 diff and independently verify closure/retention of AUD-M6-006/007, host lifecycle contract, error precedence, request budget, concurrency and all KEEP/source/license boundaries | PENDING — separate Reviewer only after a fresh independent Auditor disposition and exact PR-head CI check | Synthetic Fake-RoundTripper evidence only. The new lifecycle API is an explicit host contract, not a production durable ProfileStore implementation: the real host must implement atomic persisted identity comparison/replacement, heartbeat cadence and attempt/success persistence, guest-cookie storage and activation state. No live upstream, production account, real heartbeat cadence, device or playback claim. PM-FIXTURE-029 remains pending global fixture audit; AUD-M0-002 remains mandatory before public Release. No merge or Release is authorized. |

This append-only candidate row records developer evidence only. It does not close AUD-M6-006/007, assert independent parity acceptance or authorize merge/release. The candidate's first exact-SHA attempt after the code change required a formatting correction; the next exact-SHA workflow exposed Clippy/test-fixture type and duplicate-branch issues. Those were corrected in the current code SHA above, whose complete required workflow passed. The resulting PR HEAD after this ledger update still requires a fresh exact-head CI recheck before independent audit handoff.

## M6 lifecycle remediation candidate — AUD-M6-008/009 and lifecycle concurrency (append-only, 2026-12-07)

| Milestone | Findings / KEEP scope | Remediation and synthetic acceptance evidence | Code SHA | Exact code-SHA CI | Independent AUDITOR | Independent REVIEWER | Boundaries / retained gates |
|---|---|---|---|---|---|---|---|
| M6 runtime/RPC lifecycle remediation | Developer candidate response to AUD-M6-008 (P1), AUD-M6-009 (P1), AUD-M6-007 (P2), and AUD-M6-010 (P2); retain PM-CLIENT-001, PM-CLIENT-002 and PM-CATALOG-017 unchanged | Recovery now builds a fresh anonymous profile from 72 bytes supplied by getrandom (injectable deterministic entropy only in tests): new UUIDv4 CDID, ClientUDID, OAID and RequestID, new 8-byte lowercase-hex OpenUDID, reset server identity/EGDI/allowlisted cookies/heartbeat/registration state, GoTime UTC CreatedAt, and RegisteredAt set after validated registration. The recovery callback is bound to that exact candidate. The production V103 registration envelope encoder is wrapped by a recording test encoder to assert the profile actually submitted, encoded request-body shape and fresh request ID. Heartbeat applies shared 263175/263176 rejection classification, parses the registration-shaped response, requires the exact current DeviceID/InstallID pair, refreshes nonempty EGDI and only the allowlisted cookies, and reports success to the host only after validation. The host lifecycle contract/test adapter persists the heartbeat attempt before callback I/O and advances success time only on validated success. Register/Heartbeat/Activate/recovery callbacks run outside the fake host mutex; generation snapshots/CAS commits and a Condvar single-flight recovery test cover concurrent same-generation rejection, callback re-entry without a held lock, failed registration/no commit and retry. | `5ac534a72ef20ae40f955cb0417bfd3f440d8eb8` | [Rust Fast CI #47881968944](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47881968944), job `146848818914`, completed/success; run `head_sha` exactly equals code SHA. Required panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps all completed/success; cargo-deny advisories, bans, licenses and sources were `ok`; workspace test binaries total **225 passed / 0 failed**. | PENDING — independent AUDITOR must re-fetch and assess the complete current PR #6 diff, independently verify Go identity/heartbeat semantics, lifecycle race handling, all KEEPs, scope, fixture/provenance and source/license boundaries; no finding is marked independently closed here | PENDING — separate REVIEWER only after the independent AUDITOR decision and exact current PR-head evidence | Synthetic Fake-RoundTripper and deterministic entropy only; no live upstream, production account, real heartbeat cadence, physical device, playback or measured performance/RSS claim. Durable ProfileStore persistence, heartbeat scheduling, cookie persistence and activation state remain explicit host integration responsibilities; MediaSource/production transport adapters remain host boundaries. PM-FIXTURE-029 global audit remains pending and AUD-M0-002 remains a mandatory pre-public-release rights gate. No merge/tag/Release is authorized. |

This is a developer candidate record, not an audit result. The four post-audit failed exact-SHA CI attempts were engineering failures and are retained for RCA: `049a59bbb1c776c7a83052d4a73b6f0661a24fc7` / run `47880951606` failed Format (formatter diff applied); `1e6911c99e4afd67370ebedc9adf232dc74da38d` / run `47881291316` and `45495cee7df644f7acad2cf7ae8cfa7681f8cf50` / run `47881442261` failed Clippy on deterministic-test conversion to the wrong error type plus an unused generation assignment (fixed with explicit CoreError conversion and removal of the unused write); `6a1f3f7a321fd577de4004e4b6fb5c5a1e2d9f71` / run `47881531217` passed Format/Clippy/Build but exposed that the fake transport fixture routed heartbeat responses through the activation URL although the protocol sends heartbeat to `/service/2/device_register/`. The fixture was changed to inject the one-shot heartbeat response on the actual registration/heartbeat route and restore activation's independent response. After more than three failed candidates, the verification strategy was re-planned around exact CI step logs and protocol-faithful endpoint routing. All four failures were engineering failures, not infrastructure failures; the successful exact candidate workflow above validates the revised batch. The resulting docs-bearing PR HEAD still requires its own exact PR-head CI recheck before independent audit handoff.


## M6 final acceptance — independent Reviewer, PR #6 merged (append-only, 2026-12-07)

| Milestone | KEEP scope and accepted candidate | Exact code / PR / merge evidence | CI evidence | Independent AUDITOR | Independent REVIEWER | Boundaries and retained gates |
|---|---|---|---|---|---|---|
| M6 — bounded runtime lifecycle and loopback media RPC | RU-002 and RU-003 accepted as M6 UPGRADEs; PM-CLIENT-001, PM-CLIENT-002 and PM-CATALOG-017 remain KEEP. The final complete PR diff contains 14 authorized paths; `docs/PARITY_MATRIX.md` is absent and its final branch blob matches main (`27354bd84ee3c1fc9a62dee9c90d01c86593638d`). The earlier P1 `REV-M6-001` scope violation is closed by the correction that restores RU-002/RU-003 to `PLANNED` in the matrix. | Code SHA `5ac534a72ef20ae40f955cb0417bfd3f440d8eb8`; final PR head `c47dcfcb69d797f5c500ba37d1742d05f85f89cf`; PR #6 squash merge SHA / main code SHA `cc506ea971d3c4599c87c7f04a8f02de94a52d37`. The merge commit tree is identical to the final PR-head tree. | Code CI [Rust Fast CI #47881968944](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47881968944), job `146848818914`, exact code SHA; final PR-head CI [Rust Fast CI #47888299062](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47888299062), job `146871307394`, exact PR-head SHA. Both completed/success; panic/unsafe policy, Format, Clippy, Build, Test and dependency license/advisory steps passed; each reports **225 passed / 0 failed**, cargo-deny advisories/bans/licenses/sources all `ok`. No separate push-triggered run/status was returned for squash merge SHA; the merged tree is byte-identical to the exact PR-head CI tree. | PASS — `audits/M6-RUNTIME-RPC-001-2026-12-07-reaudit-5ac534a.md`, blob `34db97115b3cd2a571c250a3ea034460622413c0`; P0=0, P1=0, P2=1. AUD-M6-001/004/005/006/008/009/010 verified fixed. `AUD-M6-007` remains open as a P2, not fixed. | PASS — independent final review of exact PR head `c47dcfcb69d797f5c500ba37d1742d05f85f89cf`, after verifying correction of `REV-M6-001`, complete diff, accepted P2 ownership/verification, retained KEEPs, open gates and exact-head CI. PR #6 merged on 2026-12-07; merge SHA verified as the new main code HEAD. | Synthetic/offline tests only. No live-upstream verification, production host adapter/durable ProfileStore, production MediaSource or socket adapter, physical-device playback, or measured RSS claim. `AUD-M6-007` is accepted as an M8 follow-up owned by Rotator DEVELOPER, to be closed before M8 final acceptance: case-insensitive matching of only `ttreq`, `store-region`, `store-region-src`; ignore empty, oversized (>4096 bytes), control-character and semicolon-containing values without clearing prior values or failing a valid response; synthetic mixed-case/invalid/preservation/non-allowlisted tests; `parity-cli verify-m8`, exact-SHA full CI and independent Auditor/Reviewer closure. `PM-FIXTURE-029` global fixture audit remains pending; `AUD-M0-002` remains mandatory before public Release. No Release or tag is authorized. |

This final Reviewer entry supersedes the interim PENDING Reviewer fields in the developer candidate row above. The underlying M6 implementation and fixtures are unchanged by this acceptance-ledger-only update. The push workflow ignores `docs/**`; no Rust CI rerun is claimed for this documentation-only commit. Branch cleanup is deferred: the merged M6 branch ref remains present, but its retained ref does not block M7.


## M7 developer candidate record — pending independent acceptance

- Milestone/work item: M7 / M7-FFI-MOBILE-001. Candidate branch is rotator/m7-ffi-mobile-bindings-20261207, based on the exact main SHA that was revalidated at the start of this developer run. The exact resulting code SHA, PR head, workflow run IDs, independent audit and Reviewer decision must be recorded in rotator-state after the atomic candidate commit; this section is not an acceptance claim.
- Candidate scope: `crates/core-ffi/**`, `bindings/**`, `fixtures/m7/**`, the M7 dispatch in `crates/parity-cli/**`, the required workspace/lockfile dependency entries and this ledger only. No parity matrix changes are authorized.
- Verification intended: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --workspace --all-targets --locked`, `cargo test --workspace --all-targets --locked`, `cargo run --locked -p parity-cli -- verify-m7`, generated-header validation, Android AAR build and iOS 15 device/simulator XCFramework build. Local Rust tooling is unavailable in the execution environment; no local Cargo result is claimed.
- Implementation and evidence boundaries: catalog, device lifecycle, danmaku and playback operations are now composed through the existing typed V103 Rust protocol/resolver APIs. The platform boundary injects bounded low-level HTTP exchange, signing and registration-envelope callbacks; protocol parsing, cursor/ordering rules, validation, lifecycle state transitions and playback selection remain in Rust. Operations return explicit errors when required host callbacks are absent or fail; they do not manufacture successful catalog/playback responses. The candidate includes synthetic ABI/manifest fixtures with SHA-256 provenance validation and a JNI pre-allocation UTF-16/UTF-8 bound. The exact Rust Fast CI passed on prior code SHA `dc727cc73676cf728287b8976e0c7dff8691ba3d`; Mobile Bindings CI on that SHA was still running when this ledger correction began. This documentation/workflow update intentionally triggers both candidate workflows again so final evidence can bind to the resulting exact PR head. No local Cargo/Xcode/Android build is claimed. Automated checks do not prove physical-device use, live upstream parity, authorization of production host adapters, real signing behavior, DRM-key behavior, or playback on a device; independent AUDITOR must assess those boundaries without treating structural CI as functional-parity proof.
- Required gates remain: independent AUDITOR and REVIEWER; PM-FIXTURE-029 global fixture audit; AUD-M0-002 source-rights/NOTICE/license gate before public Release; AUD-M6-007 as an M8 follow-up. No Release/tag is authorized.


## M7 developer remediation evidence — exact code CI passed; independent audit pending

This append-only entry supersedes the earlier M7 developer-candidate note above for the current implementation. It is a **DEVELOPER evidence record**, not an independent AUDITOR or REVIEWER decision.

| Milestone / work item | Code SHA | CI evidence | Platform artifacts and smoke evidence | Independent AUDITOR | Independent REVIEWER | Boundaries / retained gates |
|---|---|---|---|---|---|---|
| M7 / M7-FFI-MOBILE-001 — response to AUD-M7-009/010 (P1) and AUD-M7-011/012 (P2) | `822816c0a4f7f98ba49b7bc2ef4bbf3ee515c997`; PR #7 branch `rotator/m7-ffi-mobile-bindings-20261207`, based on `94bfada8ee78ce58521bb6b51f028b1546f7f006`. PR head at this point is the code SHA; a following acceptance-ledger-only commit will have a distinct docs/head SHA. | Rust Fast CI [#47976143085](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47976143085), job `147173860619`, exact `head_sha` match, completed/success. Panic/unsafe policy, Format, Clippy, Build, Test, dependency/license/advisory steps all succeeded; workspace suites total **247 passed / 0 failed**; cargo-deny advisories/bans/licenses/sources all `ok`. Mobile Bindings CI [#47976143070](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47976143070), exact `head_sha` match, completed/success; both Android and iOS jobs and all steps succeeded. | Android: exact Release AAR built, emulator instrumentation ran 1 test and completed, consuming `beixiaoguo-core-release.aar` from the same workflow job; job `147173985361`. Artifact `16130892227`, size `1978727` bytes, digest `sha256:f91230342ec84f0f41412ea1567d51114bf6724d4db28707139f857e910b8029`. iOS: iOS 15 device+simulator XCFramework built and inspected; simulator smoke reports PASS for ABI, ProfileJSON, Cancel and close/drain; job `147173985167`. Artifact `16130776720`, size `34810948` bytes, digest `sha256:cb04895b74d340e407e8a869b736a0f8a81b2e9459662f1065f108d3f0876cb7`. Both artifacts' workflow metadata binds to run `47976143070` and exact code SHA `822816c0a4f7f98ba49b7bc2ef4bbf3ee515c997`. | PENDING — new independent audit must review the full current PR head/diff, verify the four prior findings against this exact code, all KEEP/parity rows, source/provenance/license, ABI/FFI/JNI/Swift ownership, concurrency, cancellation/resource/error boundaries and limitations. Old report only reviewed SHA `cc576c045a9f420fc5bf1b2e16a1f30a821a1a11`. | PENDING — only after fresh independent AUDITOR decision. | CI and synthetic emulator/simulator tests do not establish live-upstream parity, physical-device use/playback, production credentials/signing, DRM behavior, publisher authentication, or real performance/RSS. Host must compute digest/length and obtain update manifest through a trusted channel; SHA-256 matching is an integrity check, not publisher authentication. `PM-FIXTURE-029` global fixture audit remains open; `AUD-M0-002` source-rights/NOTICE/license gate remains mandatory before public Release; `AUD-M6-007` remains an M8 follow-up. No merge/tag/Release authorized. |

### Remediation summary (developer-reported; independent verification pending)

- `AUD-M7-009`: target pairs are constrained to Android `arm64-v8a`/`x86_64` and iOS `arm64-device`; `VerifyUpdateAsset` compares host-observed SHA-256, exact byte length, platform/architecture, Core version and ABI with the selected manifest entry/current ABI. Android Kotlin and iOS Swift façades expose the method. Positive and negative tests cover hash, size, target, version and ABI; `verify-m7` runs the verifier against declared targets and a negative size case.
- `AUD-M7-010`: a client-level admission gate wraps non-Close raw C ABI calls. Close stops new admission, cancels playback/host/runtime/prefetch, waits for admitted calls and runtime callback drain within one bounded grace deadline, then clears profile state. Raw C-ABI synchronization tests cover blocked `ProfileJSON` and `ResetProfile`.
- `AUD-M7-011`: actual FFI `guarded` panic boundary is driven using `resume_unwind`; the test verifies the panic error envelope and frees the allocation using `bxg_free_string`.
- `AUD-M7-012`: Android smoke now consumes the exact Release AAR built in the same job, rather than the library's Debug output.

### Exact evidence identifiers

- Rust Fast: run `47976143085`, job `147173860619`, code/head SHA `822816c0a4f7f98ba49b7bc2ef4bbf3ee515c997`.
- Mobile Bindings: run `47976143070`, Android job `147173985361`, iOS job `147173985167`, code/head SHA `822816c0a4f7f98ba49b7bc2ef4bbf3ee515c997`.
- Android artifact: `16130892227`, `1978727` bytes, `sha256:f91230342ec84f0f41412ea1567d51114bf6724d4db28707139f857e910b8029`.
- iOS artifact: `16130776720`, `34810948` bytes, `sha256:cb04895b74d340e407e8a869b736a0f8a81b2e9459662f1065f108d3f0876cb7`.
- Workflow definition blob on the code SHA: `dbf307759756924e66489bafa8b72ff249c5ab9f`.
- The full current PR diff has 41 changed paths; it does not include `docs/PARITY_MATRIX.md`. The M7 parity matrix remains unchanged.

### Documentation-only follow-up CI behavior

This acceptance-ledger change does not alter implementation code. `rust-ci.yml` has no `paths` filter on `pull_request`; Mobile Bindings CI does have a `pull_request.paths` allowlist, but GitHub evaluates the changed-file set for the overall pull request, not just the latest commit. Because this PR still contains changed paths under `bindings/**`, `crates/core-ffi/**` and the M7 fixture/workflow paths, both workflows were queued for the documentation-bearing PR head `d9acd36b0a6c23e1fd264b33ffdb4e32e8268314` (Rust Fast run `47977370693`, Mobile Bindings run `47977370838`). Their results must be rechecked on the eventual final PR head before the independent audit handoff. The earlier Mobile Bindings artifacts above remain valid exact-code-SHA artifacts for `d9acd36b0a6c23e1fd264b33ffdb4e32e8268314`'s parent code SHA `822816c0a4f7f98ba49b7bc2ef4bbf3ee515c997`; do not mislabel them as artifacts built from the docs-bearing head. Keep implementation code SHA, docs blob SHA and PR head SHA distinct.


## M7 lifecycle callback remediation evidence — exact code SHA 19cfd8abc2a3b01d32d03ac7323a22fd8406770a

This is a DEVELOPER implementation/evidence record responding to the independent audit findings `AUD-M7-013` (P1) and `AUD-M7-014` (P2). It is not an independent audit, reviewer acceptance, merge authorization or Release decision.

### Candidate and scope

- Work item: `M7-FFI-MOBILE-001`; existing branch `rotator/m7-ffi-mobile-bindings-20261207`; existing PR #7 remains OPEN/DRAFT.
- Implementation/code SHA: `19cfd8abc2a3b01d32d03ac7323a22fd8406770a`; base SHA: `94bfada8ee78ce58521bb6b51f028b1546f7f006`.
- The PR at this code SHA has 41 changed paths (35 added, 6 modified), with no deleted paths. `docs/PARITY_MATRIX.md` is unchanged. The remediation stayed on the existing M7 branch and PR.
- The final docs-bearing PR head will be a separate SHA after this ledger append. Exact final PR-head workflow IDs and artifact metadata must be recorded in the subsequent `rotator-state` checkpoint; do not treat this implementation SHA as the final docs-bearing PR head.

### Finding disposition — developer-reported, independent verification pending

- `AUD-M7-013` (P1): host `cancel_all` and `close` notifications now run serially on a dedicated native lifecycle worker, not inline on the C-ABI Close caller. Core-owned cancellation is signaled before the foreign cancellation notification is queued. Close waits for host lifecycle completion only with the remaining portion of the same grace deadline; a blocked callback results in `close_timeout`, while the opaque context remains retained until the close callback itself returns. Close is queued once, after admitted request callbacks and earlier lifecycle notifications drain.
- `AUD-M7-014` (P2): lifecycle transitions use nonblocking `try_lifecycle_lock` admission and return `concurrency_limit` on same-client re-entry. Profile replacement now holds that admission across registration/activation callbacks; `ResetProfile` acquires it before cancellation side effects. The ABI callback contract is documented in `bindings/README.md`.
- New deterministic regressions cover blocked `cancel_all`, blocked `close`, context lifetime and exactly-once close, plus same-client re-entry through the production `ReplaceDeviceProfile` registration-encoder callback. Tests were added; assertions were not weakened and existing tests were not removed.

### Exact code-SHA CI and platform evidence

| Workflow | Run / job | Exact head SHA | Result and evidence |
|---|---|---|---|
| Rust Fast CI | Run [47989546601](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47989546601), job `147218188722` | `19cfd8abc2a3b01d32d03ac7323a22fd8406770a` | Completed/success. Panic/unsafe policy, Format, Clippy, workspace Build, workspace Test and cargo-deny dependency/advisory checks all succeeded. Workspace test logs total **250 passed / 0 failed**. |
| Mobile Bindings CI — Android | Run [47989546608](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47989546608), job `147218239819` | `19cfd8abc2a3b01d32d03ac7323a22fd8406770a` | Completed/success. Header verification, M7 Rust tests and `parity-cli verify-m7`, Release AAR build, arm64-v8a and x86_64 JNI dependency inspection, KVM and exact Release AAR emulator smoke all succeeded. Instrumentation log: **1 test started, 1 test finished**; Gradle reported BUILD SUCCESSFUL. |
| Mobile Bindings CI — iOS 15 | Run [47989546608](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47989546608), job `147218240208` | `19cfd8abc2a3b01d32d03ac7323a22fd8406770a` | Completed/success. Header verification, M7 Rust tests and `parity-cli verify-m7`, iOS 15 device+simulator XCFramework build/inspection and simulator ABI/ProfileJSON/Cancel/close-drain smoke all succeeded. Simulator log explicitly reports PASS. |

The Mobile Bindings run's M7 FFI test suite reports **24 passed / 0 failed** on each platform; `verify-m7` reports that the ABI contract, fixture provenance hashes, mobile API inventory, supported targets, and downloaded-asset SHA-256/length/version/ABI comparisons passed. The three new lifecycle regressions are present and passed in the iOS job log; the same 24-test suite and verifier passed in the Android job.

### Platform artifacts (all bound by workflow metadata to code SHA above)

- Android Release AAR: artifact `16137495236`, `beixiaoguo-core-android-aar`, **2,026,022 bytes**, digest `sha256:b58e8cc1c0588917de7042431e1219a8f7f2ee44f8d7e2168727b71edc23a336`, 14-day retention (expires 2026-12-22).
- iOS 15 XCFramework: artifact `16137230531`, `beixiaoguo-core-ios15-xcframework`, **35,085,394 bytes**, digest `sha256:ac48b1dcad41420248f51962153b605f931db5ce18bde898a368de46dbe824e9`, 14-day retention (expires 2026-12-22).
- Both artifact records report workflow run `47989546608`, branch `rotator/m7-ffi-mobile-bindings-20261207`, and exact `head_sha` `19cfd8abc2a3b01d32d03ac7323a22fd8406770a`.

### Candidate CI failure analysis and counter continuity

Eight Rust Fast candidate CI attempts failed before the successful code SHA above. They were engineering failures, not infrastructure failures:

1. `8eb298898547254efccc5bdb1678144998e93154`: missing `CallbackHost` impl delimiter (Format).
2. `21105fff6671bae3f32831c20af876d02c1edd80`: the same delimiter root repeated (Format); the response switched to checking the enclosing impl structure explicitly.
3. `0ba602884f1a62af0dfeedf3aaa312327e2c124f`: rustfmt layout mismatch (Format).
4. `ce384b745ff09c9ba6bb3334a3657f6b2cd0ccd6`: raw-pointer field capture did not satisfy the worker closure's `Send` requirement (Build); the worker now captures the explicitly `Send` wrapper as a whole and accesses the pointer through a method.
5. `ccc1e1c26f7f702bcb0517c8ce7a4e3d580b545a`: the initial same-client re-entry regression did not reach the intended callback (Test).
6. `6e85c77707900a7f13711f0cd856c40f266bacdc`: one exact rustfmt line-wrap mismatch (Format).
7. `29431abcbb4fafc9e298874ffd1416f0aabf4889`: the pre-existing async lifecycle test inspected callback release before the worker had finished (Test); completion channels and `wait_for_close` now synchronize the assertion.
8. `cd44dfd620237b023b5961ff0c9add51d8261fff`: the re-entry test still did not exercise the first foreign callback, which is the registration encoder (Test); the regression now routes re-entry through that production callback on `ReplaceDeviceProfile`.

After the third failed candidate, an RCA/replan was performed. The new validation strategy checks exact failing steps/logs, performs a complete source-shape review before each update, and exercises re-entry through the actual production registration callback. Two formal strategy changes were recorded: the repeated-root correction and the post-third-failure RCA/test-strategy replan. Counter progression from the prior auditor checkpoint is therefore: `root_attempt_count 158 → 166` (eight failed candidate runs); `strategy_switch_count 22 → 24`; `infra_failure_count` remains **1**; `last_deep_replan_at_root_attempt_count` becomes **161**; the latest successful Rust Fast run resets `same_root_failure_streak` to **0**. Mobile runs canceled by subsequent candidate pushes are not counted as failed candidate runs.

### Remaining boundaries

This evidence establishes the recorded CI builds, synthetic emulator/simulator smoke tests and fixture verifier only. It does not establish physical-device operation, live-upstream parity, production credentials/signing, DRM behavior, publisher authentication, or production performance/RSS. The independent AUDITOR must re-check the entire current PR diff, all KEEPs, source/provenance and license rights, ABI/FFI/JNI/Swift ownership, concurrency/cancellation/resource limits and error semantics. `PM-FIXTURE-029_GLOBAL_AUDIT`, `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` and `AUD-M6-007_M8_FOLLOW_UP_NOT_FIXED` remain open. No merge, tag, Release or DONE status is authorized.


## M7 R8-minified Android consumer and platform smoke — exact PR head 12d1f4f6 (append-only, 2026-12-08)

This is developer-owned candidate evidence for the M7 remediation batch, not an independent audit or merge/release decision.

### Candidate identity and scope

- Work item: `M7-FFI-MOBILE-001`; PR #7 remains OPEN/DRAFT on `rotator/m7-ffi-mobile-bindings-20261207`.
- Base/main SHA: `94bfada8ee78ce58521bb6b51f028b1546f7f006`.
- Implementation/code SHA: `e0e65c13b6bd820502573b92d02e2d597b617820`.
- Exact PR head exercised by the workflow and both artifacts: `12d1f4f69835a3a10340a5daaba7d022575d0b11`. The latest head includes the Mobile Bindings workflow repair that retains the merged R8 consumer-rule assertions and runs the minified Release consumer smoke instead of stopping at a brittle identity-mapping-file assertion.
- Live PR reports 43 changed paths (37 added, 6 modified, 0 removed); `docs/PARITY_MATRIX.md` is unchanged. Work stayed on the existing M7 branch and PR.
- The local Rust toolchain is unavailable on this execution node. No local Cargo, Xcode or Gradle result is claimed.

### Exact-head CI

| Workflow / job | Exact run / job | Exact head SHA | Result |
|---|---|---|---|
| Rust Fast CI | Run [48015950110](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48015950110), job `147304915369` | `12d1f4f69835a3a10340a5daaba7d022575d0b11` | Completed/success. Release panic/unsafe policy, Format, Clippy, workspace Build, workspace Test and dependency license/advisory steps all succeeded. Workspace tests: **253 passed / 0 failed**. cargo-deny reports advisories, bans, licenses and sources all `ok`. |
| Mobile Bindings CI — Android AAR (arm64-v8a + x86_64) | Run [48015949953](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48015949953), job `147304914885` | `12d1f4f69835a3a10340a5daaba7d022575d0b11` | Completed/success. Header verification, M7 Rust tests and `parity-cli verify-m7`, AAR build/inspection, KVM and emulator smoke all succeeded. The separately installed Debug instrumentation APK executed the two smoke tests against the R8-minified Release consumer; output contains `OK (2 tests)` and `INSTRUMENTATION_CODE: -1`. Both callback-path assertions and callback counters passed. |
| Mobile Bindings CI — iOS 15 XCFramework (device + simulator) | Run [48015949953](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48015949953), job `147304914468` | `12d1f4f69835a3a10340a5daaba7d022575d0b11` | Completed/success. Header verification, M7 Rust tests and `verify-m7`, device/simulator XCFramework build/inspection, and simulator ABI/client lifecycle smoke all succeeded. Simulator log reports PASS for ABI, ProfileJSON, Cancel and close/drain. |

### Exact-head platform artifacts

Both artifact records are workflow-upload archive metadata and bind to run `48015949953`, branch `rotator/m7-ffi-mobile-bindings-20261207`, and exact head SHA `12d1f4f69835a3a10340a5daaba7d022575d0b11`.

- Android Release AAR: artifact `16148415815`, `beixiaoguo-core-android-aar`, **2,030,917 bytes**, archive digest `sha256:099836e12f3f701b73d153e46dadc733bde965927b7e532190e6de9bf7469c34`, expires `2026-12-22T08:11:05Z`.
- iOS 15 XCFramework: artifact `16147577415`, `beixiaoguo-core-ios15-xcframework`, **35,128,332 bytes**, archive digest `sha256:e562e169b962f2b68e1ad62dc74853f026f8552faf22e8621fccb48e03e2653b`, expires `2026-12-22T08:11:21Z`.

These SHA-256 values identify the uploaded workflow archives; they are not claims about the digest of the extracted AAR or XCFramework directory.

### Audit status and boundaries

- `AUD-M7-015`, `AUD-M7-016` and `AUD-M7-017` remain developer-remediated claims pending a fresh independent audit of the final documented PR head. The previous audit reviewed the older head `fbf94af0c1d8c1e5359bc5a29830d33625bb0c6f` and cannot be treated as acceptance of this candidate.
- Required retained gates remain `PM-FIXTURE-029_GLOBAL_AUDIT`, `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` and `AUD-M6-007_M8_FOLLOW_UP_NOT_FIXED`.
- Evidence is limited to automated CI, synthetic fixtures and emulator/simulator smoke. It does not prove physical-device operation, live-upstream parity, production signing/credentials, DRM behavior, publisher authentication or production performance/RSS.
- This entry records developer evidence only. No self-approval, merge, tag, Release or DONE is authorized. Both workflows must be checked again on the next docs-bearing PR head before handing to the independent AUDITOR.


## M8 full audit and retained-gate remediation — developer candidate

- Work item: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- Base SHA: `5bf7a6325001b95307760f2cfc32022947fa1570`.
- Candidate source scope: M8 global fixture manifest/verifier; synthetic fixture provenance; M6 allowlisted guest-cookie compatibility; Android AAR minimum-SDK/package contract; CI/acceptance evidence.
- M8 candidate uses `fixtures/m8/fixture_manifest.json` to pin the complete 120-file M1–M7 fixture/provenance set by Git blob object ID, enforce an exact path set and bounded file/corpus sizes, reject symlinks, and scan for non-reserved HTTP(S) URLs and obvious credential/private-key markers. The verifier calls the existing semantic `verify-m1` through `verify-m7` checks. Git blob identities detect byte drift; they are not signatures and do not prove lawful origin or redistribution rights.
- New `fixtures/m1/PROVENANCE.md`, `m2/PROVENANCE.md`, `m3/PROVENANCE.md`, and `m7/PROVENANCE.md` document the intended synthetic-only status. Existing M4/M5/M6 and M7 JSON provenance records remain in the manifest. These are developer statements and must be critically reviewed by the independent AUDITOR; they do not establish upstream rights.
- `AUD-M6-007_M8_FOLLOW_UP_NOT_FIXED`: remediation normalizes allowlisted cookie names case-insensitively and ignores empty/oversized/control-character/invalid values without erasing previously retained profile fields or failing a successful device response. The M8 synthetic regression exercises mixed-case names, empty/oversized/control values and ignores a non-allowlisted session cookie. Verify this behavior independently against the pinned Go contract before closing the finding.
- `AUD-M7-018_ANDROID_API23_MINIMUM_VS_API24_CORE_BUILD_TARGET`: selected the audited alternative of raising Android AAR `minSdk` from 23 to 24, documenting supported ABI/package constraints and making `verify-m8` enforce consistency with API-24 linkers. This is candidate remediation only; the independent AUDITOR and REVIEWER must verify it before marking the P2 closed.
- CI adds `cargo run --locked -p parity-cli -- verify-m8` to Rust Fast CI and to both platform workflows; platform workflows also run core-runtime tests. Exact final-candidate SHA, all jobs/steps and the new run logs are required before handoff.

### Still-open release and audit decisions

`PM-FIXTURE-029_GLOBAL_AUDIT` remains open until an independent Auditor reviews fixture-by-fixture origin/rights evidence, manifest completeness, semantic verifier coverage, and false positives/negatives in the scans. The verifier and provenance notes alone are not an independent global audit.

`AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remains open. The root MIT license and an MIT-only dependency policy do not grant authority to redistribute any upstream Go source, third-party contribution, upstream content, signatures, credentials, or other materials. No source-rights approval has been inferred or fabricated. A named, reviewable rights/licensing/NOTICE/attribution inventory and the required authorization decision must precede any public release.

The M8 implementation and acceptance entry are developer-owned candidate evidence, not audit or review. No tag, GitHub Release, public AAR/XCFramework, or DONE state is authorized by this entry. On the exact final code SHA, Rust Fast CI and both platform workflows must pass, then independent AUDITOR and independent REVIEWER must complete their roles. Technical acceptance may produce at most `RELEASE_CANDIDATE`; release and DONE remain separately gated by the source-rights decision and verified published assets.


The M8 rights inventory is `docs/RELEASE_RIGHTS_INVENTORY.md`. It deliberately records the upstream source/reuse, fixture-origin, dependency and attribution decisions as PENDING rather than pretending that an MIT root license or a Git-blob hash proves redistribution authority. `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remains open until the required independent evidence and maintainer authorization are recorded.


### M8 exact-head full CI and platform artifact evidence — 2026-12-08

This is a developer evidence addendum for the exact implementation candidate below. It is not an independent audit, acceptance decision, source-rights grant, or release authorization.

- Work item: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- PR #8: OPEN, base `main` SHA `5bf7a6325001b95307760f2cfc32022947fa1570`, head branch `rotator/m8-full-audit-release-gates-20261208`.
- Exact implementation/code SHA exercised by all three CI jobs and both uploaded platform archives: `81d6043c01e09326491225afee6b2a04e29990b5`.
- At this code SHA the PR diff contains 17 files (+1,779 / -21); no M8 change was made to the Go compatibility KEEP matrix.

#### Exact-head workflows

| Workflow / job | Run / job | Exact head SHA | Result |
|---|---|---|---|
| Rust Fast CI — Format, Clippy, Build, Test and License | Run [48039832670](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48039832670), job `147385922964` | `81d6043c01e09326491225afee6b2a04e29990b5` | Completed/success. Release panic/unsafe policy, Format, Clippy, workspace Build, workspace Test, `parity-cli verify-m8`, and cargo-deny dependency advisory/bans/licenses/sources steps all succeeded. The run's M8 verifier step passed. |
| Mobile Bindings CI — Android AAR (arm64-v8a + x86_64) | Run [48039832726](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48039832726), job `147385968971` | `81d6043c01e09326491225afee6b2a04e29990b5` | Completed/success. Header check, native and M8 fixture contract tests, AAR build/package inspection, Android emulator plus minified Release consumer smoke, and artifact upload all completed successfully. Every reported job step concluded successfully. |
| Mobile Bindings CI — iOS 15 XCFramework (device + simulator) | Run [48039832726](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48039832726), job `147385969466` | `81d6043c01e09326491225afee6b2a04e29990b5` | Completed/success. Header check, native and M8 fixture contract tests, iOS 15 device/simulator XCFramework build/inspection, simulator ABI and client-lifecycle smoke, and artifact upload all completed successfully. Every reported job step concluded successfully. |

The GitHub check-runs for the exact SHA contain these three completed/success jobs, and both workflows report the same exact head SHA. The Rust workflow reports the workspace test and verifier steps as successful; this records CI evidence, not a local toolchain execution by this Rotator node.

#### Exact-run platform artifact records

Both archive records below are attached to Mobile Bindings run `48039832726`, branch `rotator/m8-full-audit-release-gates-20261208`, exact head `81d6043c01e09326491225afee6b2a04e29990b5`, and are not expired at the time of recording.

- Android AAR workflow archive: artifact `16158726092`, `beixiaoguo-core-android-aar`, **2,031,124 bytes**, GitHub artifact archive digest `sha256:eafb90bd4975ed8dcc8c944428747d48f89a421bbe4998f8d8421502a05ca43c`, created `2026-12-08T10:33:19Z`, expires `2026-12-22T10:33:19Z`.
- iOS 15 XCFramework workflow archive: artifact `16158093464`, `beixiaoguo-core-ios15-xcframework`, **35,129,268 bytes**, GitHub artifact archive digest `sha256:d703ea34968ee0a96f100b4bccde4ec5a0087d0a3c8091947109e2f70efed8bb`, created `2026-12-08T10:35:15Z`, expires `2026-12-22T10:35:00Z`.

These digests identify GitHub's uploaded workflow ZIP archives only. They are not extracted AAR/XCFramework content digests and are not the final published release-asset checksums.

#### Remediation and retained gates

- The preceding independent audit reviewed only `6ed2ff6c4b167315e3d8128f9245118a62d727c8` and returned `AUD-M8-001` (P1), `AUD-M8-002` (P2), and `AUD-M8-003` (P2). The developer remediation batch is present in code SHA `81d6043c01e09326491225afee6b2a04e29990b5`: URL scanning is hardened with negative/positive regression coverage; manifest schema v2 distinguishes the 116 inherited files from four M8-created provenance supplements; and the semicolon test is explicitly scoped to the parsed-cookie validator rather than overstating end-to-end parsing coverage. These are remediation claims pending a fresh independent Auditor review of this exact candidate.
- `AUD-M6-007` and `AUD-M7-018` remain pending independent re-review against the pinned Go contract and the Android API-24 package/build contract respectively.
- `PM-FIXTURE-029_GLOBAL_AUDIT` remains open pending independent fixture-by-fixture source/origin and verifier review. `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remains open; `docs/RELEASE_RIGHTS_INVENTORY.md` explicitly records upstream source/reuse, fixture-origin, dependency, NOTICE/attribution and maintainer authorization decisions as PENDING.
- This evidence supports a fresh independent audit handoff only. It authorizes no merge, tag, public AAR/XCFramework, GitHub Release, or DONE status. A successful technical review can advance at most to `RELEASE_CANDIDATE`; rights and published-asset gates remain separate.



### M8 documentation-bearing PR-head CI revalidation — 2026-12-08

This developer evidence addendum records the completed workflows for the exact documentation-bearing PR head. It is not an independent audit, Reviewer decision, rights grant, merge authorization or release authorization.

- Work item: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- PR #8 remains OPEN on `rotator/m8-full-audit-release-gates-20261208`, based on `main@5bf7a6325001b95307760f2cfc32022947fa1570`.
- Implementation/code SHA remains `81d6043c01e09326491225afee6b2a04e29990b5`.
- Documentation-bearing PR head SHA: `c2f6de7d5a885f76e593e698f23d051f1782b859`. The head commit adds only `docs/PARITY_ACCEPTANCE.md` to the implementation candidate; production code, tests, fixtures, dependencies and workflows are unchanged.

#### Exact documentation-head CI

| Workflow / job | Run / job | Exact run head SHA | Result |
|---|---|---|---|
| Rust Fast CI — Format, Clippy, Build, Test and License | Run [48041856327](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48041856327), job `147392927509` | `c2f6de7d5a885f76e593e698f23d051f1782b859` | Completed/success. Unsafe/panic policy, Format, Clippy, workspace Build, workspace Test, `parity-cli verify-m8` and cargo-deny dependency/advisory checks all succeeded. The workspace test step reports **260 passed / 0 failed**. |
| Mobile Bindings CI — Android AAR (arm64-v8a + x86_64) | Run [48041856346](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48041856346), job `147392927346` | `c2f6de7d5a885f76e593e698f23d051f1782b859` | Completed/success. All job steps passed, including generated-header verification, native/M8 fixture tests, AAR build and package inspection, Android emulator smoke using the minified Release consumer, and artifact upload. |
| Mobile Bindings CI — iOS 15 XCFramework (device + simulator) | Run [48041856346](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48041856346), job `147392927805` | `c2f6de7d5a885f76e593e698f23d051f1782b859` | Completed/success. All job steps passed, including generated-header verification, native/M8 fixture tests, iOS 15 device/simulator XCFramework build and inspection, simulator ABI/client-lifecycle smoke, and artifact upload. |

#### Exact-run platform archive records

Both artifacts are attached to Mobile Bindings run `48041856346` and its exact PR head `c2f6de7d5a885f76e593e698f23d051f1782b859`. The SHA-256 digests below identify GitHub workflow ZIP archives, not extracted package contents or published release assets.

- Android AAR workflow archive: artifact `16160216109`, `beixiaoguo-core-android-aar`, **2,031,124 bytes**, archive digest `sha256:2d873264b515fe033c27e5a659e4835ed3970d9a60a82251f9d4ed771e755682`, created `2026-12-08T10:45:07Z`, expires `2026-12-22T10:45:06Z`.
- iOS 15 XCFramework workflow archive: artifact `16159093356`, `beixiaoguo-core-ios15-xcframework`, **35,129,268 bytes**, archive digest `sha256:c7229835af93ff5f5058fc091d57f55d14bb29ef5796e1c0635dc179b15114dc`, created `2026-12-08T10:53:48Z`, expires `2026-12-22T10:53:33Z`.

These workflows establish automated Rust tests, verifier/license checks and synthetic emulator/simulator smoke only. This Rotator API execution did not run local Cargo, Gradle or Xcode commands. CI artifacts do not establish physical-device operation, live-upstream parity, production credentials/signing, DRM behavior, production performance/RSS, publisher authentication, or redistribution rights.

The preceding independent audit reviewed only code SHA `6ed2ff6c4b167315e3d8128f9245118a62d727c8` and returned one P1 plus two P2 findings. The remediation claims on code SHA `81d6043c01e09326491225afee6b2a04e29990b5` remain **pending fresh independent AUDITOR review**; this documentation-head CI record does not close them. `PM-FIXTURE-029_GLOBAL_AUDIT`, `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE`, `AUD-M6-007_M8_REMEDIATION_PENDING_AUDIT`, and `AUD-M7-018_ANDROID_API23_MINIMUM_VS_API24_CORE_BUILD_TARGET_PENDING_AUDIT` remain open pending their authorized independent dispositions. No merge, tag, public Release, public SDK asset, or DONE status is authorized.


### M8 P1 remediation candidate — exact code SHA CI and platform artifact evidence — 2026-12-08

This developer evidence addendum records completed exact-code-SHA verification for remediation of `AUD-M8-001` and `AUD-M8-004`. It is not an independent audit, Reviewer decision, rights grant, merge authorization or release authorization.

- Work item: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- PR #8 remains OPEN on `rotator/m8-full-audit-release-gates-20261208`, based on `main@5bf7a6325001b95307760f2cfc32022947fa1570`.
- Prior documentation-bearing candidate head: `618a884dbe1d19a6fac43fd9ed362e8115e58796`.
- Remediation implementation-code SHA and exact CI head: `630aa127f06dcfa6b249791136454c0c27cb013f`.
- Remediation commit sequence: `4b62287046d5070b813318966f01a94ece6e820e`, then `630aa127f06dcfa6b249791136454c0c27cb013f`. The only path changed after the prior docs head is `crates/parity-cli/src/main.rs`; no fixture bytes, dependencies, KEEP rows or workflows changed.
- `AUD-M8-001`: JSON-escape-aware scanning now checks raw text, a decoded scan view and recursively decoded JSON string values/object keys. Regression tests cover escaped scheme characters and colon, nested values, malformed URL-like encodings and reserved-host positive controls.
- `AUD-M8-004`: bounded case-insensitive PEM label detection covers generic/encrypted PRIVATE KEY and RSA/EC/DSA/OPENSSH PRIVATE KEY. Negative controls retain PUBLIC KEY, certificate and documentation text; existing bearer/GitHub/AWS marker checks remain.
- The initial exact Rust CI attempt on `4b62287046d5070b813318966f01a94ece6e820e` failed one new negative test because `outside.example.net` is inside the verifier's reserved `example.net` family. The scanner correctly accepted it. The test control was corrected to `outside.example.net.evil` in `630aa127f06dcfa6b249791136454c0c27cb013f`. This was an engineering/test-fixture correction, not an infrastructure failure.

#### Exact implementation-code SHA CI

| Workflow / job | Run / job | Exact run head SHA | Result |
|---|---|---|---|
| Rust Fast CI — Format, Clippy, Build, Test and License | Run [48049896082](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48049896082), job `147420609529` | `630aa127f06dcfa6b249791136454c0c27cb013f` | Completed/success. Unsafe/panic policy, Format, Clippy, workspace Build, workspace Test, `parity-cli verify-m8`, and cargo-deny dependency/advisory/license/source checks all succeeded. Workspace test binaries report **265 passed / 0 failed** in aggregate. |
| Mobile Bindings CI — Android AAR (arm64-v8a + x86_64) | Run [48049896064](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48049896064), job `147420757272` | `630aa127f06dcfa6b249791136454c0c27cb013f` | Completed/success. Header verification, native/M8 contract tests, AAR build/package inspection, Android emulator and minified Release consumer smoke, and artifact upload succeeded. |
| Mobile Bindings CI — iOS 15 XCFramework (device + simulator) | Run [48049896064](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48049896064), job `147420756515` | `630aa127f06dcfa6b249791136454c0c27cb013f` | Completed/success. Header verification, native/M8 contract tests, iOS 15 XCFramework build/inspection, simulator ABI/client-lifecycle smoke, and artifact upload succeeded. |

All three jobs completed successfully on the same exact implementation-code SHA. These are automated CI results; this Rotator execution did not run local Cargo, Gradle or Xcode commands because the local toolchain remains unavailable.

#### Exact-run platform archive records

Both GitHub workflow artifacts are attached to Mobile Bindings run `48049896064`, exact head `630aa127f06dcfa6b249791136454c0c27cb013f`, and were not expired when recorded.

- Android AAR workflow archive: artifact `16161319572`, `beixiaoguo-core-android-aar`, **2,031,124 bytes**, GitHub ZIP archive digest `sha256:c11e053451ac2222f63f8c4838ce05835c8193d9cc352a3f71e33e4f84ee8995`, created `2026-12-08T11:34:27Z`, expires `2026-12-22T11:34:26Z`.
- iOS 15 XCFramework workflow archive: artifact `16164470174`, `beixiaoguo-core-ios15-xcframework`, **35,129,262 bytes**, GitHub ZIP archive digest `sha256:38b1432b8ef8641c2e0ab824a572907baa75cf4998e4847fab7a73d251ab21c4`, created `2026-12-08T11:41:16Z`, expires `2026-12-22T11:40:55Z`.

These SHA-256 values identify GitHub's uploaded workflow ZIP archives only. They are not extracted AAR/XCFramework content digests or final published Release asset checksums. CI emulator/simulator smoke does not establish physical-device operation, live-upstream parity, production credentials/signing, DRM behavior, production performance/RSS, publisher authentication or redistribution rights.

#### Independent review and release gates remain open

The preceding independent audit reviewed an earlier code SHA and returned `AUD-M8-001` and `AUD-M8-004` as P1. The remediation recorded here on code SHA `630aa127f06dcfa6b249791136454c0c27cb013f` is **pending fresh independent AUDITOR review**; developer CI evidence does not close either finding. `AUD-M8-002` and `AUD-M8-003` fixes remain preserved. `AUD-M6-007` and `AUD-M7-018` remain pending independent Reviewer dispositions. `PM-FIXTURE-029_GLOBAL_AUDIT` and `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remain open. No merge, tag, public AAR/XCFramework, GitHub Release, public SDK asset or DONE status is authorized. A successful fresh technical audit can advance at most to `RELEASE_CANDIDATE`; provenance, source-reuse rights, dependencies, attribution and published-asset checks remain separate gates.

### M8 full remediation candidate — exact-head Rust and platform CI, smoke and archive evidence — 2026-12-08

This developer evidence addendum records the completed CI and downloaded workflow-archive verification for the current remediation candidate. It is not an independent audit, Reviewer decision, rights grant, merge authorization or release authorization.

- Work item / failure group: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- PR #8 remains OPEN, non-draft, based on `main@5bf7a6325001b95307760f2cfc32022947fa1570`, on branch `rotator/m8-full-audit-release-gates-20261208`.
- Exact implementation candidate / PR head SHA exercised by Rust Fast and both Mobile Bindings jobs: `97ca3a392391449e572501e9412d7d97128b3a43`.
- Live PR diff: 17 files, +2,483 / -28. The diff includes the M8 fixture manifest/verifier/provenance and release-rights inventory, M6 guest-cookie compatibility, Android API-24 AAR package contract, CI changes and acceptance evidence. No `PARITY_MATRIX.md` KEEP rows were removed or weakened.
- The consolidated remediation batch includes commits `bf5e64ba820968ed3494a1d98de7de467b4dcfbc`, `a57c29a2c96ce19b07e599064b969e2090cd5a54`, `391dc6e6dc3c2b3e3ecc284f7f7d365950b63cea`, `651e5e9d6ed976d59d0a809beb72f6fd92eb1fb1` and final candidate `97ca3a392391449e572501e9412d7d97128b3a43`.
- `AUD-M8-001` remediation now scans nested serialized JSON in text values and object keys, with a maximum nested JSON depth of 8 and a 1 MiB scan limit; ambiguous escaped JSON-looking content is rejected fail-closed. Regression coverage includes nested URL values/keys, reserved-host positive controls and depth overflow.
- `AUD-M8-004` remediation checks raw and JSON-decoded text for generic, encrypted, RSA, EC, DSA and OpenSSH private-key PEM labels, including nested keys/values, with bounded recursive inspection and public-key/certificate negative controls.
- `AUD-M6-007` remediation parses the first Set-Cookie pair using the pinned Go 1.26.0 `net/http` semantics before the guest allowlist/byte-cap/preservation checks. Fixture vectors cover matching quote removal, quoted inner whitespace, leading whitespace after '=', trailing pair whitespace, attributes and invalid backslash octets. The three-cookie allowlist, 4096-byte cap and prior-value preservation remain.
- The 120-entry M8 manifest remains schema v2: 116 inherited M1–M7 file identities plus four M8-authored provenance supplements. The inherited fixture bytes and manifest were unchanged in this remediation batch. Git blob identities establish byte identity, not authorship or redistribution rights.

#### Exact-head CI

| Workflow / job | Run / job | Exact candidate SHA | Result |
|---|---|---|---|
| Rust Fast CI — Format, Clippy, Build, Test and License | Run [48059799106](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48059799106), job `147454621810` | `97ca3a392391449e572501e9412d7d97128b3a43` | Completed/success. Release panic/unsafe policy, Format, Clippy, workspace Build, workspace Test, `parity-cli verify-m8` and cargo-deny advisories/bans/licenses/sources all succeeded. Workspace test summaries: **268 passed / 0 failed** across 11 non-empty summaries. |
| Mobile Bindings CI — Android AAR (arm64-v8a + x86_64) | Run [48059799145](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48059799145), job `147454776557` | `97ca3a392391449e572501e9412d7d97128b3a43` | Completed/success. Header verification, native/M8 tests, AAR build/package inspection, KVM setup, emulator run and minified Release-AAR consumer smoke all succeeded. The instrumentation output contains `OK (2 tests)` and `INSTRUMENTATION_CODE: -1`. Artifact upload succeeded. |
| Mobile Bindings CI — iOS 15 XCFramework (device + simulator) | Run [48059799145](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48059799145), job `147454777313` | `97ca3a392391449e572501e9412d7d97128b3a43` | Completed/success. Header verification, native/M8 tests, iOS 15 device/simulator XCFramework build and inspection, simulator ABI/client-lifecycle smoke and artifact upload all succeeded. The simulator log reports PASS for ABI, ProfileJSON, Cancel and close/drain; core-ffi tests report **27 passed / 0 failed**, core-runtime tests **17 passed / 0 failed**. |

The Rust verifier reported success for M1–M7 semantic checks, the 120 Git-blob-pinned files, provenance/secret/URL scans, guest-cookie cases and the Android API-24 package contract. cargo-deny reported advisories, bans, licenses and sources all `ok`. These results are CI evidence; this Rotator node did not run local Cargo, Rustfmt, Clippy, Gradle or Xcode toolchains.

#### Exact-run platform workflow archives

Both artifacts were downloaded from Mobile Bindings run `48059799145`, and the ZIP bytes were locally SHA-256 checked. They were unexpired when verified.

- Android AAR archive: artifact `16168560143`, `beixiaoguo-core-android-aar`, **2,031,172 bytes**, archive SHA-256 `9a3f48f29ba4084f2db79ab67826002e1363c3116546abd7336e650372c169c9`, created `2026-12-08T12:34:21Z`, expires `2026-12-22T12:34:20Z`. The ZIP contains `beixiaoguo-core-release.aar` (2,032,891 bytes).
- iOS 15 XCFramework archive: artifact `16167352558`, `beixiaoguo-core-ios15-xcframework`, **35,134,482 bytes**, archive SHA-256 `9d817950b3a23f5080b0fcdd02310465362db4a40d5f90f6d90e6b5480fa12e0`, created `2026-12-08T12:32:21Z`, expires `2026-12-22T12:32:16Z`.

These digests identify the downloaded GitHub workflow ZIP archives only. They are not hashes of extracted AAR/XCFramework contents or published Release assets.

#### Independent review and retained gates

This is developer evidence only. `AUD-M8-001` and `AUD-M8-004` remain reopened P1 findings pending fresh independent AUDITOR review of this exact candidate. The prior fixes for `AUD-M8-002` and `AUD-M8-003` are retained. `AUD-M6-007` remediation remains pending independent verification; `AUD-M7-018` remains pending independent audit/Reviewer disposition. `PM-FIXTURE-029_GLOBAL_AUDIT` and `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remain open. The provenance supplements and Git-blob identities do not establish authorship or redistribution permission. No merge, tag, public AAR/XCFramework, GitHub Release, public SDK asset or DONE status is authorized. A technical acceptance may advance at most to `RELEASE_CANDIDATE`; rights and published-asset gates remain separate.


### M8 final technical acceptance — independent Reviewer recheck and merge

- Work item / failure group: `M8-FULL-AUDIT-RELEASE-GATES-001`.
- Base main SHA before merge: `5bf7a6325001b95307760f2cfc32022947fa1570`.
- Accepted implementation/code SHA: `97ca3a392391449e572501e9412d7d97128b3a43`.
- Final documentation-bearing PR head reviewed: `6ff165347233b5b135d9977a50781e4444526770`.
- PR #8 merge SHA (verified as the immediate post-merge `main` HEAD): `8b1805a2a188476d87bc29cfab76491b77c0c921`.
- Candidate diff: 17 files, +2,519 / -28. The Go compatibility matrix is unchanged at `docs/PARITY_MATRIX.md` blob `27354bd84ee3c1fc9a62dee9c90d01c86593638d`.
- Independent Auditor report: `audits/M8-FULL-AUDIT-RELEASE-GATES-001-2026-12-08-audit-ce07b83.md`, blob `743dfc23cb5d079dde17009b577d1d60b3f86970`, original decision `AUDIT_PASS_WITH_P2_FOLLOW_UP` (P0=0, P1=0, P2=1).
- Final independent Reviewer report and focused recheck: `audits/M8-FULL-AUDIT-RELEASE-GATES-001-2026-12-08-reviewer-6ff1653.md`, blob `878720ba49a5634c7c1d6756b49d64b477acf86a`.
- The prior Reviewer return item `AUD-M8-005` was closed after confirming that the only delta from the prior docs head `ce07b83ea9eb59d271527229a5d1999ba1322518` was the two-line status correction in `docs/RELEASE_RIGHTS_INVENTORY.md` (current blob `96a1b563c071eaf02b4efcdc8221db0891980359)). No production/test/fixture/manifest/KEEP/workflow change occurred in that correction.
- Formal technical dispositions: `AUD-M8-001` and `AUD-M8-004` CLOSED / FIX VERIFIED; `AUD-M6-007` technically remediated and Reviewer-accepted; `AUD-M7-018` API-24 package alternative Reviewer-accepted; `AUD-M8-005` CLOSED / FIX VERIFIED. No open P0/P1 remains.
- Exact documentation-bearing PR-head CI: Rust Fast run `48066887146`, job `147479122218`; Mobile Bindings run `48066887169`, Android job `147479121873`, iOS job `147479122335`. All runs/jobs completed successfully on exact PR head `6ff165347233b5b135d9977a50781e4444526770`, including Format/Clippy/Build/Test/`parity-cli verify-m8`/license-advisory checks and Android/iOS header, ABI, native contract, package build and emulator/simulator smoke steps.
- Exact-run workflow ZIP artifacts: Android artifact `16171390229`, 2,031,172 bytes, archive SHA-256 `90f40201882a3a226cb624c445e29dfc517cd022ec8aa142fc28c659976970ba`; iOS 15 artifact `16170107993`, 35,134,482 bytes, archive SHA-256 `6ce7064aef2a69df97f34881baa92ac164f654b8a9b8cbf7c264d2df161f407e`. These identify workflow ZIP archives only, not extracted or published assets.
- Verification limits: no local Rust/Gradle/Xcode toolchains were run by this Rotator node. CI/synthetic fixtures/emulator/simulator checks do not establish live-upstream parity, physical-device support, production signing/credentials, DRM behavior, production performance/RSS or redistribution rights.
- **Decision: M8 TECHNICAL ACCEPTANCE; PR #8 MERGED; technical status `RELEASE_CANDIDATE`.**
- **Release remains `BLOCKED_ON_RIGHTS`.** `PM-FIXTURE-029_GLOBAL_AUDIT` remains OPEN pending independent fixture-by-fixture origin/provenance acceptance. `AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE` remains OPEN / NOT APPROVED FOR PUBLIC DISTRIBUTION. Resolved production/build/test dependency licenses, NOTICE/attribution, valid maintainer/source-rights authorization, release workflow, and SHA-256 verification of the actual published AAR, XCFramework, C header, SDK docs and SBOM are still required.
- No tag, public Release, public SDK asset, source-rights approval or DONE status is authorized by this technical acceptance. The next work item is a separate release-rights/license gate review; no new Milestone branch is authorized by this record.


---

## Full-source audit remediation Batch 1 — exact implementation SHA CI evidence — 2026-12-10

This entry records **Developer-side implementation and CI evidence** for the P0/P1 remediation candidate. It is not an independent AUDITOR report, REVIEWER decision, merge authorization, public-release approval, or claim of live-upstream/physical-device validation.

### Identity and scope

- Work item: `FULL-CODE-AUDIT-REMEDIATION-001`.
- Repository: `xiaobei206/beixiaoguo-core-rust`.
- Base: `main@ad3fdbad53710750e1bf7476bc66f18fcaf1cd69`.
- PR: [#11 — fix(core): remediate full-source audit P0/P1 findings](https://github.com/xiaobei206/beixiaoguo-core-rust/pull/11).
- Work branch: `rotator/full-audit-remediation-20261210`.
- Exact implementation code SHA exercised by the CI listed below: `bd696f9c01813efa3f4dabf1d883d7a3057988c3`.
- Code commit sequence: `4633dc05edb2f202c455e03344b66e7d840c4b6a`, `c8887c8ff17c3e50130f2a85b8e7b62cd6dd55c6`, and `bd696f9c01813efa3f4dabf1d883d7a3057988c3`.
- Final code PR diff at this implementation SHA: 10 paths — 9 Rust source/test paths and deletion of `.github/workflows/rotator-format-m2.yml`.
- No existing `fixtures/m1`–`fixtures/m8` file, `fixtures/m8/fixture_manifest.json`, or `Cargo.lock` was changed. No public Kotlin/Swift wrapper API was changed.
- This PR creates neither a tag nor a GitHub Release.

### Implemented audit remediations and regression coverage

| Finding | Implementation in this candidate | Regression coverage |
|---|---|---|
| P0-1 | Added header-preserving signed-request execution. Original protocol-owned headers survive; signer-controlled output cannot set protected headers and can replace only non-sensitive matching headers. | Capture transport asserts Cookie, User-Agent, Content-Type, x-ss-stub and signer x-ss-req-ticket all reach the exchange. |
| P0-2 | Added Legacy signing-family classification for `POST /reading/distribution/category/landpage/v1/`. | Short-filter route classification test. |
| P0-3 | Added `selections_json` ↔ `selectionsJSON` argument alias. | Mobile camelCase argument mapping test. |
| P0-4 | Deleted `.github/workflows/rotator-format-m2.yml`, which had write permissions and direct push-to-main behavior. | PR file diff confirms deletion; workflow is absent from the PR tree. |
| P1-1 | Exported and reused the M8 Go-compatible allowlisted guest-cookie merger; removed the stale FFI duplicate. | FFI test covers case-insensitive Set-Cookie, quoted value, empty value, oversize value, valid store-region and preservation of the previous value. |
| P1-2 | Response cookies merge into the latest locked Profile rather than replacing it with a stale request snapshot. | Stale concurrent snapshot regression confirms a later response without Set-Cookie cannot erase a newer ttreq. |
| P1-3 | Direct VOD fallback data is wrapped at `data.video_model` when the upstream payload has no video_model envelope. | Direct VOD fallback fixture regression. |
| P1-4 | Playback signature headers may case-insensitively replace existing non-sensitive headers; protected and duplicate signer headers remain rejected. | Override, protected Cookie and duplicate-name regression test. |
| P1-5 | Raised the bounded series episode-list maximum from 100 to 2,000. | A 120-episode detail parses; 2,001 episodes are rejected. |
| P1-6 | Added bounded one-shot recovery to ordinary catalog requests, rebuilds requests after identity rotation, serializes compare-and-replace, reuses the winning identity on concurrent rejection, and suppresses immediate heartbeat after first registration. | First-registration heartbeat, concurrent recovery identity and bounded recovery-path regressions. |
| P1-7 | Validates callback ABI prefix/version/size before copying the full callback table; Close timeout still closes runtime/host and clears Profile state. | Truncated callback table rejection and Close-timeout cleanup regressions. |

### Exact implementation-SHA CI

All rows below ran against exact code SHA `bd696f9c01813efa3f4dabf1d883d7a3057988c3`, before this evidence-only acceptance-file update.

| Workflow / job | Run / job | Result |
|---|---|---|
| Rust Fast CI | [Run 48362654197](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48362654197) | Completed / success. Format, Clippy (`-D warnings`), workspace Build, workspace Test, unsafe/panic policy, M8 Fixture provenance and Android package contract verifier, cargo-deny advisories/bans/licenses/sources all passed. |
| Release Core SDK — exact-source checks, parity, headers, docs and SBOM | [Run 48362654447](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48362654447), job `148513109065` | Completed / success. Workspace Format/Clippy/Build/Test; `verify-m1` through `verify-m8`; dependency advisory/ban/license/source checks; generated C header/ABI; SPDX 2.3 expressions and documents; Release package generator; Android/Gradle license inventory collector; fail-closed release authorization tests; SDK docs, resolved Cargo license inventory and SPDX SBOM all passed. |
| Release Core SDK — Android AAR | Same run, job `148514885897` | Completed / success. Android AAR build/inspection and resolved Gradle/Maven build dependency and license evidence passed. |
| Release Core SDK — iOS 15 XCFramework | Same run, job `148514887289` | Completed / success. iOS 15 device/simulator XCFramework build and validation passed; Apple build tool versions recorded. |
| Release Core SDK — immutable non-publishing bundle | Same run, job `148517567448` | Completed / success. Downloaded the exact-run platform assets, bound the bundle to source/build run, validated package outputs, computed SHA-256 and uploaded the candidate bundle. |
| Release Core SDK — publish job | Same run, job `148513111963` | Skipped as expected for this non-release PR. No public Release or tag was created. |
| Mobile Bindings — Android AAR (arm64-v8a + x86_64) | [Run 48362654420](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48362654420), job `148513145560` | Completed / success. Header symbols, native/M8 contract tests, AAR build/inspection, KVM setup, Android Emulator library loading and minified Release AAR smoke, and artifact upload all passed. |
| Mobile Bindings — iOS 15 XCFramework (device + simulator) | Same run, job `148513146300` | Completed / success. Header symbols, native/M8 contract tests, iOS 15 XCFramework build/inspection, iOS Simulator ABI and client-lifecycle smoke, and artifact upload all passed. |

### Exact-run workflow artifacts

These are GitHub workflow ZIP archive digests, not extracted binary content hashes or published Release asset checksums.

**Mobile Bindings run 48362654420:**

- Android artifact `16313538937`, `beixiaoguo-core-android-aar`, 2,058,206 bytes, archive digest `sha256:7b400dff37b3bd5e96011d601541574cda0ae8c46124e6a87d57b8e08e0b78e4`, created 2026-12-09T17:36:55Z, expires 2026-12-23T17:36:54Z.
- iOS 15 artifact `16313048245`, `beixiaoguo-core-ios15-xcframework`, 35,397,671 bytes, archive digest `sha256:0497c2aa9ee42e171fcf1dfd0da00f0451eab5aeaf133eccd8f623f163456dc0`, created 2026-12-09T17:45:20Z, expires 2026-12-23T17:44:58Z.

**Release Core SDK run 48362654447:**

- Non-publishing `release-candidate-bundle` artifact `16314422360`, 36,848,059 bytes, archive digest `sha256:1b331d4baeb5a905b0474c76bfe9eb7bd5b587e2d03fbfd657be41d5aaccf464`, created 2026-12-09T17:37:40Z, expires 2027-03-09T17:31:22Z.
- `release-android-assets` artifact `16315165391`, 2,204,108 bytes, archive digest `sha256:3dc6954aee3277d997ffb2a24b020d5d1b9242aa7d42055cbf7c3697b621e030`.
- `release-ios-assets` artifact `16313633734`, 34,549,032 bytes, archive digest `sha256:0053f6acc5c74feaf788ab22dfbdccdc983aa377f27b3201232b6425b8ded28e`.
- `release-metadata` artifact `16314961323`, 93,344 bytes, archive digest `sha256:f20d9eb26896d8c366c27e1757b68f24df8554ad46ba4887f8f76db2403a9143`.

### Verification limits and independent gates

- The execution environment did not provide a local Rust/Cargo toolchain; no local Cargo, Rustfmt, Clippy, Gradle or Xcode run is claimed. The results above are GitHub Actions evidence.
- Android validation used a CI Android Emulator, not a physical Android handset. iOS validation used CI build/simulator smoke, not a physical iPhone.
- These checks do not establish live-upstream API compatibility, production credentials/signing, DRM behavior, physical-device playback, production performance/RSS, or source/fixture redistribution rights.
- **Developer CI status for exact implementation SHA `bd696f9c01813efa3f4dabf1d883d7a3057988c3`: PASS.**
- **Independent AUDITOR review of this exact SHA: PENDING.**
- **Independent REVIEWER decision: PENDING.**
- PR #11 remains Draft/open/unmerged at the time this addendum is authored. No merge, tag, public Release, public SDK asset or DONE status is authorized by this Developer evidence. After this documentation-bearing change is pushed, Rust Fast CI, Release Core SDK and Mobile Bindings CI must be re-checked on the new exact PR head before independent audit/review handoff.


### Batch 1 post-merge verification and maintainer-provided Gemini re-review — 2026-12-10

- PR #11 is merged. Candidate source SHA: `e4b0f1021446c964c90e4df3d82e1252253c297c`; verified main merge commit / immediate post-merge `main` HEAD: `2722380afd1fdf8d684fd2441e37ff97658d97a6`.
- Exact candidate Rust Fast CI [run 48368654705](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48368654705): completed/success, including the three new ordinary-catalog device-rejection recovery integration tests.
- Exact candidate Release Core SDK [run 48368654711](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48368654711): completed/success. Exact-source/parity/header/SPDX/package/SBOM checks, Android AAR, iOS 15 XCFramework, and immutable non-publishing bundle validation succeeded. Publish job was skipped as intended.
- Exact candidate Mobile Bindings [run 48368654897](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48368654897): Android and iOS jobs completed/success, including Android emulator and iOS simulator lifecycle smoke.
- Post-merge `main` push Rust Fast CI [run 48379444602](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48379444602) and Mobile Bindings CI [run 48379444669](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48379444669) both completed/success for the merged SHA `2722380afd1fdf8d684fd2441e37ff97658d97a6`.
- Maintainer-provided Gemini re-review reports that all first-batch 4 P0 and 7 P1 findings are fixed, no new P0/P1 regression was found, and locked fixture hashes for `fixtures/m1`–`fixtures/m8` remain unchanged. This is the review result relayed by the maintainer; it is not a GitHub review submission authored by this Rotator node.
- This is an append-only record for Batch 1 only. The P2 edits in the current post-M8 cleanup branch have not yet been audited or accepted by this record.
- Verification limits: Android used an emulator; iOS used a simulator. No physical handset, live-upstream service, production signing credentials or real-world DRM playback was verified. No tag or public Release was created by PR #11.


## PR #13 post-merge documentation reconciliation — 2026-12-11

This append-only entry records the maintainer-directed merge of PR #13. It does not rewrite earlier checkpoints or retroactively upgrade an audit decision.

### Identity and merge

- PR: [#13 — integrate CENC media proxy and built-in V103 signing](https://github.com/xiaobei206/beixiaoguo-core-rust/pull/13).
- Work branch: `rotator/registration-encoder-fallback-20261210`.
- Exact final PR head exercised by candidate CI: `8bd3ca641f42aefa90409bbc4ed8271641238ac5`.
- Base main before merge: `6cfb5565b407f86ff5cced82a3acd6b1740476d2`.
- Merge commit and verified post-merge main SHA: `3b885066ff9c74e07c70023a83501d57533da876`.
- GitHub reports PR #13 merged and closed. The merge was performed by explicit maintainer instruction. No separate independent AUDITOR report or independent REVIEWER decision on this exact final SHA is recorded here; do not infer one from green workflows or from the earlier audit SHA `7f86d338411cab5ef75c9daa73ba3ea733498f3d`.

### Integrated changes and tests

| Area | Current implementation / evidence | Boundaries |
|---|---|---|
| Rust V103 signer | Built-in Rust signer paths cover tested VideoTab/SingleV5/ShortRank signing cases; host signing callback is an optional override. The pinned Go oracle compares stable request/signing fields using synthetic profile/entropy inputs. | Registration/heartbeat raw gzip bytes may differ bytewise between Go and Rust; compare decoded envelope JSON and documented wire fields, not raw gzip bytes or production secrets. |
| Registration / heartbeat encoding | Built-in Rust V103 envelope encoding is default; host registration-encoding callback may override. Candidate CI ran the pinned Go registration/heartbeat differential and M8 fixture checks. | Synthetic differential evidence only, not live service acceptance or production credential validation. |
| CENC media path | `ResolvePlayback` derives content key for the selected protected stream, associates it with validated source URLs, and the opt-in loopback Range proxy opens bounded `CencMp4Index` / `CencMp4Reader` for classic and fragmented MP4 sources. Per-URL key retention is capped at 32 entries; key buffers use `Zeroizing` and are cleared on Close. Same-source index metadata is reused across Range requests. | Supported scope is ISO CENC AES-CTR `cenc` in implemented layouts (`senc` or supported paired CENC `saiz/saio`). `cbcs/cens`, `seig` overrides, constant-IV and other unsupported layouts are not claimed and must fail closed. No real service protected sample or player-level audiovisual test has been verified. |
| HTTP/FFI boundary | Opt-in proxy is loopback-only and uses a capability for the native caller; upstream access uses bounded host exchange/Range operations; HEAD is metadata-only and unsuitable HEAD responses can fall back to a one-byte GET probe. JNI/Swift APIs pass optional sign/registration callbacks consistently. | Host TLS/network policy and UI/player rendering remain host responsibilities. CI does not validate every Android vendor or physical iOS/Android device. |
| Audit remediation compatibility | Candidate includes playback-cookie/identity isolation, per-URL key retention, options naming/empty-input compatibility, content-type fallback, heartbeat recovery and error cleanup regressions covered by source tests. | Earlier Gemini review inspected a prior SHA. The current final SHA was merged at maintainer request without a new independent review submission being recorded. |

### Exact candidate CI

All three workflows completed successfully on exact candidate head `8bd3ca641f42aefa90409bbc4ed8271641238ac5`:

- Rust Fast CI [run 48727599178](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48727599178): Format, Clippy, Build, Test, pinned Go registration/heartbeat differential, M8 fixture checks, and configured dependency/license/advisory checks passed.
- Release Core SDK [run 48727599197](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48727599197): workspace and M1–M8 verification, ABI/header, SPDX/SBOM, package tooling, Android AAR, iOS 15 XCFramework and non-publishing candidate bundle validation passed. Publish job was skipped for the PR.
- Mobile Bindings CI [run 48727599198](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48727599198): Android AAR + emulator/minified Release AAR smoke and iOS 15 XCFramework + simulator ABI/client-lifecycle smoke passed.

Post-merge main Rust Fast CI [run 48729077524](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48729077524) completed successfully for the merge commit. Post-merge Mobile Bindings CI [run 48729077430](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48729077430) was still in progress when this entry was prepared; verify its final conclusion rather than inferring it from the PR-head run.

### Release and verification limits

- No tag, published GitHub Release or public SDK asset was created by PR #13.
- Source-rights / third-party license and fixture provenance remain `OWNER-ACCEPTED UNVERIFIED`; this is an owner risk disposition, not an independent legal or source-similarity audit. Per-release source SHA, tag, build and actual asset integrity checks remain mandatory.
- No service-provided protected media sample, live-upstream playback, physical-device audiovisual sync, universal DRM compatibility, or production performance/RSS result is claimed.
- PR merge does not close `AUD-M0-001` matrix freeze or the remaining rights/provenance gates. Future work must read live GitHub and the latest valid `rotator-state` checkpoint rather than treating old next-task text as authoritative.

---

## M9 — HEVC hvcC / VPS DPB metadata normalization — PR #15

- **Status:** implementation and exact-code-SHA CI passed; Draft PR awaits independent AUDITOR and REVIEWER. Not merged.
- **Compatibility references:** OpenHongguo v1.0.8 release notes (published 2026-12-07) and Lvguo Core 1.2.3 release notes describe the same HEVC compatibility requirement: determine required DPB frames from VPS and avoid lowering a 1080p stream below the level needed for its declared reference-frame capacity. The Rust implementation is independently authored from public H.265 / ISO BMFF syntax; no Lvguo source or binary was copied or linked.
- **Code/test SHA:** `2d5bad3d808486e94f37bc25b1724c1257c51f8d`.
- **PR:** [#15 — feat(media): normalize HEVC hvcC levels using VPS DPB](https://github.com/xiaobei206/beixiaoguo-core-rust/pull/15), branch `rotator/m9-hevc-dpb-normalization-20261211`.
- **Implementation:** parses VPS DPB demand and hvcC parameter-set arrays for clear `hvc1` / `hev1` and protected CENC `encv` entries whose `frma` identifies HEVC; chooses a conservative level using picture size, 60-fps picture rate, dimension and DPB capacity; synchronizes hvcC / VPS / SPS level bytes with length-preserving Range metadata patches. Missing/malformed VPS uses the documented eight-frame fallback. The existing strict CENC builder remains strict; clear-media indexing is opt-in for identified MP4. Protected media without the selected key is not rewritten. No sample payload, MP4 box size or media offset is changed.
- **Regression coverage:** 1080p six/eight-DPB selection; 720p seven-DPB selection; VPS parsing and truncated/malformed/missing VPS; RBSP emulation-prevention handling; hvcC/SPS synchronization; clear MP4 metadata Range/Seek; protected CENC Range decryption unchanged; file length and sample payload unchanged.
- **Exact candidate CI — all completed/success on the code/test SHA above:**
  - Rust Fast CI [48760641119](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760641119): Format, Clippy, workspace build/tests, pinned V103 Go registration/heartbeat parity, M8 fixture checks, dependency/license/advisory checks.
  - Release Core SDK [48760640927](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760640927): workspace + M1–M8 verification, C header / ABI, SPDX/SBOM, package/authorization tests, Android AAR, iOS 15 XCFramework and non-publishing release-bundle validation. The public publish job was skipped as expected for a PR.
  - Mobile Bindings CI [48760641009](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760641009): Android AAR + emulator/minified Release AAR smoke; iOS 15 XCFramework + simulator ABI/client lifecycle smoke.
- **Independent review:** AUDITOR and REVIEWER reports for the exact M9 code SHA have not yet been recorded. Do not merge or mark M9 DONE until those roles complete their reviews and required findings are closed/accepted.
- **Limits:** this is metadata normalization, not a new video decoder or a DRM scheme implementation. Supported CENC scheme/layout boundaries are unchanged. CI and synthetic fixtures do not prove real upstream sample playback, Huawei/other TV hardware decoding, audiovisual sync, universal codec compatibility or physical-device performance. No tag, GitHub Release or published SDK asset was created.

---

## PR #15 post-Gemini audit remediation — exact code/test SHA fe612e985aa250a9ac90e15eff1d20000e6e1ff4

This append-only addendum records the remediation batch made after the independent static audit. The three required workflows below completed successfully on the exact code/test SHA; the later commit that adds this acceptance entry is documentation-only and triggers a fresh set of checks.

### P1 closure evidence

- **P1-1 — service payload limits:** Rust C-ABI and Android JNI now use a separate 2 MiB bounded argumentsJSON limit for service operations; deviceJSON, profileJSON, and operation names keep their 64 KiB bounds. Android and iOS continue to expose the seven cross-platform services. A C-ABI regression test drives FilterForYouFeed with 5,000 persisted seen IDs and 20 feed items, MergeDanmakuPool with 2,000 combined entries, and Plan1080pPrewarm with a 16 MiB total budget while omitting max_item_bytes.
- **P1-2 — protected zero-sample MP4:** CencMp4Index records protected-track presence independently of encrypted sample count. The keyless clear-media builder rejects an index when any track is protected, and both CencMp4Reader::from_clear_index and the media proxy defensively check protected-track state. A synthetic zero-sample protected encv track test asserts that the keyless clear-index path rejects it without altering source bytes.

### P2 changes included in this batch

- **P2-1:** clear-media indexing stops the top-level metadata scan once sufficient moov and mdat metadata is available, skips encrypted-fragment indexing, and avoids BufReader's seek-triggered 64 KiB refills on the clear path. A CountingReader test exercises the complete clear-index construction against a fragmented fixture.
- **P2-2:** the public mobile operation inventory now includes media-proxy and update-validation methods that are actually exposed to Kotlin/Swift consumers; internal GetRuntimeDiagnostics is not misrepresented as a public mobile method.
- **P2-3:** omitted/null max_item_bytes is derived as min(32 MiB, max_total_bytes); explicit per-item limits above the total remain invalid.
- **P2-4:** literal-IP HTTPS URL authorities are rejected; resolved candidate addresses are filtered for non-public unicast ranges. The host still owns redirect validation and DNS-rebinding protection at connection time.
- **P2-5:** search-prefix/suggestion control characters are rejected; circuit-breaker half-open probes handle the u64::MAX edge; danmaku deduplication covers ID and text/time identity and returns dropped_limit_count; a Rust 1.85 MSRV build/test job is present; HEVC target level now derives coded width/height and DPB demand from SPS metadata as well as VPS data.

### Exact candidate CI on code/test SHA fe612e985aa250a9ac90e15eff1d20000e6e1ff4

- Rust Fast CI: [run 48907896289](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48907896289) — completed/success; Format, Clippy, Build, Test, pinned Go registration/heartbeat parity, M8 fixture checks, dependency/license/advisory checks, and the Rust 1.85 MSRV build/test job all passed.
- Release Core SDK: [run 48907896369](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48907896369) — completed/success; exact-source/parity/header/docs/SBOM checks, Android AAR, iOS 15 XCFramework and the non-publishing candidate bundle all passed. The publish job was skipped as expected for a Draft PR.
- Mobile Bindings CI: [run 48907896318](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48907896318) — completed/success; Android AAR plus emulator/minified Release smoke and iOS 15 XCFramework plus simulator ABI/lifecycle smoke passed.

### Review and verification limits

- PR #15 remains Draft/open/unmerged. Independent AUDITOR and REVIEWER decisions on this exact remediation batch are still required; passing CI does not replace them.
- These are offline/synthetic fixtures and CI device/simulator smoke, not proof of live-upstream API compatibility, real protected-media decryption, physical-device HEVC playback, or audiovisual sync.
- The repository's source-rights/third-party provenance state remains OWNER-ACCEPTED / UNVERIFIED; this addendum does not claim a legal or cross-repository similarity audit. No tag, public Release, or SDK publication was created.


---

## OpenHongguo V103 playback compatibility absorption — 2026-12-15

- **Code/test SHA:** `e84f3e88ddf82663c2f46e397596d14ffeadbdf0`; implementation commit `7f3bf628a8cea693584b978286255fcd87838fb8` and formatting-only follow-up `e84f3e88ddf82663c2f46e397596d14ffeadbdf0`.
- **Behavior covered:** accepts direct playback models and JSON-string-wrapped group/episode/model/list/row structures; normalizes optional string-or-number metadata; accepts alternate width/height fields and bounded URL arrays/object wrappers; parses string-wrapped Dynamic video/audio lists; retains the clear-video DRM rule that legacy `gear_des_key` / `check_info` alone do not imply protected media.
- **Spade/Base64 coverage carried forward:** OpenHongguo-compatible standard Base64 CR/LF handling and unpadded standard Base64 for wrapped Spade material; malformed padded inputs are not silently repaired. Clear video_tab regression and the reference Spade vector remain covered.
- **Regression tests:** `v103_upstream_shape_compatibility_tests::accepts_direct_model_encoded_collections_string_rows_and_flexible_metadata`, `accepts_encoded_dynamic_video_audio_collections_and_url_wrappers`, `accepts_string_wrapped_group_and_episode_entries`; plus existing clear-video and unpadded-Spade tests.
- **Exact-SHA Rust Fast CI:** [run 49565229542](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/49565229542), completed/success on code/test SHA `e84f3e88ddf82663c2f46e397596d14ffeadbdf0`. Rust 1.85 MSRV build/tests and the primary Format/Clippy/Build/Test/dependency/license/parity pipeline passed.
- **Limitations and follow-up:** the Rust mobile-bindings workflow filters do not include `crates/core-playback/**`; mobile AAR/XCFramework must be run against a commit that triggers `mobile-bindings-ci.yml` before claiming current-artifact validation. These are synthetic parser tests, not live Episode 31 or physical-device playback evidence. No tag, GitHub Release, or SDK publication is claimed by this record.
