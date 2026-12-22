# ROTATOR_AUTOMATION_POLICY — 批量开发、单活动里程碑分支与独立验收

状态：维护者授权的永久执行政策。适用于 M0–M8、后续修复和 Release。旧交接记录只保留历史事实，不构成当前门禁。

本文件是分支策略、批量提交、CI、失败恢复、角色交接和发布闭环的唯一规则来源。AGENTS.md、ROTATOR_PROMPT.md、GPT_HANDOFF_PROMPT.md、ROADMAP.md 和 rotator-state 只引用本文件或记录实时事实，不得复制出冲突阈值。

## 1. 唯一真源与分支职责

1. 优先级：维护者当前明确指令 > 本政策 > AGENTS.md > ROADMAP.md > 已批准 ADR > rotator-state 当前工作状态。里程碑技术范围仍以 ROADMAP 为准。
2. **常驻分支只保留两个**：
   - `main`：已接受的代码、测试、项目规范和文档。
   - `rotator-state`：`docs/ROTATOR_STATE.md`、独立审计/Reviewer 报告、失败证据与交接。
3. **最多一个活动里程碑开发分支**：`rotator/mN-short-name`。这个上限约束的是尚未完成的里程碑工作，不是 GitHub 上远端 ref 的总数。角色报告写入 `rotator-state`，不得为内部切片、单个修复、Auditor 或 Reviewer 创建分支。已完成并核验合并的分支即使 ref 仍存在，也转为历史分支，不计入活动分支。
4. 一个 Milestone 对应一个开发分支和一个 PR。后续 Milestone 在上一个 PR 已合并、`main` 的合并结果已核验并且状态已更新后，从最新 `main` 创建新分支；不得提前并行开发依赖尚未验收的阶段。**不得把删除上一阶段的远端分支作为启动下一阶段的条件。**
5. 新 Milestone 先在唯一活动分支完成开发与本地预检，再创建一个 Draft PR 触发候选 CI。不得为每个小切片创建 PR。当前活动分支、PR 编号、候选 SHA 和 work item 必须从最新 `ROTATOR_STATE` 与 GitHub 实时状态动态读取；通用政策和提示词不得硬编码 M4/M5/M6 等过期阶段或 PR 编号。维护者明确要求续用既有 PR 时，沿用该 PR，不关闭重建或另开替代 PR。
6. 分支清理是可选的维护工作：删除前应先 `compare`，确认没有唯一未合并改动、未解决 PR 或需保留证据；不得仅凭分支名或久未更新就删除。若删除工具不可用、权限不足或 API 拒绝删除，记录 `CLEANUP_DEFERRED`、真实错误和核查证据，然后继续所有不依赖删除的工作。**不能因为旧的已合并分支 ref 留存而阻断新 Milestone。**不得丢弃尚未处置的独有改动。
7. 禁止强推和改写历史。已实际启用的分支保护不得绕过；维护者可通过明确指令和 main 上的治理风险记录，接受 main 未配置分支保护的风险。该接受不等于 GitHub 已启用保护，也不免除 PR/CI、精确 SHA 和逐版本发布授权。写入前核对远端 HEAD；提交后重新读取并验证分支和精确 SHA。

## 2. 一个里程碑一个完整交付包

1. 一个 Milestone 是一个开发工作项。M4A–M4E 等子切片只是内部 checklist，不是独立 session、work item、远端提交、分支或 PR。
2. DEVELOPER 开始先读取当前状态、最新 main、当前开发分支、ROADMAP、PARITY_MATRIX、PARITY_ACCEPTANCE 和相关 Go 基线；列出所有适用 KEEP、差距、测试、依赖和文件边界。
3. 先做完整设计，再按模块在本地实施。优先一次性添加失败测试/Fixture、实现、错误边界、诊断和 verifier；不得边写一行就提交或把纯格式修复当作交付进度。
4. 一个候选提交必须尽可能包含该 Milestone 全部代码、测试、合成 Fixture、verifier 和对应验收证据。GitHub API 写文件时优先用 blob + tree + 单个 commit 原子提交多个文件，避免逐文件 Contents API 产生多个提交。
5. 提交前完成一次完整预检：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo build --workspace --all-targets --locked`、`cargo test --workspace --all-targets --locked`、所有适用 `parity-cli verify-mN` 和依赖/许可证检查。可用环境缺少 Rust 工具链时如实说明，不得声称本地通过；尽量先完成静态检查和代码复核。
6. 完整候选准备好后再推送/更新 PR，一次触发精确候选 SHA CI。CI 是最终机器证据，不是开发过程中的即时格式化工具。
7. 当前 PR 已打开时，任何 push/synchronize 都可能触发 CI；因此必须先在本地/工作区积累完整改动，再批量提交一次。不要为了追求“一个 PR”而制造没有实际必要的远端中间提交。
8. 失败时先收集该 Run 的全部失败 job/step/log，按根因聚类，再一次性修复同一候选中所有已知问题。不要针对一次失败拆成多个格式、Clippy、测试小提交。修复后新 SHA 必须重新通过精确 SHA CI。
9. 如果本地工具不可用、CI 是唯一验证环境，先静态审查完整 diff，再提交一个完整候选；CI 失败后合并修复再提交。不得假装执行本地命令。

## 3. 失败记录与自动换路

1. `root_attempt_count`、`strategy_switch_count`、`infra_failure_count` 和 `failure_group_id` 是历史记录，永不清零、伪造或通过拆 work item 规避。
2. 只有 Runner、GitHub API、网络或服务不可用等可证明的基础设施问题增加 `infra_failure_count`；编译、格式、Clippy、测试、架构和兼容性缺陷计入工程失败。
3. 同一根因连续失败两次，必须先停止表面修补，检查是否是设计、工具链、生成步骤或验证顺序的系统问题，并采用实质不同方案后再继续。仅重排代码、改变量名或再次运行相同命令不算换路。
4. 一个 Milestone 的候选 CI 出现三次失败（无论根因是否相同），必须重新检查开发粒度、预检质量、测试组织和工具链；记录 RCA 和修订方案，然后继续，不得熔断、不要求维护者手工解锁。
5. 过去的“每 50 次失败强制深度重规划”不再作为等待阈值。历史失败计数说明需要立即采用批量工作模式；以后由连续相同根因、单阶段失败密度或架构证据触发重规划，而不是等计数器到下一个整数门槛。旧字段 `last_deep_replan_at_root_attempt_count` 可保留作历史兼容，不作为执行阻塞条件。
6. 普通技术失败永远不能进入 NEEDS_HUMAN。只有证据确认且不存在自动恢复路径的外部 GitHub 凭证失效、必要仓库权限缺失或 API 明确拒绝写入，才可阻断受影响操作；必须记录真实错误和已尝试恢复路径。可安全进行的独立任务继续推进。

## 4. CI 与精确 SHA

1. 代码候选 CI 必须绑定 PR 当前精确 head SHA；不能用父提交、近似提交或旧绿色 Run 代替。核验 workflow、job、step、状态、结论和 head_sha。
2. 必需步骤至少包括 unsafe/panic policy、Format、Clippy、Build、Test、依赖 license/advisory；另需当前 Milestone verifier 和适用平台 CI。
3. CI 绿只证明对应自动化检查，不等于 Go KEEP 全覆盖、独立审计、真实线上或真机通过。
4. docs-only 提交受 `paths-ignore` 影响时，不要添加空提交或无意义代码触发 CI。明确记录文档 SHA 和已有代码 CI SHA 分别对应什么；除非有适用的文档 workflow，不要求为纯文档重跑 Rust CI。
5. 当前 PR 候选通过后，进入独立 AUDITOR；若审计修复改动了代码/测试/依赖，必须对修复后的新 SHA 重新跑 CI 和审计。

## 5. 角色接力 — 每个里程碑只做必要交接

1. 仍保持三个独立角色，禁止自审，但不把内部模块切片拆成多轮：
   - **DEVELOPER**：一次完成该 Milestone 的设计、实现、测试、预检、批量提交和候选 CI；将完整证据交 AUDITOR。
   - **AUDITOR**：一次审查精确 SHA 的完整 diff、所有 KEEP、测试、Fixture、来源、并发、安全、资源和 ABI；报告 P0/P1/P2、路径/证据/影响/修复标准。
   - **REVIEWER**：独立核对远端 HEAD、PR diff、报告、精确 SHA CI 和 PARITY_ACCEPTANCE，作出 MERGE 或 RETURN 决定。通过后合并并创建下一 Milestone 工作项。
2. 审计发现 P0/P1 时，将所有已知发现整理成一个 remediation batch；DEVELOPER 一次修复、预检、提交并重新跑 CI，再由 AUDITOR 对新 SHA 复审。避免一条 finding 一轮交接。
3. P2 可由 REVIEWER 明确接受为带 owner、目标 Milestone 和验证条件的 follow-up；不得隐瞒或把 P2 写成已修复。
4. 角色状态、审计报告和交接只在角色转换、候选 SHA 改变、关键阻断或里程碑结果时更新。普通编辑过程不必每个小动作都写一条状态提交。
5. 每次角色结束前持久化 code_sha、patch_sha、audit_sha、reviewed_sha、CI run/head_sha、未完成项和下一角色；写入后重新读取远端核验。

## 6. 质量底线与 Release

- 不得删除、跳过、屏蔽测试，不得降低断言，不得修改 KEEP 来迁就实现。
- 不得用 TODO、空壳、mock 成功、硬编码 PASS、缺失 verifier 或未经验证的真实凭证冒充完成。
- 不得伪造 commit、CI、审计、验收、Tag、Release 或 SHA-256。
- MIT-only 的 cargo-deny 自动策略、来源记录、clean-room 边界、Fixture 脱敏、Go 兼容、安全、FFI、有限内存、取消回收和跨端构建要求持续有效。维护者可以明确记录 `OWNER_ACCEPTED_UNVERIFIED` 风险接受，将四项 rights/license gates 关闭；不得据此声称独立审计已通过或第三方许可证已核实。
- main 分支保护不是无条件的 Release 门禁。维护者可以明确接受未配置 main branch protection 的治理风险，并通过 main 上的 `docs/RELEASE_GOVERNANCE_DISPOSITION.md` 记录该决定。该文件必须被发布验证器读取、校验并绑定进授权 provenance；关闭 RGL-037 只能表示 `OWNER-ACCEPTED UNVERIFIED`，不得声称 main 已受保护。该豁免不放宽 PR/CI、精确源码 SHA、逐版本 Tag/权利授权、不可变构建产物、Artifact digest 和最终资产 SHA-256 要求。
- M8 通过后进入 RELEASE_CANDIDATE；四项来源/许可证门禁可由维护者以 `CLOSED / OWNER-ACCEPTED UNVERIFIED` 关闭。具体公开发布仍需针对准确 source SHA、tag、build run、immutable artifact 和资产 SHA-256 的维护者确认，并保留已有自动化测试及 cargo-deny 检查。RELEASE_IN_FLIGHT 期间不得写 DONE。最终核验 published Release、Tag SHA、AAR、XCFramework、C 头文件、SDK 文档、SBOM 和每件资产 SHA-256，全部一致才标记 DONE。
- 若维护者尚未接受风险，或具体版本未获准确 SHA/tag 发布确认，才进入相应的发布阻断状态；继续允许的开发和验证不得被一并停掉。

### Maintainer disposition for the four rights/license gates

A direct maintainer instruction may close source-rights, fixture-provenance, resolved build/tool license, and NOTICE/attribution gates as `CLOSED / OWNER-ACCEPTED UNVERIFIED`. Such closure records accepted project risk only; never relabel it as an independent audit, license verification, or proof of third-party rights. Keep inventory outputs honest, retain configured cargo-deny and package-integrity CI, and bind every actual release approval to its exact source SHA, tag, build run, immutable artifact digest and asset hashes. These four gates must not be silently reopened solely to demand the independent-review process the owner explicitly declined.

## 7. 状态兼容与会话边界

旧六次熔断、授权等待、策略切换上限和固定 50 次深度重规划只作为历史信息保留。当前执行必须按本政策解释；不得把旧交接文字当作门禁。状态中兼容保留的字段不得重置或伪造。

Rotator 是按调用执行的工作节点，不是常驻守护进程。会话结束时写好下一角色和 `CORE_NEXT_SESSION_TRIGGER_8246`，但不得宣称已经在后台启动了下一会话或保证未来自动运行。若外部调度器触发下一轮，按状态继续；未触发时如实说明待下一次调用。


## 8. 分支生命周期与不可删除恢复（强制）

1. GitHub 分支清单是远端 ref 清单，不等同于活动工作清单。活动分支数量只统计当前状态明确指定且尚未完成的 Milestone 开发分支；`main`、`rotator-state` 是两个常驻分支，已合并且完成核验的历史分支不计入活动分支上限。
2. 当前 Milestone 完成的判据是：对应 PR 已合并、合并结果和最新 `main` HEAD 已核验、验收/角色/下一项状态已持久化。完成后立即把该开发分支标记为 `RETIRED_MERGED`，无论远端 ref 是否仍存在。
3. 创建下一 Milestone 的必要条件是上一 Milestone 已通过规定的独立审计与 Reviewer 决策、PR 已合并、`main` 新 HEAD 已核验、没有其他未解决的活动 Milestone PR，也没有未处置的独有改动。**旧分支删除成功不是必要条件，也不是验收证据。**
4. 分支删除只作清理：先比较 base/head、核验 PR 状态及独有提交，再尝试使用明确支持的安全删除能力。工具没有删除接口时，不得伪称尝试过删除；API 拒绝时记录实际错误。两种情况均应记作 `CLEANUP_DEFERRED`，并继续其他安全工作，不得进入 `NEEDS_HUMAN`，不得要求维护者手动删分支来解锁下一阶段。
5. 对仍有开放 PR 或未处置独有改动的旧分支，先解决工作归属：合并、继续原 work item，或由状态明确记录经授权的废弃/保留决定。不得用删除分支绕过审计，也不得因不想删除而遗失改动。只有未解决的工作本身可以阻止推进；纯粹无法删除 ref 不可以。
6. 创建新 Milestone 时必须从刚核验的最新 `main` SHA 创建一个活动分支，并重新核对新分支 HEAD。禁止 force-update、重指向旧分支或用移动 ref 伪装删除。
7. `ROTATOR_STATE.md` 是追加式历史账本，旧 checkpoint 中的 `BLOCKED_UNTIL_*_REF_DELETION`、旧角色、旧 PR/branch/SHA 仅是历史记录，不会自动成为当前门禁。每轮先核验 GitHub 实时状态，再由最新有效 checkpoint 确定角色；若历史状态与实时事实冲突，追加纠正 checkpoint 并记录被替代的旧门禁，不要照抄旧 `next_task` 把已结束的阶段重新锁住。

