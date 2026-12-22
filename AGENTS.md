# AGENTS.md — beixiaoguo-core-rust-v2

本文件定义本仓库的工程、安全与兼容性底线。维护者明确指令优先；任何任务都不得绕过下列安全不变量或以删测试的方式制造绿色 CI。

## 1. 项目定位

- 仓库：`xiaobei206/beixiaoguo-core-rust-v2`，默认分支 `main`。
- 交付平台无关 Rust Core，以及 Android AAR、iOS 15.0+ XCFramework、C ABI/JNI、SDK 与本地 HTTP RPC。
- 不实现 Android/iOS 客户端 UI 或播放器渲染层。
- Go Core `xiaobei206/beixiaoguo-core` 是现有业务兼容行为的重要参照；遇到差异应以可验证的契约和 fixture 为依据，不得靠假设改变已有客户端行为。

## 2. License 与依赖

- 本仓库按 **GPL-3.0-only** 分发，根目录 `LICENSE` 为许可证全文。
- 新增或更新依赖时同步审查许可证与来源，并保持 `deny.toml` 与实际依赖相符；不得为通过 CI 而跳过依赖审计。
- 保留适用的第三方版权、许可证声明和归属信息。

## 3. ABI v2 与跨端兼容

- 默认要求 ABI v2 向后兼容。修改 C 导出符号、参数布局、返回值、错误分类、句柄生命周期、线程/重入和取消语义之前，必须识别 Android 与 iOS 调用方并补齐回归测试。
- 关键接口文件：
  - `bindings/include/beixiaoguo_core.h`
  - `bindings/android/beixiaoguo-core/src/main/java/com/beixiaoguo/core/BeixiaoguoClient.kt`
  - `bindings/ios/Sources/BeixiaoguoCore/Client.swift`
- JSON 字段、大小写、缺省/null/空字符串、分页、身份生命周期、播放路线与签名语义应由契约测试保护。
- 不得硬编码 PASS、以空壳返回替代实现，或用 mock 成功冒充真实能力。

## 4. Rust、安全与资源边界

- 保持 workspace `unsafe_code = "deny"`，Clippy 拒绝 `unwrap`、`expect`、`panic`、`todo` 与 `unimplemented`，并使用 `-D warnings`。
- Release profile 必须保持 `panic = "unwind"`；panic 不得穿越 C ABI/JNI 边界。
- FFI 入口校验指针、长度、UTF-8、句柄状态、线程安全、重入与所有权；跨 FFI 返回的字符串统一由约定的释放函数释放。
- MP4/CENC/Range 必须有界分块并支持正确的 Seek/取消；禁止将整集媒体读入单一无界缓冲，禁止将明文/密文媒体或密钥写入磁盘。
- 不得在日志、崩溃信息、诊断 JSON 或错误文本中输出明文 DRM Key、Cookie、Token、签名密钥或其他敏感凭据。
- 网络响应体、请求数、并发、缓存、预加载、CPU/阻塞任务与内存占用均应有上限并支持取消。
- 对未支持的加密格式或边界条件必须 fail closed，不得静默返回明文或伪造成功。

## 5. 测试与 CI

- Rust 改动至少运行相关单测；跨端、FFI、媒体或依赖改动还应运行相关集成测试、fixture 校验与 Mobile Bindings CI。
- 常规门禁包括 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --all-targets --locked` 和 `bash bindings/scripts/verify-headers.sh`。
- 保留 `fixtures/` 的既有语义。除非需求明确要求变更契约，不得删除样本、降低断言或缩小测试范围来规避失败。
- 报告中必须区分自动化/合成测试、真实上游验证与实体设备验证；CI 通过不代表真实流媒体播放或真机验证通过。

## 6. Release

- 以 `v*` Tag 触发自动 Release 构建，产物包括 Android AAR、iOS XCFramework 压缩包、C 头文件、GPL-3.0-only LICENSE 与 SHA-256 校验清单。
- Tag 发布前后都要核验实际 CI 状态与资产完整性；不得把未执行的测试或未生成的资产报告为成功。
