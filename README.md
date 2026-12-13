# Plumo

Plumo 是本地优先的 Markdown 笔记应用，使用 Rust 与 GPUI 构建。笔记存放在你选择的文件夹中，可以用其他编辑器打开。基础写作功能支持离线使用。

## 下载与运行

首个桌面版本是 **v0.1.0**。Windows x64 可从 GitHub Release 下载 `Plumo-v0.1.0-windows-x86_64.zip`。解压后打开 `plumo.exe`，用 `Ctrl+O` 选择笔记文件夹。ZIP 带有公开的 `examples` 示例文件夹。[GitHub Releases](https://github.com/zen-box/plumo/releases)

「设置 → 关于 → 检查更新」会在点击后查询 GitHub 的最新正式发布。发现新版时，应用提供官方发布页。下载并解压新版后，打开同一个笔记库即可继续使用。

## 从源码运行

项目通过 `rust-toolchain.toml` 固定 Rust 版本。在仓库根目录运行以下命令。

```powershell
cargo run --locked --release -p plumo-desktop --bin plumo -- examples
cargo test --locked --workspace
```

也可以把 `examples` 换成自己的笔记目录。Windows 首版以手动方式构建和发布。

## 主要功能

- Markdown 所见、源码、分屏和预览，支持表格、任务、数学公式、Mermaid 与媒体附件。
- 版本历史、草稿、最近删除和独立备份。恢复时可以另存副本。
- 可选的本地笔记加密、端到端加密同步和设备配对，支持设置单附件仅本地。
- 主题编辑、GitHub 在线主题和声明式插件。已解锁的库可安装，安装后再选择主题或审核并启用插件。[官方主题](https://github.com/zen-box/plumo_themes) · [官方插件](https://github.com/zen-box/plumo_plugins) · [扩展仓库规范](docs/P4扩展仓库规范.md)
- 可独立授权的 Windows 朗读、本机语音转写与 AI 摘要，以及可配置的文本写作助手。[语音与 AI 配置](docs/P4语音.md)

## 仓库结构

| 路径 | 内容 |
| --- | --- |
| `crates/plumo-core` | Markdown 笔记库、同步与加密等共用逻辑 |
| `crates/plumo-desktop` | GPUI 桌面应用 |
| `crates/plumo-ffi` | 移动端使用的 C ABI |
| `mobile/` | iOS 和 Android 源码与构建说明 |
| `examples/` | 公开示例笔记 |
| `repositories/plumo_plugins` 与 `repositories/plumo_themes` | 官方扩展的发布模板 |

更多入口与验证范围见 [桌面体验与交接](docs/P4体验与交接.md) 和 [架构与扩展规范](docs/架构与扩展规范.md)。
