<div align="center">

# Plumo

**轻量、原生、本地优先的 Markdown 笔记应用，支持可选全链路 E2EE 加密同步 —— 纯 Rust + GPUI 构建，不使用 WebView。**

[English](README.md) | **简体中文**

[![Release](https://img.shields.io/github/v/release/zen-box/plumo?style=flat-square)](https://github.com/zen-box/plumo/releases)
[![License](https://img.shields.io/github/license/zen-box/plumo?style=flat-square)](LICENSE)

</div>

---

## 界面预览

<p align="center">
  <img src="docs/images/preview-main.png" alt="Plumo 主界面与 Markdown 预览" width="88%" />
</p>

<p align="center">
  <img src="docs/images/preview-themes.jpg" alt="声明式 JSON 主题" width="44%" />
  &nbsp;
  <img src="docs/images/preview-sync.jpg" alt="E2EE 加密同步与设备配对" width="44%" />
</p>

---

## 下载与安装

前往 [GitHub Releases](https://github.com/zen-box/plumo/releases) 下载对应平台的安装包：

| 平台 | 架构 | 安装包格式 |
| --- | --- | --- |
| **Windows** | `x86_64` | `.exe` 安装程序（NSIS）与便携版 `.zip` |
| **macOS** | Apple Silicon (`arm64`) & Intel (`x86_64`) | `.dmg` 磁盘镜像（`Plumo.app`） |
| **Linux** | `amd64` (`x86_64`) | `.deb` 安装包（Debian/Ubuntu）与 `.tar.gz` |

> 在应用内点击 **「设置 → 关于 → 检查更新」** 会主动查询 GitHub 最新正式发布并提供官方下载页。

---

## 主要功能

- **原生极致轻量**：纯 Rust + GPUI 原生绘制，零 Electron / WebView 负担。笔记就是本地文件夹里的 `.md`，离线可用、随时可用其他编辑器打开。
- **四模式编辑与富媒体渲染**：所见、源码、分屏（同步滚动）、预览四模式；支持表格、任务列表、Callout 提示块、`==高亮==`、LaTeX 矩阵与分式、Mermaid 多图表、GIF 动图、音频播放器与三端原生页内视频播放。
- **完善的本地数据保护**：版本历史、草稿、最近删除恢复、独立加密备份，以及本地三档存储安全（明文 `.md` / 本地自动加密防扫盘 / 启动密码锁）。
- **可选全链路 E2EE 加密同步**：支持 **S3 / Cloudflare R2**、**WebDAV**、**GitHub 私有库** 与 **本地文件夹**；提供 52 位恢复密钥 + 主密码双保险、6 位码 / 二维码设备配对、设备踢出与密钥轮换、云端冗余包清理，也可按需切换明文同步。
- **声明式 JSON 主题与跨端插件**：无需 CSS / DOM 魔改，支持内置与在线主题安装、SHA-256 防篡改校验的跨端声明式插件。[官方主题](https://github.com/zen-box/plumo_themes) · [官方插件](https://github.com/zen-box/plumo_plugins) · [扩展仓库规范](docs/P4扩展仓库规范.md)
- **朗读、转写与 BYOK AI 助手**：支持本机与在线朗读/语音转写、本机 Ollama 摘要，以及兼容 OpenAI 接口的自定义提示词 AI 写作助手。[语音与 AI 配置](docs/P4语音.md)

---

## 从源码运行

项目通过 [`rust-toolchain.toml`](rust-toolchain.toml) 固定 Rust 工具链版本，在仓库根目录运行：

```bash
cargo run --locked --release -p plumo-desktop --bin plumo -- examples
cargo test --locked --workspace
```

也可以把 `examples` 换成自己的笔记目录。

---

## 仓库结构

| 路径 | 内容 |
| --- | --- |
| `crates/plumo-core` | 无 UI 共用内核：笔记库、Markdown 辅助、E2EE 加密、同步、主题、插件、AI 客户端 |
| `crates/plumo-desktop` | GPUI 桌面应用（Windows / macOS / Linux） |
| `crates/plumo-ffi` | 移动端使用的 C ABI + JSON 桥接层 |
| `mobile/` | iOS（SwiftUI）与 Android（Kotlin/Flutter）接入层与构建说明 |
| `examples/` | 公开示例笔记 |
| `repositories/` | 官方主题与插件仓库发布模板 |

更多文档见 [架构与扩展规范](docs/架构与扩展规范.md) 与 [桌面体验与交接](docs/P4体验与交接.md)。
