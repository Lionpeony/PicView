# 发布与下一步执行计划

> 承接 `P0_ACCEPTANCE.md`。顺序按"发布门槛 → 收尾 → 功能扩展"排列；每项含验收标准，完成即勾选。

## 0. 发布前人工验证（唯一需要用户动手的步骤，约 10 分钟）

| # | 检查项 | 状态 | 备注 |
|---|---|---|---|
| V1 | WIC 缩放解码颜色 | ✅ 自动化单测实证通过 | `wic::tests::decode_scaled_preserves_rgb_channel_order` 覆盖正常宽与奇数宽 RGB 通道顺序 |
| V2 | 4K 图缩放/平移 | 🟡 待用户实机目视确认 | 已产出 `target/release/picview.exe` 可直接运行验证 |
| V3 | 连按方向键切图 | 🟡 待用户实机体感确认 | 已产出 `target/release/picview.exe` 可直接运行验证 |

任一项不通过：先修复再进入第 1 节。

## 1. 发布工程化（✅ 已完成）

| 任务 | 内容 | 状态 |
|---|---|---|
| 1.1 许可 | 根目录 `LICENSE-MIT` + `LICENSE-APACHE`；`Cargo.toml` 增加 `license = "MIT OR Apache-2.0"`、`description`、`repository`、`version` 升 `1.0.0` | ✅ 已通过 `cargo metadata` 验证 |
| 1.2 CI | `.github/workflows/ci.yml`：三平台矩阵（windows-latest / macos-latest / ubuntu-latest）执行 `cargo test --locked` + `cargo build --release --locked` | ✅ 已生成配置，待 push 后远程触发 |
| 1.3 Linux 依赖 | ubuntu 安装 `pkg-config libfontconfig1-dev libxkbcommon-dev libwayland-dev libx11-dev libgtk-3-dev` | ✅ 已写入 CI/Release 工作流 |
| 1.4 Release 产物 | `.github/workflows/release.yml`：tag `v*` 触发，Windows 打包 zip，macOS/Linux 打包 tar.gz 并发布 GitHub Release | ✅ 已生成配置 |
| 1.5 图标 | 生成 `assets/icon.ico` / `assets/icon.png`，接入 `ViewportBuilder::with_icon` | ✅ 已通过图标解码单测 |

## 2. 收尾：编辑路径的大图内存（✅ 已完成）

| 任务 | 状态 |
|---|---|
| 2.1 编辑预览改用 WIC 区域解码取图（≤4096） | ✅ 已接入 `wic::decode_region_scaled` + 多条带单测 |
| 2.2 另存为按分块/流式烘焙（JPEG/PNG 逐条带编码） | ✅ 已接入 `wic::save_edited_streaming` + 逐像素一致单测 |
| 2.3 带 EXIF 旋转巨图的区域放大做方向映射 | ✅ 已接入 `meta::map_disp_rect_to_raw` + 1..=8 单测，关闭 R2 |

## 3. P1 功能（纯 Rust 项已完成，重型外部依赖项按需立项）

| 方向 | 状态 | 说明 |
|---|---|---|
| 3.1 非 Windows HEIC/AVIF（libheif 可选插件） | ⏳ 暂缓 | 涉及 C/LGPL 依赖与 HEVC 专利，按需立项 |
| 3.2 RAW 内嵌预览提取 | ✅ 已完成 | `src/raw.rs` 纯 Rust 支持 CR2/NEF/ARW/DNG/ORF/RW2/PEF/RAF |
| 3.3 ICC 色彩管理 | ⏳ 暂缓 | 需引入 `lcms2`/`moxcms`，按需立项 |
| 3.4 跨平台系统目录 + CLI 扩展 | ✅ 已完成 | macOS `~/Library` / Linux XDG + `--slideshow`/`--interval`/`--fullscreen`/`--sort`/`--version`/`--help` |

## 4. 每次改动的固定流程

1. `cargo test`（当前 25 项）
2. `cargo build --release`
3. 冒烟：`picview sample_1000` 运行 6s 不死
4. 性能回归：`--bench`（缩略图吞吐）、`--benchregion` / `--benchscale`（巨图）
5. 更新本文档勾选状态 + `P0_ACCEPTANCE.md` 相应数据

## 5. 目标与现状差距一览

| 目标 | 现状 | 差距 |
|---|---|---|
| 可发布 | 源码可用，无 CI/许可/产物 | 第 1 节全部 |
| 全链路低内存 | 查看路径达标（31.8MB/20.5MB） | 第 2 节（编辑/另存） |
| 跨平台承诺 | 代码门控完成，未实机编译 | 第 1.2/1.3 节 CI |
| P1 格式 | GIF/AVIF/HEIC(Win) 已有 | 第 3 节按需 |
