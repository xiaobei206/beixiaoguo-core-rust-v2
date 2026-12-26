# Architecture — beixiaoguo-core-rust

## 1. 原则
轻量模块化单体；直接调用优先；无循环依赖；公共模型不携带 UI/平台对象或隐式 I/O。crate 只在职责真正独立时拆分，不为预设目录而提前实现空壳。

## 2. Workspace 拓扑与阶段

| 组件 | 路径 | 职责 | 解锁 |
|---|---|---|---|
| core-model | crates/core-model | DTO、配置、错误码、序列化契约 | M1 |
| parity-cli | crates/parity-cli | 读取真实 Golden/Synthetic Fixture、按阶段执行对账 | M1 起 |
| core-protocol | crates/core-protocol | HTTP Transport、设备生命周期/注册恢复、签名、目录/搜索/详情等业务接口 | M2–M3 |
| core-playback | crates/core-playback | 播放路线、Dynamic/DASH、播放身份、DRM/KeyMaterial、诊断 | M4 |
| core-media | crates/core-media | MP4 Box、CENC/AES-CTR、Byte Range/Seek 流式解密 | M5 |
| core-runtime | crates/core-runtime | Facade、生命周期、有界并发、缓存、预加载调度 | M6 |
| rpc-http | crates/rpc-http | 本地 HTTP RPC 与媒体 Range 服务接口 | M6 |
| core-ffi | crates/core-ffi | C-ABI、JNI 导出、ABI 与更新元数据接口 | M7 |
| bindings | bindings/ios, bindings/android | XCFramework/AAR 打包与 Swift/Kotlin 轻量 SDK | M7 |

M8 允许全仓范围内的审计修复与 Release 配置修改，但不能改变 KEEP、已冻结 ABI 或业务语义；改变必须由维护者授权。

## 3. 依赖方向
core-model 不依赖其他业务 crate。core-protocol 依赖 core-model。core-playback 依赖 core-model 与 protocol 的窄接口。core-media 依赖 core-model，不依赖 UI。core-runtime 组合 protocol/playback/media。rpc-http 与 core-ffi 依赖 runtime 的稳定 Facade。parity-cli 仅依赖当阶段已解锁组件。禁止循环依赖；接口只在隔离外部 I/O、可测替身或 ABI 边界时引入。

## 4. 运行与播放边界
Core 返回协议结果、候选播放资源、编码/清晰度、URL/有效期、受保护状态及安全的密钥交付材料。Core 不创建播放器、不解码视频帧、不实现 UI/倍速控制。播放路线由显式状态机/策略表驱动，具有总 deadline、请求预算、可取消和可观测的诊断，不并行轰炸所有路线。

### 4.1 当前签名与受保护媒体集成（PR #13，2026-12-11）

- V103 签名/注册心跳编码默认由 Rust 内置实现提供；宿主签名或注册编码 callback 可作为 override。缺少必要且可用的 HTTP exchange 时返回明确错误，不伪造目录或播放成功。
- 受保护 classic MP4 与 fragmented MP4 可经可选 loopback media proxy 请求。代理只监听 loopback，向 native caller 提供 capability，使用有界 upstream Range I/O，不把媒体持久化到磁盘。
- Playback resolver 为解析到的受保护 MP4 候选 stream 派生并注册 content key，并绑定到验证过的来源 URL；选中 stream 放在注册序列最后，降低后续候选触发 LRU 淘汰它的风险。代理最多保留 128 个 URL/key 项；AES key 使用 `Zeroizing`，Close 清理缓存，key 不通过 JSON/FFI 暴露。
- `Playback::select` 对非空 `options.quality` 使用严格精确匹配；若要自动兼容选流，应传空字符串。非空质量值匹配不到时返回 `NoCompatibleStream`，不返回 `playback`。
- `CencMp4Index` 在同一媒体源的 Range 请求间复用；`CencMp4Reader` 对读取的 sample 区域按 AES-CTR byte offset 解密并保留 clear-byte runs。支持范围限于 ISO CENC AES-CTR `cenc` 已实现布局（受支持的 `senc` 或配对 CENC `saiz/saio`）；`cbcs/cens`、`seig` overrides、constant-IV 等不支持布局 fail closed。
- 合成 CI 通过不替代真实受保护片源、目标播放器、真机音画同步和性能验证。

### 4.2 HEVC hvcC level normalization（M9）

- 对 clear `hvc1` / `hev1` sample entries 及 CENC `encv` 中 `frma` 声明为 HEVC 的条目，检查 `hvcC` 参数集数组。
- 解析 VPS `vps_max_dec_pic_buffering_minus1`，对缺失/损坏 VPS 使用保守八帧需求；候选 level 必须同时满足 picture size、保守 60-fps picture rate、最大维度与 DPB 容量。
- 仅当原 `general_level_idc` 高于所需 level 时，同步修正 `hvcC`、可解析的 VPS/SPS 等长字节。参数集的 RBSP 偏移必须跳过 emulation-prevention bytes；不增删任何 MP4 字节、不重写样本、不重算 chunk offset。
- 该逻辑走现有 metadata Range patch 流程，适用于普通 MP4 和带受支持 CENC key 的 MP4。无 key 的受保护文件不做 clear-media 修正；异常/不支持格式保持原始媒体或按现有 CENC 规则 fail closed。
- 这是容器元数据兼容修正，不是 HEVC 解码器，也不保证设备一定具备对应硬解能力。合成 CI 通过不能替代真实片源、电视芯片和目标播放器验收。

## 5. DRM 不变量
区分内容受保护、存在受保护 stream、当前选中 stream 受保护。每个受保护 stream 必须绑定正确 KeyMaterial 上下文；不得跨 stream 随意合并不同密钥材料。密钥不进入普通 UI DTO、日志、fixture、常规缓存或持久化。无法证明一致性时返回独立候选或安全失败，不伪装成功。

## 6. 有界媒体流
MP4 元数据解析、CENC 分块解密、HTTP Range 与随机 Seek 必须正确处理块偏移/块内偏移/加密样本边界。只保留有硬上限的必要元数据与滑动窗口缓冲；不得整集读取到单个 Vec，不得将明文/密文媒体写入临时文件。对客户端断连、取消和上游错误及时释放连接与缓冲。具体格式/算法契约以 M0 技术参考抽象和公开规范、合成向量为准。

## 7. 运行时资源
缓存有容量与淘汰策略；请求、重试、连接、响应体、队列、spawn_blocking、预加载和并发都有限。异步 I/O 与 CPU 密集任务分开调度，阻塞池有上限并支持取消/停止。禁止默认后台高频轮询、启动预热和无界任务。

## 8. FFI / RPC
控制面采用 UTF-8 JSON 与稳定错误码。所有返回堆字符串只由 bxg_free_string 释放。数据面使用受控句柄/回调或本地 HTTP Range，不跨 ABI 拷贝整片媒体。C ABI/JNI 不允许 panic 穿越边界；ABI 主版本与业务版本分离。实际动态库更新切换及崩溃回退由宿主执行，Core 只校验并提供待更新状态。

ResolvePlayback cancellation contract: cancellation before dispatch is returned as the normal API-error envelope (`ok: false`, `error.code: "canceled"`); cancellation after the request has started is returned as an outer success envelope containing `result.success: false` and `result.failure.kind: "Canceled"`. SDK callers must treat both forms as cancellation rather than as successful playback resolution.

## 9. Rust lint 与 panic
Workspace unsafe_code = deny；仅 core-ffi 必要位置可通过局部 #[allow(unsafe_code)] 例外，且必须有安全不变量注释及测试。Release 显式 panic = unwind，FFI 入口 catch_unwind 并处理 poisoned 状态。不可恢复的内存破坏或进程中止不能被 catch_unwind 修复。

## 10. 防止过度设计
无证据不引入微服务、DB server、消息总线、泛化插件系统、复杂 DI、全域事件框架、整片媒体缓存、所有播放路线并行尝试或客户端 UI。
