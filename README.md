# beixiaoguo-core-rust

独立跨端 Rust 核心引擎。业务兼容基线为 xiaobei206/beixiaoguo-core（Go）；Rust 异步、流式媒体、C-ABI/JNI 与更新能力参考规格仅在 M0 通过 clean-room 抽象形成。新 Android/iOS 客户端在独立仓库开发，本仓库不含客户端 UI。

## 当前集成快照（2026-12-11）

PR #13 已合并到 `main`，合并提交为 [`3b885066ff9c74e07c70023a83501d57533da876`](https://github.com/xiaobei206/beixiaoguo-core-rust/commit/3b885066ff9c74e07c70023a83501d57533da876)。该批次将内置 Rust V103 签名/注册与心跳 envelope 编码、受保护 MP4 的 CENC 解密代理接入现有 Core/FFI 路径。

- **受保护媒体**：支持 classic MP4 与 fragmented MP4 的 ISO CENC AES-CTR `cenc` 已实现布局；通过可选 loopback Range 代理流式读取，不将媒体写入磁盘。URL 绑定的 AES-128 key 使用最多 128 项的有界、zeroizing 缓存。
- **限制**：`cbcs/cens`、`seig` sample-group overrides、constant-IV 等未支持布局不宣称兼容，必须 fail closed。CI 合成样本通过不等于真实服务媒体播放、音画同步、性能或真机验证。
- **签名与编码**：默认使用内置 Rust V103 backend；宿主 callback 仍可按契约覆盖。注册/心跳对账比较解压后的 envelope JSON 和选定 wire 字段，不宣称 gzip 原始字节流完全相同。
- 当前不代表公开发布。精确 SHA、CI、支持边界与未验证项见 [兼容验收账本](docs/PARITY_ACCEPTANCE.md)。本次合并未创建 Tag 或 GitHub Release。

## 目标交付

- Android：JNI 动态库与 AAR，目标 ABI 按设备支持矩阵确定。
- iOS：C-ABI、Swift 轻量封装与 iOS 15.0+ XCFramework。
- 其他宿主/调试：本地 HTTP RPC 与稳定 JSON 契约。
- Core：设备/签名/目录/搜索/播放协调/DRM 数据/MP4-CENC Range 解密/有界运行时/热更新校验元数据。

## Workspace 组件（M0 后由 Rotator 按阶段创建）

| 组件 | 职责 | 解锁 |
|---|---|---|
| core-model | DTO、公共配置、错误分类与序列化 | M1 |
| parity-cli | Golden Fixture 离线对账工具 | M1 起逐阶段扩展 |
| core-protocol | Transport、设备、签名及业务 API | M2–M3 |
| core-playback | 播放路线、Dynamic/DASH、身份与 DRM | M4 |
| core-media | MP4、CENC AES-CTR、Byte Range 流式解密 | M5 |
| core-runtime | Facade、生命周期、有界并发/缓存/预加载 | M6 |
| rpc-http | 本地 HTTP RPC 与 Range 代理 | M6 |
| core-ffi | C-ABI、JNI 导出与版本/更新接口 | M7 |
| bindings/ | iOS/Android SDK 与构建脚本，不含 UI | M7 |

## 自动化开发

三角色 Rotator（DEVELOPER → AUDITOR → REVIEWER）按 M0–M8 串行推进，状态保存在独立 rotator-state 分支。最终状态为 RELEASE_CANDIDATE → RELEASE_IN_FLIGHT → DONE；只有 GitHub Release 与全部交付物校验真实通过后才是 DONE。

## 关键文档

- 工程规则：[AGENTS.md](AGENTS.md)
- 项目章程：[docs/PROJECT_CHARTER.md](docs/PROJECT_CHARTER.md)
- 架构：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 唯一路线图：[docs/ROADMAP.md](docs/ROADMAP.md)
- Go 业务矩阵：[docs/PARITY_MATRIX.md](docs/PARITY_MATRIX.md)
- 兼容验收账本：[docs/PARITY_ACCEPTANCE.md](docs/PARITY_ACCEPTANCE.md)
- Clean-room 技术参考：[docs/TECH_REFERENCE.md](docs/TECH_REFERENCE.md)
- 三角色规程：[docs/ROTATOR_PROMPT.md](docs/ROTATOR_PROMPT.md)
- 简短接力词：[docs/GPT_HANDOFF_PROMPT.md](docs/GPT_HANDOFF_PROMPT.md)

## 许可证

本仓库采用且仅采用 [MIT License](LICENSE)。MIT 不代表第三方代码自动获得再许可权；来源与依赖许可审计是正式 Release 的独立门禁。
