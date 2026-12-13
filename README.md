# PicView

Rust 实现的轻量、快速、可扩展的本地图片阅读器（Windows 主平台完整验收，macOS/Linux 可编译运行、体验待验证）。

## 构建

依赖：Rust stable（edition 2024，>=1.85）。Windows 需要 MSVC Build Tools。

```bash
cargo build --release
```

## 运行

```bash
cargo run --release -- <图片或文件夹路径>
cargo run --release                      # 恢复上次目录
cargo run --release -- --slideshow --interval 3 --fullscreen <目录>
cargo run --release -- --version         # 查看版本
cargo run --release -- --help            # 查看全部命令行参数
```

Windows 上也可双击 `run.bat`（增量编译后启动），或运行 `install.bat` 安装到 `%LOCALAPPDATA%\PicView` 并注册文件关联（`--unregister` 撤销）。

## 测试与基准

```bash
cargo test --locked                         # 单元测试（当前 36 项）
cargo run --release -- --bench <目录>        # 缩略图解码吞吐
cargo run --release -- --benchregion <图片>  # WIC 区域解码耗时（Windows）
cargo run --release -- --benchscale <图片> <长边>  # WIC 缩放解码耗时（Windows）
```

## 打包

| 平台 | 方式 | 产物 |
|---|---|---|
| Windows | `cargo build --release` + `install.bat`（便携安装） | `target/release/picview.exe`（约 16 MB） |
| macOS / Linux | `cargo build --release` | `target/release/picview`（未做签名/打包） |

## 支持格式

| 格式 | 解码 | 说明 |
|---|---|---|
| JPEG / PNG / WebP / BMP / TIFF | ✅ | image crate，TIFF 支持常见变体 |
| GIF | ✅ 动图播放 | 帧合成，>400 帧截断 |
| AVIF / HEIC / HEIF | ✅ Windows（WIC 系统解码器）；🟡 其他平台待接入 | 缺系统扩展时提示安装 |
| RAW（CR2/NEF/ARW/DNG/ORF/RW2/PEF/RAF） | ✅ 内嵌最大 JPEG 预览 + EXIF 读取 | 纯 Rust 秒开预览，暂不做去马赛克全解码 |

## 配置与缓存

- 配置：Windows `%APPDATA%\PicView\config.toml`、macOS `~/Library/Application Support/PicView/config.toml`、Linux `$XDG_CONFIG_HOME/picview/config.toml`（目录、排序、缩放模式、背景、缓存上限、窗口尺寸、幻灯片间隔）
- 缩略图缓存：Windows `%LOCALAPPDATA%\PicView\cache\thumbs`、macOS `~/Library/Caches/PicView/thumbs`、Linux `$XDG_CACHE_HOME/picview/thumbs`，默认上限 200 MB，按修改时间淘汰
- 对应平台环境变量缺失时回落到系统临时目录

## 快捷键

`←/→` 上一张/下一张，`Home/End` 首/末，`0` 适应窗口，`1` 1:1，`+/-` 缩放，滚轮以光标为中心缩放，拖拽平移，
`R` 旋转 90°，`Space` 幻灯片，`F11` 全屏，`Esc` 退全屏/停幻灯片，`Ctrl+O` 打开文件。

## 已知限制

- 超大图（>8192px 边）：Windows 上首屏预览、缩略图、编辑预览（≤4096）、区域放大（含全部 EXIF 1..=8 方向映射）与 JPEG/PNG 另存为均走 WIC 低内存缩放/分条带流式路径；非 Windows 平台仍回退 `image` 整图缓冲。
- 编辑预览（裁剪/亮度对比度）为实时 CPU LUT 处理，基于 ≤2048px 预览图。
- macOS/Linux：无 WIC（AVIF/HEIC 不可用），无系统菜单/文件关联集成，已提供三平台 CI/Release 工作流但未做签名与实机 UI 回归。
- HEVC 编码的 HEIC 依赖系统付费扩展或第三方解码，见 `docs/ARCHITECTURE.md` 许可风险。

## 开源许可

本项目采用 MIT / Apache-2.0 双许可（见根目录 [LICENSE-MIT](LICENSE-MIT) 与 [LICENSE-APACHE](LICENSE-APACHE)）。

## 文档

- [竞品对比与需求清单](docs/REQUIREMENTS.md)
- [技术方案与架构说明](docs/ARCHITECTURE.md)
- [P0 验收清单与 P1 路线](docs/P0_ACCEPTANCE.md)
- [发布与下一步执行计划](docs/RELEASE_PLAN.md)
