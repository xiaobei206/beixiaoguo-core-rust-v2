# AGENTS.md — beixiaoguo-core-rust 工程约束

本文件定义仓库工程边界。Rotator 的执行、分支、批量提交、CI、失败恢复与交接规则统一以 `docs/ROTATOR_AUTOMATION_POLICY.md` 为唯一真源；里程碑范围以 `docs/ROADMAP.md` 为准，实时任务以 `rotator-state/docs/ROTATOR_STATE.md` 为准。维护者在对话中的明确指令优先。

## 1. 项目定位
- 仓库：`xiaobei206/beixiaoguo-core-rust`，默认分支 `main`。
- 交付平台无关 Rust Core：本地 HTTP RPC、C-ABI、JNI、iOS 15.0 XCFramework、Android AAR 及 SDK 文档。
- 不实现 Android/iOS UI、播放器渲染、客户端倍速控制或 App 生命周期。
- Go Core `xiaobei206/beixiaoguo-core` 是业务兼容基线。不得以其他项目或个人假设覆盖 Go Core 已验证的行为。

## 2. 许可证与来源
- 本仓库及 Cargo 包保持 MIT-only；不得改为双许可证或其他许可证。
- MIT 不代表获得 Go Core、OpenHongguo、第三方代码、素材或测试数据的再许可权。默认独立实现；逐项记录来源、许可证、归属及权利依据。
- 禁止引入 GPL/AGPL 或与 MIT 分发目标不兼容的依赖，除非维护者明确书面授权并在发布前重新审查。
- M0–M8 可以继续推进；公开 Release 前必须通过来源权利、依赖许可证、NOTICE/归属和再许可审查。未通过时只阻止发布，不得伪称技术工作已完成或因此停止无关安全工作。
- lvguo-core（GPL-3.0）仅限 M0 已记录的抽象技术参考。M1–M8 不得读取、拉取、复制或逐行转写其源码。

## 3. 兼容与测试
- Go KEEP 的字段名、类型、大小写、null/省略/空字符串、分页、错误分类、身份生命周期、播放路线和密钥语义不得删除、降级或绕过。
- 开发先建立可失败的合成 Fixture / Fake Transport 测试，再实现对应行为；禁止硬编码 PASS、空壳返回、mock 成功冒充真实能力。
- 真实 Cookie、Token、设备凭证、个人资料、私有签名密钥及真实 DRM KeyMaterial 不得入库。只使用脱敏或合成数据。
- 明确区分 Observed、Hypothesis、Tested、Live-upstream-verified、Physical-device-verified。CI 通过不等于真实线上或真机通过。

## 4. Rust、安全与资源边界
- Workspace lint 保持 `unsafe_code = "deny"`；Clippy 至少拒绝 unwrap/expect/panic/todo/unimplemented 并使用 `-D warnings`。
- Release profile 必须使用 `panic = "unwind"`。unsafe 仅允许在最小 FFI 边界局部注明理由并证明指针、长度、别名、生命周期、线程安全及所有权不变量。
- C ABI/JNI 入口校验指针、长度、UTF-8、句柄状态与线程/重入限制；panic 不得穿越 ABI；损坏句柄须 poisoned。
- 跨 FFI 返回的堆字符串统一由 `bxg_free_string` 释放，不混用分配器。
- MP4/CENC/Range 必须分块、有界缓冲、支持正确 Seek；禁止整集读入单个 Vec 或将明文/密文媒体落盘。
- Tokio、预加载、缓存、请求数、响应体、CPU/阻塞池、并发和内存都必须有限且可取消。
- 热更新 Core 只负责版本、ABI、Manifest、长度、SHA-256、平台校验和状态；动态库安全切换、探活、attempt 标记和崩溃回退由宿主负责。

## 5. 写入范围与角色
- DEVELOPER 只修改当前 ROTATOR_STATE 授权的 crate/path 和共享白名单；一次交付完整里程碑候选，不自审。
- AUDITOR 独立审查精确候选 SHA、差异、全部 KEEP、测试、来源和安全；不修改生产代码或测试。
- REVIEWER 独立核对 HEAD、审计报告、精确 SHA CI 和验收证据，决定合并或退回。
- 不得通过删除测试、放宽断言、跳过 verifier、修改 KEEP 标记或缩小测试范围制造绿色。
- 失败计数、分支和提交节奏以自动化政策为准，不得重置历史计数或通过拆分任务逃避记录。

## 6. Release
M8 通过不等于 DONE。必须完成独立 Release 审查、MIT 来源权利门禁、Tag/Release 工作流、AAR、XCFramework、C 头文件、SDK 文档、SBOM 和每项资产 SHA-256 核验。Release Notes 必须明确区分自动化测试、合成测试、线上验证和真机验收。
