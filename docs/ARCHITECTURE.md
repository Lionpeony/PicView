# 技术方案与架构说明

## 1. GUI 选型

| 维度 | egui(wgpu) | iced | Tauri 2 | Slint |
|---|---|---|---|---|
| 图像贴图/自绘控制 | 强（Painter/Mesh 直接控制） | 中 | 弱（大图跨 IPC/canvas 卡顿） | 中 |
| 冷启动 | 快 | 快 | 慢（WebView2） | 快 |
| 体积 | ~16MB | ~15MB | 依赖系统 WebView | 小 |
| 跨平台一致性 | 高（自绘，像素一致） | 高 | 中（各平台 WebView 差异） | 高 |
| 许可 | MIT/Apache | MIT/Apache | MIT/Apache | GPLv3/商业（风险） |
| 本机实测 | 窗口可见 248ms 中位 | — | — | — |

**结论：egui + wgpu**。核心查看逻辑全部在 Rust（解码、缓存、调度、绘制数据准备），egui 仅做最后一层绘制，未把查看功能放到脚本层。代价：无原生控件外观；Slint 若日后需要更强原生观感与无障碍可迁移（业务已与渲染解耦）。

## 2. 模块划分

| 模块 | 文件 | 职责 |
|---|---|---|
| 视口数学 | `src/viewport.rs` | 光标锚点缩放、适应窗口、1:1（纯函数 + 单测） |
| 目录与解码池 | `src/browse.rs` | 扫描/排序、统一解码入口、线程池（有界队列+取消+大任务串行锁）、纹理 LRU |
| 磁盘缓存 | `src/cache.rs` | 缩略图 JPEG 缓存，键=路径+大小+mtime，容量配额清除 |
| 平台解码 | `src/wic.rs` | Windows WIC：HEIC/AVIF 解码、**缩放/分条带区域解码**（首屏/缩略图/编辑预览）、**EXIF 方向映射区域放大**、**流式条带另存为（JPEG/PNG）** |
| RAW 预览 | `src/raw.rs` | 纯 Rust 提取 CR2/NEF/ARW/DNG/ORF/RW2/PEF/RAF 最大内嵌 JPEG 预览（TIFF/IFD 跳转 + 结构化回退扫描） |
| EXIF | `src/meta.rs` | 方向解析、像素变换、1..=8 方向矩形逆映射与信息面板摘要（含 RAW） |
| 动图 | `src/anim.rs` | GIF 帧合成（含 Previous 还原）与播放时序 |
| 编辑 | `src/edit.rs` | 非破坏参数（裁剪/亮度/对比度）、预览与全分辨率烘焙 |
| 配置 | `src/config.rs` | TOML 持久化（目录/排序/缩放模式/背景/缓存上限/窗口尺寸/幻灯片） |
| 文件关联 | `src/assoc.rs` | Windows HKCU ProgID、打开方式、默认应用注册 |
| 应用层 | `src/main.rs` | 状态机、面板布局、输入、任务编排、错误提示、两个渲染路径切换 |

## 3. 数据流

```
打开目录 → scan_images(排序) → 可见行 → 解码池(缩略图任务, 可取消)
        → 磁盘缓存命中? 是→读缓存 : 否→解码→降采样→写缓存 → 上传纹理 → 网格绘制
当前图 → WIC 缩放解码(首选，峰值 31.8MB) / 回退 image 整图解码+thumbnail
       → 屏尺寸纹理(≤8192, 邻居预取)
       → 放大超过纹理密度且原生>8192 时(Win): 区域解码线程解可见矩形 → 视口纹理
       → 渲染(UV 网格处理 90° 旋转)
切换图片 → 预取 ±1 → 命中缓存直接显示（目标 <150ms）
```

## 4. 并发与缓存策略

- 解码：`crossbeam-channel` 有界队列(64) + N=核数-1 工作线程；任务带 `AtomicBool` 取消；滚动/切图后旧任务作废。
- **大任务串行锁**：`max_dim>2048` 或文件 >32MB 的任务互斥执行——整图解码瞬时内存可达 GB 级（实测 390MP 单解 ~1.2GB，串行前并发曾冲到 3.3GB）。
- 区域解码线程：独立线程持有 WIC 解码器，按代次（serial）丢弃过期结果，UI 永不阻塞。
- 内存缓存：缩略图 LRU 300 张、大图 LRU 3 张；磁盘缓存默认 200MB（可配），按 mtime 淘汰。
- **解码分层**：首屏预览与缩略图优先走 WIC 缩放解码（`IWICBitmapSourceTransform`，JPEG 原生 DCT 缩放，390MP 实测峰值 31.8MB）；不支持时回退 image crate 整图解码 + `thumbnail`。放大走 WIC 区域解码（20.5MB）。整图解码仅编辑/另存与旋转巨图回退。
- **内存预算**：实测 1000 张目录 178MB、巨图稳态 322MB（含 GPU/驱动分配）、缩放解码峰值 31.8MB；无 GB 级瞬时峰值（编辑巨图除外）。

## 5. 关键依赖（版本见 `Cargo.toml`）

`eframe 0.38 (wgpu)` · `image 0.25`（jpeg/png/webp/bmp/gif/tiff）· `kamadak-exif 0.6` · `gif 0.14` · `rfd 0.18` · `serde/toml` · `crossbeam-channel 0.5`；Windows 专属：`windows 0.62`（WIC/COM）、`winreg 0.56`。

## 6. 平台差异

| 能力 | Windows | macOS | Linux |
|---|---|---|---|
| 主验收 | ✅ 完整 | 可编译 | 可编译 |
| AVIF/HEIC | ✅ WIC | ❌ P1 | ❌ P1 |
| 区域解码大图 | ✅ | ❌ 回退整图缓冲 | ❌ 回退整图缓冲 |
| 文件关联/安装 | ✅ | 未实现 | 未实现 |
| 配置/缓存路径 | `%APPDATA%`/`%LOCALAPPDATA%` | `~/Library/Application Support` / `~/Library/Caches` | `$XDG_CONFIG_HOME` / `$XDG_CACHE_HOME` |

## 7. 许可与合规风险

- `image`/`eframe`/`serde`/`gif` 等：MIT 或 Apache-2.0，可再分发。
- HEIC：HEVC 编解码可能涉及专利池与系统付费扩展；当前仅在 Windows 复用系统解码器，不分发第三方 HEVC 实现。
- 若未来打包 libheif/libde265：需评估 LGPL 动态链接与专利政策，并保持可选插件化。

## 8. 目录结构

```
src/{main,viewport,browse,cache,wic,raw,meta,anim,edit,config,assoc}.rs
assets/{icon.png,icon.ico}
.github/workflows/{ci.yml,release.yml}
docs/{REQUIREMENTS,ARCHITECTURE,P0_ACCEPTANCE,RELEASE_PLAN}.md
LICENSE-MIT / LICENSE-APACHE
run.bat / install.bat / uninstall.bat   # Windows 辅助脚本
```

## 9. 主要接口

```rust
// browse.rs
pub fn scan_images(dir: &Path, key: SortKey, desc: bool) -> Vec<PathBuf>
pub fn load_full(path: &Path) -> Result<image::DynamicImage, String>
pub fn load_native(path: &Path) -> Result<image::DynamicImage, String>
pub fn decode_thumb(path: &Path) -> Result<egui::ColorImage, String>
pub struct Pool { request(kind, idx, path, max_dim), retain(pred), drain(n), clear() }

// cache.rs
pub struct ThumbCache { new(dir, enabled), load(path), store(path, &ColorImage), sweep(max_bytes) }

// wic.rs (Windows)
pub struct RegionDecoder { open(path), size(), copy_region(x, y, w, h) -> RgbaImage }
pub fn decode_scaled(path: &Path, target_long: u32) -> Result<DynamicImage, String>  // 缩放解码

// config.rs
pub struct Config { last_dir, cache_enabled, slide_interval_secs, sort_key, sort_desc,
                    zoom_fit_default, background, cache_limit_mb, window_size }
```

新增格式的最小接入点：在 `browse::decode_any` 增加分支（或实现 `RegionDecoder` 式平台解码器），同步更新 `browse::is_image` 扩展名列表。
