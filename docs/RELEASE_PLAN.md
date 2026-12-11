# 发布与下一步执行计划

> 承接 `P0_ACCEPTANCE.md`。顺序按"发布门槛 → 收尾 → 功能扩展"排列；每项含验收标准，完成即勾选。

## 0. 发布前人工验证（唯一需要用户动手的步骤，约 10 分钟）

| # | 检查项 | 通过标准 | 已知风险 |
|---|---|---|---|
| V1 | WIC 缩放解码颜色 | 普通照片色彩正常，无红蓝互换 | BGR→RGBA 转换仅代码层验证 |
| V2 | 4K 图缩放/平移 | 无明显掉帧卡顿 | 无头环境无法测 60FPS |
| V3 | 连按方向键切图 | 已预取时即点即出（主观 <150ms） | 未插桩实测 |

任一项不通过：先修复再进入第 1 节。

## 1. 发布工程化（预计 0.5–1 天）

| 任务 | 内容 | 验收标准 |
|---|---|---|
| 1.1 许可 | 根目录 `LICENSE-MIT` + `LICENSE-APACHE`；`Cargo.toml` 增加 `license = "MIT OR Apache-2.0"`、`description`、`repository`、`version` 升 1.0.0 | `cargo metadata` 显示双许可 |
| 1.2 CI | `.github/workflows/ci.yml`：三平台矩阵（windows-latest / macos-latest / ubuntu-latest）执行 `cargo test` + `cargo build --release` | 三平台绿；同时兑现跨平台编译承诺、关闭风险 R4 |
| 1.3 Linux 依赖 | ubuntu 安装 `libxkbcommon-dev libwayland-dev libx11-dev`（wgpu/winit 需要） | ubuntu job 通过 |
| 1.4 Release 产物 | `.github/workflows/release.yml`：tag `v*` 触发，Windows 打包 zip（exe + README 摘要），macOS/Linux 附二进制 | 打 tag 产出可下载产物 |
| 1.5 图标 | 生成 `assets/icon.ico`（Windows）/`icon.png`，`ViewportBuilder::with_icon` | 任务栏与 Alt-Tab 显示自定义图标 |

## 2. 收尾：编辑路径的大图内存（预计 0.5–1 天）

查看路径已全部低内存；编辑/另存仍整图解码（GB 级瞬时，风险 R1）。

| 任务 | 验收标准 |
|---|---|
| 2.1 编辑预览改用 WIC 区域解码取图（≤4096） | 编辑巨图时进程峰值 <500MB |
| 2.2 另存为按分块/流式烘焙（JPEG 逐行编码） | 保存 390MP 编辑结果不 OOM，输出正确 |
| 2.3 带 EXIF 旋转巨图的区域放大做方向映射 | 关闭 R2 回退路径 |

## 3. P1 功能（按目标用户择一，2–3 天）

| 方向 | 适用用户 | 主要风险 | 验收标准 |
|---|---|---|---|
| 3.1 非 Windows HEIC/AVIF（libheif 可选插件） | 跨平台用户 | LGPL 动态链接、HEVC 专利 | macOS/Linux 能打开 HEIC 样本 |
| 3.2 RAW 内嵌预览提取 | 摄影师 | 各厂商格式差异 | CR2/NEF/ARW 能秒开预览 |
| 3.3 ICC 色彩管理 | 校色显示器用户 | 需引入 lcms2/moxcms | 支持 ICC 显示器下色彩一致 |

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
