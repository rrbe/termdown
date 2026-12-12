# Termdown

[English](README.md) · [使用指南](docs/USAGE_CN.md) · [项目概览](docs/OVERVIEW.md)

Termdown 是一款终端 Markdown 阅读器，支持大字号标题、代码高亮和 Mermaid 图表。
<br><br>
<img src="docs/screenshots/termdown_render_cn_demo.png" width="680" alt="在 Ghostty 中用 Termdown 查看 Mermaid 流程图和预览 README 的命令">

## 快速上手

请使用支持 Kitty 图形协议的终端，如 [Ghostty](https://ghostty.org)、[kitty](https://sw.kovidgoyal.net/kitty/) 或 [iTerm2](https://iterm2.com)。

可以[下载预编译版本](https://github.com/rrbe/termdown/releases/latest)，也可以用 Cargo 安装（需要 Rust 1.95 或更高版本）。

```sh
cargo install termdown
```

在项目根目录打开 README，默认进入交互式阅读界面。

```sh
termdown README.md
```

- 按 `t` 查看目录，按 `]` 跳到下一个标题。
- 按 `/` 搜索，按 `n` 跳到下一处匹配。
- 按 `Enter` 打开链接。本地 Markdown 文件会在阅读器内打开。
- 按 `?` 查看快捷键，按 `q` 退出。

## 边写边预览

在编辑器里修改 `README.md`，在旁边的终端窗口运行 Termdown。

```sh
termdown --watch README.md
```

每次保存后，预览会自动刷新，并保留当前阅读位置和搜索条件。

## 直接输出

使用 `--cat` 时，Termdown 打印渲染结果后就会退出。从标准输入读取内容时也会自动使用这个模式。

```sh
# 查看本地文件
termdown --cat README.md

# 查看上次提交的版本
git show HEAD:README.md | termdown

# 按编辑器窗口宽度输出 ANSI 文本
termdown --render --width 80 --theme dark < notes.md
```

在支持 Kitty 图形协议的终端中，交互式阅读和 `--cat` 都会放大一至三级标题，并将 `mermaid` 代码块渲染为图表。将输出传给其他命令或重定向到文件时，Termdown 会保留标题文字和 Mermaid 源码。

## 自定义阅读界面

Termdown 会根据终端背景色自动选择主题。运行 `termdown --theme light README.md` 可指定浅色主题，换成 `--theme dark` 可指定深色主题。

在 `~/.config/termdown/config.toml` 中可以设置默认主题、标题字体和自动刷新等选项。完整设置见[配置示例](config.example.toml)，命令行选项可用 `termdown --help` 查看。

## 其他安装方式

**macOS 和 Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/rrbe/termdown/master/install.sh | bash
```

脚本默认安装到 `/usr/local/bin`。可以通过 `TERMDOWN_INSTALL_DIR` 指定其他目录。

**Windows（PowerShell）**

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/rrbe/termdown/releases/latest/download/termdown-installer.ps1 | iex"
```

更新时重新运行安装脚本即可。手动安装所需的压缩包和 SHA-256 校验文件可在[发布页](https://github.com/rrbe/termdown/releases/latest)下载。

**其他 Cargo 命令**

- `cargo binstall termdown` 通过 [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) 安装预编译版本。
- `cargo install --git https://github.com/rrbe/termdown` 从最新源码构建并安装。

## 卸载

通过 Cargo 安装的版本，运行 `cargo uninstall termdown` 即可卸载。

如果使用 macOS 或 Linux 安装脚本，下面的命令会卸载程序并保留配置。去掉 `TERMDOWN_KEEP_CONFIG=1` 会一并删除配置目录。

```sh
curl -fsSL https://raw.githubusercontent.com/rrbe/termdown/master/uninstall.sh | TERMDOWN_KEEP_CONFIG=1 bash
```

## 许可证

[Apache-2.0](LICENSE)
