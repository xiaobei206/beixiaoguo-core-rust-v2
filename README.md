# beixiaoguo-core-rust-v2

贝小果跨平台 Rust 核心引擎，为 Android、iOS 和其他宿主提供统一的业务协议、播放协调、媒体 Range/CENC 处理、本地 HTTP 服务与稳定的 C ABI。此仓库不包含客户端 UI。

## ABI v2 兼容边界

ABI v2 是 Android、iOS 与 Rust Core 之间的兼容契约。修改导出符号、数据布局、错误码、句柄生命周期或线程/取消语义前，必须先明确兼容策略，并更新对应测试。主要接口位置：

- C ABI：`bindings/include/beixiaoguo_core.h`
- Android：`bindings/android/beixiaoguo-core/src/main/java/com/beixiaoguo/core/BeixiaoguoClient.kt`
- iOS：`bindings/ios/Sources/BeixiaoguoCore/Client.swift`

## 媒体与安全边界

- CENC：支持已实现并经过测试的 classic MP4 与 fragmented MP4 AES-CTR `cenc` 布局；对未支持的 `cbcs/cens`、`seig` sample-group overrides、constant-IV 等布局必须 fail closed，不得宣称兼容。
- 媒体通过有界 Range/流式路径处理；不得将密钥、明文媒体或敏感凭据写入日志或磁盘。
- FFI 输入、长度、句柄状态、取消与资源上限必须经过校验；安全相关错误不得静默降级。
- 合成 fixture 与 CI 通过不等同于真实上游、完整播放体验或实体设备验证，报告时必须区分这些证据等级。

## Workspace

| 组件 | 职责 |
| --- | --- |
| `core-model` | DTO、配置、错误分类与序列化 |
| `core-protocol` | 业务 API、传输、设备与签名协议 |
| `core-playback` | 播放路线、身份、Dynamic/DASH 与 DRM 协调 |
| `core-media` | MP4、CENC AES-CTR 与媒体流处理 |
| `core-runtime` | 生命周期、有界并发、缓存、预加载与网络客户端 |
| `rpc-http` | 本地 HTTP RPC 与 Range 服务 |
| `core-ffi` | C ABI、JNI 导出及版本/更新接口 |
| `bindings/` | Android AAR、iOS XCFramework、SDK 与构建脚本 |
| `fixtures/` | 合成协议与媒体测试样本 |

## 构建与验证

- Rust 格式：`cargo fmt --all -- --check`
- Clippy：`cargo clippy --workspace --all-targets --locked -- -D warnings`
- 测试：`cargo test --workspace --all-targets --locked`
- C 头文件校验：`bash bindings/scripts/verify-headers.sh`
- Android AAR：`bash bindings/android/build-aar.sh --ci`
- iOS XCFramework：`bash bindings/ios/build-xcframework.sh`

GitHub Actions 提供 Rust Fast CI 与 Mobile Bindings CI。推送符合 `v*` 的 Tag 时，Release 工作流构建并发布 AAR、XCFramework 压缩包、C 头文件、许可证文本及 SHA-256 校验清单。Release 资产成功生成与上传仍需以对应工作流运行结果为准。

## License

本仓库采用 **GPL-3.0-only**。完整许可证文本见 [LICENSE](LICENSE)。
