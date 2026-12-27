# 跨端共享

- 胖 `core/` + 薄原生外壳：算法、方向目录、流程状态机、校验、交付编排、文案与报告 schema 归 `core/`；前端仅保留 UI、系统 API（PhotoKit/AVPlayer/分享/文件面板/GTK4/GStreamer）与本地缓存。
- 平台差异通过能力标志传给 `core/` 统一裁剪，不在 UI 层散落分支；业务回归测试优先放 `core/`。

# 发布与版本

- Release 标题英文（产品名 MomentStays），正文先英文后一致中文，只写用户可感知变化与必要兼容性提示，不写构建/提交过程或重复声明。
- 全端共用递增版本号与单一 tag（如 `v2.2.1`），各平台 build 号独立递增，`core` crate 版本内部自管。

# 依赖与协议

- 第三方依赖/复用代码仅允许 MIT、Apache-2.0、BSD-2/3-Clause、ISC、Zlib、Unlicense、Unicode-3.0/DFS-2016、MPL-2.0、CC0-1.0（字体 OFL-1.1）。
- 禁用 GPL、AGPL、SSPL、静态/捆绑 LGPL 及其他强 copyleft（EUPL/OSL/代码类 CC-BY-SA）；仅允许动态链接系统/Flatpak 运行时 LGPL 库（GTK/GStreamer）。不确定先问用户。
- 专利编解码（HEVC 等）用系统编解码器，不内置 x265/FFmpeg/libde265。
- 依赖变更须过 `cargo deny check licenses`（禁擅自放宽 `core/deny.toml`）并登记 `THIRD_PARTY_NOTICES.md`。
