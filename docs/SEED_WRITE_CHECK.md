# Seed write check

本文件记录的是初始化链路核验，不代表 M0、业务兼容或 Release 已通过。

## 本次观察

- 检查日期：2026-12-06 UTC。
- 检查时 `main` HEAD：`5089f6e569fdb4d3732474178408f5597fdb962b`（提交 `chore(seed): verify docs write path`）。
- 检查时 `rotator-state` 分支不存在，`rotator-state/docs/ROTATOR_STATE.md` 无法读取；这不是可继续开发的有效状态机。
- 已从上述 `main` 精确 SHA 创建 `rotator-state` 分支，并新增 `docs/ROTATOR_STATE.md`。写入提交 SHA：`b9835146e275caff011c8f7d8bceef715c1b7a09`；当前状态文件 blob SHA：`99a939bebb5bb761ff586f36996abea239ced3a1`。
- 写后通过 GitHub 文件读取重新核对内容，确认状态文件在正确分支与路径上可被读取；初始唯一角色为 `DEVELOPER`，Milestone `M0`，work item `M0-SEED-BASELINE-001`，且 `code_sha/audit_sha/reviewed_sha` 均未伪填。
- 此前 Actions 中已观察到父提交 `a73ed298b2f8838c6f5e5d39f55ed64df38185eb` 的 Rust Fast CI 与 Mobile Bindings CI 均成功；`5089f6e...` 是文档专用提交，不能把父 SHA 的 run 宣称为该新 SHA 的 CI 结果。此 M0 Seed 改动加入 Cargo 文件后，应按实际精确 SHA 重新核验 Rust Fast CI。
- 当前 Seed 根目录已存在 MIT `LICENSE`、工程规约与路线图；缺少的是 Cargo workspace、初始审计矩阵/清洁室摘要和 rotator-state 状态分支。

## 核验限制

- Rust 工具链未安装于本执行容器，无法声称本地 `cargo` 命令通过；依靠精确 SHA 的 GitHub Actions 完成构建验证。
- 写入/读取证明仅验证 GitHub 持久化链路，不是来源权利审计或 M0 退出条件。

## M0 workspace verification update

- Repair commit: `dab91c5b333481443a3abc4815652ef610ec1872` (`fix(seed): add explicit buildable workspace anchor`), parent `bdcc5e1727110f5a93b8fc2979891b08a6a67136`.
- The anchor is a minimal root package with no business APIs; it exists only so Cargo tooling has a target during M0. Production behavior remains unimplemented until the milestone that unlocks its crate.
- Exact-SHA Rust Fast CI: [run #47655349891](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47655349891), head SHA exactly `dab91c5b333481443a3abc4815652ef610ec1872`, completed with `success` at 2026-12-06 13:30:38 UTC. Format, Clippy, Build, Test, dependency license/advisory checks all passed.
- First attempt [run #47655236028](https://github.com/xiaobei206/beixiaoguo-core-rust/actions/runs/47655236028) on `bdcc5e1727110f5a93b8fc2979891b08a6a67136` failed at `cargo fmt --all -- --check` because the virtual-only workspace had no targets. This engineering defect was recorded as attempt 1 for the same failure group; it was repaired by adding the explicit non-functional root package.
- This is automated M0 workspace/policy verification only. It does not prove Go business parity, clean-room approval, live upstream behavior or physical-device acceptance. Independent AUDITOR/REVIEWER review remains pending.
