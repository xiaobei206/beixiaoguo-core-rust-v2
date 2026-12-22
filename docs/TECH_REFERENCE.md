# TECH_REFERENCE — M0 Clean-room 技术参考抽象

状态：**M0 历史技术参考草案；后续实现与文档更新不自动证明来源/洁净室独立审查已通过。** 本文件只记录高层技术能力、公开协议可观察行为和本项目独立验收要求；未复制外部代码、逐行翻译、测试向量或受保护实现表达。该方法降低复制风险，但不构成法律意义上的洁净室保证。

## 参考快照与权利边界

- 仓库：<https://github.com/Amor5207/lvguo-core>
- 读取分支：`main`；精确 HEAD SHA：`71de9274639ee1f2b6e572070655336c16f06d03`
- 读取日期：2026-12-06 UTC。
- 根许可证文件 blob SHA：`f288702d2fa16d3cdf0035b15a9fcbc552cd88e7`；读取到的许可证为 GNU GPL version 3。
- 根 `Cargo.toml` blob SHA：`f352ecc7ddaa106efc7a92adac832fade68c35bb`。
- 阅读的抽象主题文件（均来自以上同一 commit）：
  - `core/src/lib.rs` — blob `a6e243fe394b182178ee4ce91f25289d7dd81a89`
  - `core/src/cenc/mp4.rs` — blob `66a1887274a6fbfbc25949e010831385e6a41a8e`
  - `core/src/cenc/mod.rs` — blob `c8cf2852e37bdcabce25eaef4011108f76bdba0a`
  - `core/src/runtime.rs` — blob `068a7677808971007ebd756ace33d9d3892a52f3`
  - `core/src/limiter.rs` — blob `f2c31339db347f916f7ea2dcdb969d2ba10b0125`
  - `core/src/updater.rs` — blob `7188820407bd7bc229cf04b91e16921419591e43`
  - `core/src/jni_bridge.rs` — blob `a629afd86475bb80b82cdd3c57d904a5fe039519`
  - `core/src/downloader.rs` — blob `f405535dbe615c316b8823407de08bd8b0095a76`
  - `core/src/http_server.rs` — blob `5adeebac82258d3464d4a8aa010ffa845a617c19`
  - `core/src/media_server.rs` — blob `d5e1a7524b789a42fa8a58d615a25ad93d8e92d0`
  - `core/src/secret.rs` — blob `878dbc41e58d648f5fc1ddc9fb816f610c38c272`
  - `sdk/API_SPEC.md` — blob `aee290fe37a553627ead0e924a799387ebd9b164`
  - `sdk/UPDATE_SPEC.md` — blob `e357596adef391f444ea8a6eb9796737e4fb506f`
- 许可证结论：GPL-3.0 项目不得作为本仓库的运行时依赖；不得复制、改写、翻译或搬运其实现/测试向量。M0 以外的 DEVELOPER/AUDITOR 不得继续直接读取其源码；若未来确需新外部技术资料，必须先由 REVIEWER 显式启动 `TECH_REFERENCE_UPDATE`，再经 AUDITOR 合规检查。
- 本文不构成任何代码再许可授权；MIT-only 项目政策与第三方权利审查相互独立。

## 独立提炼的工程约束

### 1. 异步运行时、任务生命周期与背压
高层观察：跨平台 Core 可把同一业务入口供给多个宿主，同时集中管理运行时、会话边界与网络操作；CPU/阻塞工作和异步 I/O 的调度策略需要分开考量。请求限制与下载节流应以明确容量和取消为核心，而不是靠无限排队或不断增加工作线程。

本项目独立验收：
- 运行时生命周期显式 init/stop，停止时取消并排空已登记任务。
- 并发、待处理队列、重试、网络响应体与预加载均有数值上限；达到上限时返回稳定错误。
- CPU 密集与阻塞作业使用有界执行器；不存在无界 `spawn_blocking` 或无界后台任务。
- 每个并发/超时限制都有满载、取消、断连和回收测试；不能只凭静态配置声称通过。

### 2. MP4/CENC、样本索引与 Byte Range
高层观察：MP4 轨道/样本元数据与媒体字节区间有关联；流式加密媒体要正确处理样本偏移、加密块的计数位置和客户端任意 Range/Seek，而不是把加密内容当作可任意切割的独立字节。一个实现可能同时提供离线转换和基于索引的区间变换，但这两种用途的内存模型并不相同。

本项目独立验收：
- 使用公开 ISO BMFF/CENC 规范与本项目自建合成向量，不复用外部项目向量。
- 解析盒大小、扩展大小、嵌套边界、样本表、整数溢出和异常输入；必要元数据采用硬上限。
- 随机 Seek 的解密结果与完整顺序结果逐字节一致，测试非零起点、块内偏移、样本跨界、连续小块、短读、超大/负向/越界 Range。
- 媒体数据流式处理；不把整集装入单个无限增长缓冲，不将明文或密文媒体写到临时文件。
- 记录峰值缓冲和并发预算；CI 合成测试不宣称真实服务或真机流畅播放。

### 3. C-ABI/JNI、所有权与跨端调用
高层观察：跨端 Core 可以将稳定的 JSON 控制面与媒体数据面分开，并通过 C ABI 或平台桥接供宿主使用。原生接口在字符串、指针、句柄、线程与错误传播方面必须把所有权规则写成显式契约；不能让语言运行时异常跨越 FFI。

本项目独立验收：
- C ABI 只暴露版本化、有限的操作与 JSON 字符串；C 头文件成为公共 ABI 的可审计产物。
- 每一入口校验空指针、长度、UTF-8、句柄状态、线程和重入约束；可展开 panic 必须在边界内捕获，不能跨 ABI。
- unsafe 仅存在于最小 FFI 边界，以局部 `#[expect(unsafe_code, reason = "...")]` 说明安全不变量；Workspace 默认 `unsafe_code = "deny"`。
- 所有返回字符串只能通过 `bxg_free_string` 释放；禁止跨 Rust/C/Java/Swift allocator 混用。
- JNI 与 C ABI 共用业务语义；C-ABI/JNI 构建成功不等于真实 App 集成/真机验证。

### 4. 本地 HTTP RPC 与媒体数据面
高层观察：统一 RPC 可以让本地宿主使用一致的动作请求与 JSON 响应；媒体流代理还需单独处理 Range、断连、请求限制和敏感信息。控制面便利性不能成为暴露绑定地址、凭证或无限制代理的理由。

本项目独立验收：
- 明确 RPC 绑定地址、鉴权/本地信任假设、Content-Length/响应体、并发和总 deadline。
- 测试 Range 语法、206/416、Content-Range/Length、上游失败、客户端断连和取消。
- 请求/响应日志只含脱敏诊断；不输出 cookie、token、签名、设备身份和密钥材料。

### 5. 单文件热更新与启动回退责任分界
高层观察：热更新完整性可以通过 Manifest 中的目标平台、ABI/版本、文件长度与 SHA-256 进行校验；可执行文件的格式检查可以阻止将明显不匹配的产物当作目标 Core。正在加载的动态库不能由自身安全地覆盖。原子替换、启动健康检查和崩溃回退属于宿主与安装环境共同负责的生命周期。

本项目独立验收：
- Core 只校验并报告版本/ABI/平台/长度/SHA-256/Manifest 状态，不自行覆盖正在运行的库。
- 宿主在独立的受控步骤中下载、验 hash、原子切换、启动探活，并在失败时回滚。
- Manifest URL、长度和算法字段均有限制；假 Manifest、错误架构、哈希错配、ABI 不匹配和不完整下载都有测试。
- 任何“支持热更新”的声明都需区分元数据校验、宿主切换实现与真机启动回退验证。

## M0 来源审计边界

- 本文是 M0 形成的历史 clean-room 摘要，不是当前 Rust 实现的完整架构规范；当前实现状态以 `ARCHITECTURE.md` 和 `PARITY_ACCEPTANCE.md` 为准。若要标记 `CLEAN_ROOM_PASS`，仍需 AUDITOR 对上述精确 commit/blob 证据独立检查并给出单独 Finding/report。
- 未完成独立审计前不标记 CLEAN_ROOM_PASS；没有任何外部代码、逐行伪代码或测试样本纳入 Rust 源码。
