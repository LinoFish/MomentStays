# Release 描述规则

- Release 标题默认使用英文（产品名 MomentStays）；正文先写英文，再附一致的中文翻译，每种语言 1–5 条短句。
- 只写用户可感知的新增功能、体验变化、问题修复及必要的兼容性提示；不写提交、构建、测试过程或重复说明已有功能与常规声明。
- 单平台改动时仅发布该平台，并在正文一句话说明涉及的平台。

# 版本规则

- 每次发布递增产品版本号，所有客户端共用同一版本号与单一 tag（如 `v2.2.1`），不复用已发布版本。
- 各平台 build 号独立递增；Rust 核心 crate 版本仅供内部使用，不必与产品版本一致。

# 依赖协议规则

- 第三方依赖、复用代码与素材仅允许宽松协议：MIT、Apache-2.0、BSD-2-Clause、BSD-3-Clause、ISC、Zlib、Unlicense、Unicode（Unicode-3.0 / Unicode-DFS-2016）、MPL-2.0、CC0-1.0；字体允许 OFL-1.1。
- 禁止引入 GPL、AGPL、SSPL、静态链接/捆绑的 LGPL 及其他强 copyleft 协议（EUPL、OSL、代码类 CC-BY-SA 等）；不确定时先确认。
- 仅允许动态链接由操作系统或 Flatpak 运行时提供的 LGPL 系统库（如 GTK、GStreamer），不得捆绑或静态链接。
- HEVC 等专利编解码优先使用系统自带编解码器（AVFoundation / VideoToolbox、Windows Media Foundation、GStreamer 系统插件），不内置 x265、FFmpeg、libde265 等实现。
- 新增或升级依赖须通过 `cargo deny check licenses`（`core/deny.toml`），并登记至 `THIRD_PARTY_NOTICES.md`；不得擅自放宽 `core/deny.toml` 允许列表。
