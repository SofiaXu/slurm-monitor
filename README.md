# slurm-monitor

面向 Slurm 登录节点的终端监控器，用于查看集群与节点的 CPU、内存、GPU 分配率，以及当前用户的活动作业。

## 构建与运行

在可使用 `scontrol` 和 `squeue` 的 Linux x86_64 登录节点上，可下载 musl 静态包，解压后运行 `./slurm-monitor`。 [GitHub Releases](https://github.com/SofiaXu/slurm-monitor/releases/latest)

从源码构建需要稳定版 Rust 工具链。

```sh
cargo build --release --locked
./target/release/slurm-monitor
```

默认每 10 秒刷新。在启动命令末尾添加 `--interval 5` 可切换为每 5 秒刷新，运行中也可以用 `-` 和 `+` 调整。

用 `Tab` 切换节点和作业，`/` 搜索当前表格，`Enter` 查看详情，`q` 退出。指标口径与完整按键见 [使用说明](docs/usage.md)。

## 验证

```sh
cargo fmt --check
cargo test --locked
```

集成验收使用 minisc 的 Slurm 23.11 两节点集群。验收条件与状态见 [首版计划](docs/plan/2026-12-09-v0.1/README.md)。
