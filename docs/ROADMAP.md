# ROADMAP — M0–M9 唯一里程碑基准

本文件是 M0–M9 编号、目标、允许 Crate 和退出标准的唯一真源。ROTATOR_STATE 引用本表，不得重编号、跳级或降低 KEEP。

## 共享写入白名单
当前阶段确有必要时，可受控修改 `Cargo.toml`（只添加本阶段 crate/member/依赖）、`Cargo.lock` 和 `docs/PARITY_ACCEPTANCE.md`。其余代码严格受当前状态文件的 `allowed_crates` / `allowed_paths` 约束。治理文档的维护者授权变更不构成业务代码越界。

## M0–M9 总控表

| 阶段 | 允许范围 | 工作内容 | 退出验收 |
|---|---|---|---|
| M0 | 全仓初始化 | 固定 Go Core 精确源码/测试 SHA；建立 API/状态机盘点、PARITY_MATRIX、脱敏规则、Cargo Workspace、deny、Rotator 与 CI；记录 lvguo-core 的抽象 TECH_REFERENCE | 真实导出 API/关键状态机覆盖；clean-room 文本审查；Rust CI 首绿；不声称业务迁移完成 |
| M1 | core-model, parity-cli | DTO、配置、稳定错误码、序列化和空值语义 | Golden JSON 对 null/省略/空字符串/缺省/错误模型逐项对账 |
| M2 | core-protocol, parity-cli | HTTP Transport、预算、设备画像/注册/激活/恢复、签名族和请求契约 | 合成签名向量、Fake Transport、生命周期/取消/拒绝恢复测试全绿 |
| M3 | core-protocol, parity-cli | 目录、搜索、联想、详情、分季、人物、推荐、榜单、筛选及 Go KEEP API | 每个 KEEP 映射、脱敏 Golden、分页、错误边界和 Fake Server 对账 |
| M4 | core-playback, parity-cli | 播放路线、Dynamic/DASH、播放身份、DRM/KeyMaterial、V103 适配和诊断 | 路线顺序、请求预算、终止错误/降级、身份并发、密钥隔离/生命周期、端到端 parity 全绿 |
| M5 | core-media, parity-cli | MP4 Box、CENC AES-CTR、分块解密、任意 Byte Range/随机 Seek | 合成加密样本字节级对账；非零 offset/块边界；有界峰值内存、零媒体落盘 |
| M6 | core-runtime, rpc-http, parity-cli | 统一 Facade、生命周期、有界并发/取消、缓存/预加载、本地 HTTP RPC、Range 206 | 生命周期、并发断连、取消、资源回收和并发 Range 集成测试 |
| M7 | core-ffi, bindings/, parity-cli | C-ABI、cbindgen、JNI、Swift/Kotlin SDK、版本/更新 Manifest 与校验、AAR/XCFramework | ABI/符号/所有权/panic 边界测试；Android AAR 与 iOS 15.0 XCFramework 构建和冒烟 |
| M8 | 全仓受控审计 | 安全、并发、性能、依赖/license、来源权利、API/ABI、文档和 Release Candidate | P0/P1 关闭、KEEP 全覆盖、Fast/Mobile CI 精确 SHA 全绿、Release 预检通过，进入 RELEASE_CANDIDATE |
| M9 | core-media, core-ffi | 吸收公开 HEVC/hvcC 兼容改进：解析 VPS DPB 需求，按 picture size/rate/DPB 修正过度声明的 level；清晰 MP4 与 CENC Range reader 共用等长 metadata patch | 合成 VPS/SPS、1080p 6/8 DPB、720p 7 DPB、RBSP 防竞争字节、clear/CENC MP4 Range 与 Seek 对账；不改样本/box 长度；Unsupported DRM 继续 fail closed |

## 合并后状态说明（2026-12-11）

PR #13 已按维护者指令合并，main 合并 SHA 为 `3b885066ff9c74e07c70023a83501d57533da876`。该批次纳入内置 V103 signer/registration encoder 与 CENC MP4 Range proxy 集成；具体代码、CI 和能力边界见 [PARITY_ACCEPTANCE.md](PARITY_ACCEPTANCE.md) 的 PR #13 追加记录。

这不改变 M0–M8 的范围定义，也不自动代表最新 SHA 已有独立 Reviewer 审批。真实受保护服务样本、目标设备音画播放、来源权利/许可证与发布资产核验仍须按 Release 状态机单独处理。本次没有 Tag、公开 Release 或 DONE 声明。

## M9 — HEVC metadata compatibility upgrade（进行中）

- 目标：对齐 OpenHongguo v1.0.8 的 HEVC `hvcC` level 修正要求，并吸收 lvguo-core 1.2.3 关于真实 VPS DPB 帧数与流式参数集一致性的公开行为改进；Rust 实现必须独立编写，不复制 GPL 实现。
- 范围：`core-media` 与可选 loopback MP4 Range proxy；修正只落在 `hvcC`、VPS、SPS 的等长元数据字节，绝不改动样本载荷、box 大小或偏移。
- 兼容：严格 CENC `build()` 保持原样；新增 clear-media metadata path 仅供已识别 MP4 使用。无 key 的受保护媒体不得当作 clear media 改写；解析失败则普通媒体回退原始 Range，带 key 的受保护媒体仍按既有 fail-closed 行为处理。
- 验收：在 M9 精确候选 SHA 上完成 Rust Fast、Release Core SDK、Mobile Bindings CI；AUDITOR / REVIEWER 分别审查该 SHA。CI 与合成 fixtures 不等于真实服务 HEVC 样本或真机硬解验收。
- **M9 candidate evidence:** Draft PR #15 code/test SHA `2d5bad3d808486e94f37bc25b1724c1257c51f8d`; Rust Fast [48760641119](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760641119), Release Core SDK [48760640927](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760640927), and Mobile Bindings [48760641009](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/48760641009) all completed/success. Independent AUDITOR/REVIEWER remains pending; see [PARITY_ACCEPTANCE.md](PARITY_ACCEPTANCE.md).

## 里程碑内部工作切片规则

1. M4A–M4E 是 M4 的内部验收分解，不是五个独立 work item、分支、PR 或会话接力。DEVELOPER 应在一个 M4 工作项内完成所有适用切片，再提交一个完整候选；只有发现真实独立阻塞或授权路径变更时，才可拆成新的 work item，并保留原 failure_group_id。
2. 其他 Milestone 同样采用“一个 Milestone、一个工作分支、一个候选 PR、一个完整验收包”。开发者可在本地按模块分步实现，但不得把每个模块都变成远端小提交/小 PR。
3. M4 内部范围：
   - **M4A**：播放/流候选模型、设备能力选流、Dynamic/DASH 响应解析、每条受保护流独立 KeyMaterial、派生和诊断脱敏。
   - **M4B**：播放身份与持久化设备画像隔离；TTL、generation、single-flight、失效/关闭、迟到结果防发布；调用者取消与共享刷新取消分别验证。
   - **M4C**：通用路线顺序、每路线尝试上限、单一不可重置请求预算、响应体上限、错误分类、降级条件和诊断；认证/限流/服务端/超时/取消等终止性错误不得静默降级。
   - **M4D**：V103 VideoTab、SingleV5、DynamicV5、MultiV5、NoSceneMultiV5、Legacy 请求方法、路径、Query、Gzip body、headers、origin failover 和 fallback URL；必须验证与 M2 签名器/Transport 的真实接线，无可验证签名后端时 Legacy 禁用。
   - **M4E**：脱敏 Golden/Fake Transport 覆盖真实 adapter → resolver → parser → selection → diagnostics；执行 `parity-cli verify-m4`、全 KEEP 对账和精确候选 SHA CI。
4. M4A–M4E 是稳定的验收分解，不是当前工作指针。是否完成须看 `PARITY_ACCEPTANCE.md` 中带精确 SHA、CI 与角色结论的记录；历史账本中的“当前 M4 候选”只描述当时的状态，不能作为今天的 next task。

## 统一退出条件

1. 交付的代码、测试和 Fixture 绑定唯一精确 `code_sha`；适用 CI 必须在该 SHA 上 completed/success。
2. `parity-cli verify-mN` 和必要的前序 verifier 全部通过；PARITY_ACCEPTANCE 追加源 SHA、矩阵 ID、命令/Fixture、CI、AUDITOR、REVIEWER 和限制。
3. AUDITOR 审同一精确 SHA，报告 P0/P1/P2、路径/证据/影响/修复标准；REVIEWER 独立确认。
4. P0/P1 必须关闭。P2 可由 REVIEWER 明确接受为有 owner、截止 Milestone 和验证条件的后续门禁；不得默默忽略。
5. 不得把 CI 绿描述为真实线上/真机验证。当前 Milestone 通过后，REVIEWER 才更新状态并推进下一阶段。

## Release 状态机

M8 通过 → RELEASE_CANDIDATE → 来源权利/依赖许可门禁通过 → 精确 code_sha Tag → release.yml completed/success → 核验 published Release、AAR、XCFramework、C 头文件、SDK 文档、SBOM 和每件资产 SHA-256 → DONE。任何环节失败都不得提前标记 DONE。
