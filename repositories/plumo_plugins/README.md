# Plumo 插件仓库

公开仓库 `zen-box/plumo_plugins` 使用 `main` 分支。将 `https://github.com/zen-box/plumo_plugins` 粘贴到 Plumo，查看 [机器索引](index.json) 中的插件。安装后请先审阅，再手动启用。

| 插件与说明 | 提交人及 GitHub 主页 | 版本 | 简介 | 预览图 |
| --- | --- | --- | --- | --- |
| [草稿刻度](draft-meter/README.md) | [zen-box](https://github.com/zen-box) | 1.0.0 | 在状态栏查看当前笔记的 800 字目标进度和预计阅读时长。 | [查看](draft-meter/preview.png) |

## 提交插件

复制样例目录并用唯一 ID 命名。更新 `plumo.json`、`manifest.json`、声明式 `main.js`、静态预览图和包内 `README.md`。在同一 PR 中将 `plumo.json` 对象加入 `index.json` 的 `entries` 并更新上表。说明权限、兼容性与版本变化，禁止任意脚本、外部资源和符号链接。
