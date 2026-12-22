<p align="center">
  <img src=".github/assets/banner.svg" alt="bnx —— crates 版的 npx" width="100%">
</p>

<div align="center">

[English](README.md) · **简体中文**

</div>

不用全局安装，直接运行 Rust 命令。bnx 为你的平台找到预构建的可执行文件，
校验它，缓存它，然后运行它。

```sh
cargo install --locked bnx
bnx just --version                  # run a tool by crate name
bnx rg --version                    # run rg from ripgrep
bnx -p ripgrep@16.0.0 rg --version   # select a package and exact version
bnx --update                        # refresh the verified listing, not bnx
```

上面四条示例依次是：按 crate 名运行工具；运行 ripgrep 包里的 `rg`；
用 `-p` 显式选定包和精确版本；刷新已验证清单（刷新的是清单，不是 bnx 本身）。

bnx 的预构建二进制也在 [GitHub Releases](https://github.com/JangMan-J/bnx/releases/latest) 上提供。

## 运行工具

bnx 把 crate 名或可执行文件名与一份已验证的发布归档清单匹配。多个包都匹配时，
bnx 在终端里交互式询问；在脚本中则不询问，直接报告候选。用 `-p PACKAGE EXECUTABLE`
显式选定一个。工具名之后的参数原样传给工具。

首次使用时 bnx 拉取当前清单，之后的查询使用缓存副本。用 `bnx --update` 手动刷新。
bnx 在缓存前校验每个归档的 SHA-256。它不编译不完整的二进制，
也不回退到未验证的下载。

```sh
bnx --list                 # show cached executables
bnx --clean ripgrep         # remove cached executables for ripgrep
bnx --offline rg --version  # use the local listing and binary cache only
bnx --help
```

设置 `BNX_CACHE_DIR` 可覆盖缓存位置。`BNX_OFFLINE=1` 等价于 `--offline`；
`BNX_SOURCE` 或 `--source FILE-OR-HTTPS-URL` 选择自定义清单。

bnx 转发工具的退出状态。bnx 自身出错时，向 stderr 打印诊断信息：

| 退出码 | 含义 |
| ---: | --- |
| 64 | 用法错误 |
| 65 | 完整性校验失败 |
| 66 | 名称未找到 |
| 67 | 该请求没有预构建可执行文件 |
| 68 | 请求的版本不可用 |
| 69 | 匹配不止一个；请指定包或可执行文件 |
| 70 | 内部错误 |
| 74 | 清单、注册表或归档不可用 |

## 发布 bnx

根目录的 `Cargo.toml` 是工作区清单。发布的包及其版本在
[`crates/bnx/Cargo.toml`](crates/bnx/Cargo.toml) 中。内部的 `bnx-worker`
包不发布到 crates.io。

发布运行器代码时，从干净的 `main` 检出开始，准备好 Cargo、已认证的 `gh`、
`jq` 和 `xz`：

```sh
./scripts/release X.Y.Z
git push origin main
```

脚本会下载当前清单，并把它与更新后的 Cargo 版本和锁文件一起提交。
[CI 与发布](.github/workflows/check.yml)检查该提交，构建六个 `.tar.gz` 归档
和一个 Windows `.zip`，连同 `SHA256SUMS` 发布到 GitHub，然后用可信发布
（trusted publishing）把同一版本发布到 crates.io。推送一个已发布的版本只会跑
CI，不会重新构建或重新发布 release。

[清单维护](.github/workflows/maintain.yml)跟踪 crates.io 并发布每日清单包。
时间表见[实现说明](design/implementation.md#commands-and-workflows)。
