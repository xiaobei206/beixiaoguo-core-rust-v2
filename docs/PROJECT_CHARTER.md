# Project Charter — beixiaoguo-core-rust

## 愿景与完成定义
从空仓库建立轻量、可诊断、跨平台的 Rust Core。以业务兼容和独立实现为首要目标，借助三角色 Rotator 自动开发、审计、修复、构建与发布。项目完成不等于代码写完，而是正式 GitHub Release 已发布，产物与校验和已独立核验。

## 仓库角色
- 本仓库：协议、设备、签名、目录/搜索/详情、播放协调、DRM 数据、媒体流式处理、运行时、RPC、ABI 与 SDK。
- xiaobei206/beixiaoguo-core：当前 Go Core 的业务行为基线，M0 记录精确源码/测试 SHA。
- Amor5207/lvguo-core：GPL-3.0 技术参考，仅 M0 clean-room 抽象提炼；不作为运行时依赖。
- 新 Android / iOS 客户端：独立 Git 仓库。本仓库不写 UI、播放器控件或 App 生命周期。

## 范围与非目标
范围内：Go Core 的 KEEP 行为迁移；标记 UPGRADE 的 Rust 技术能力；C ABI/JNI/HTTP RPC；Android AAR、iOS 15 XCFramework、SDK/头文件和校验清单。
范围外：客户端 UI、播放器渲染与倍速控制、应用商店发布、未经授权的真实媒体/凭证、媒体转码服务、无界插件框架和微服务。

## 设计总则
1. Go Core 是业务兼容基线；lvguo 只能提供技术参考线索。
2. 使用轻量模块化 Workspace，不以 crate 数量/抽象层数量衡量质量。
3. 先把外部基线转化为仓库内可机检规格与脱敏 fixtures，再实施。
4. 所有 KEEP 不能被 Agent 删除、跳过、改为 DROP 或以占位实现蒙混；只能由维护者改变范围。
5. Android/iOS 使用相同模型、字段语义、错误分类、播放选择和 KeyMaterial 契约。
6. 所有网络/缓存/并发/响应体/重试/预加载都有上限和取消机制；低端设备是正式目标。
7. 每项交付记录精确 SHA、测试命令、CI Run、审计范围和未验证项。
8. M0–M8 通过后自动准备发布；License MIT 已由维护者明确选择，但第三方来源权利仍需审计。
9. 当证据不足时标记 PENDING/NOT VERIFIED，不得把源码阅读、fixture 或 CI 结果写成真实服务/真机验证。

## 许可证
项目许可证：MIT License（仅 MIT）。根 LICENSE 与所有 Cargo manifest 均使用 MIT。Go Core 的第三方贡献、OpenHongguo 上游内容、依赖及外部参考代码的许可权利须单独核实；不能再许可的代码不得复制，优先 clean-room 独立实现。正式发布前完成来源与依赖合规审计。

## 维护者与变更权限
维护者对业务兼容范围、KEEP/DROP 变更、公共 API/ABI 主版本、许可证/来源权利例外、Release 授权拥有最终决策权。普通可复现代码问题按熔断规则自动处理，不要频繁请求维护者确认。
