//! PicView —— Stage 2：磁盘缓存、EXIF 方向/信息、GIF 动图、配置记忆。

mod anim;
#[cfg(windows)]
mod assoc;
mod browse;
mod cache;
mod config;
mod edit;
mod meta;
mod raw;
mod viewport;
#[cfg(windows)]
mod wic;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use browse::{Kind, Loaded, Lru, Pool, SortKey, scan_images};
use cache::ThumbCache;
use config::Config;
use edit::EditState;
use eframe::egui;

const ZOOM_LIMITS: (f32, f32) = (0.01, 32.0);
const FIT_MARGIN: f32 = 0.96;
const THUMB_BOX: f32 = 120.0;
const CELL_W: f32 = 140.0;
const CELL_H: f32 = THUMB_BOX + 18.0;
const GAP: f32 = 8.0;
const THUMB_DECODE: u32 = 256;
const THUMB_CACHE: usize = 300;
const FULL_CACHE: usize = 3;
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_app_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
struct LaunchOpts {
    path: Option<PathBuf>,
    slideshow: bool,
    interval_secs: Option<f32>,
    fullscreen: bool,
    sort_key: Option<SortKey>,
    sort_desc: Option<bool>,
    show_help: bool,
    show_version: bool,
}

fn parse_launch_args<I: IntoIterator<Item = String>>(args: I) -> LaunchOpts {
    let mut opts = LaunchOpts::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
            "--slideshow" => opts.slideshow = true,
            "--fullscreen" => opts.fullscreen = true,
            "--desc" => opts.sort_desc = Some(true),
            "--asc" => opts.sort_desc = Some(false),
            "--interval" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<f32>().ok()) {
                    opts.interval_secs = Some(v.clamp(0.5, 30.0));
                }
            }
            "--sort" => {
                if let Some(v) = it.next() {
                    opts.sort_key = Some(SortKey::parse(&v.to_ascii_lowercase()));
                }
            }
            s if s.starts_with("--interval=") => {
                if let Ok(v) = s["--interval=".len()..].parse::<f32>() {
                    opts.interval_secs = Some(v.clamp(0.5, 30.0));
                }
            }
            s if s.starts_with("--sort=") => {
                opts.sort_key = Some(SortKey::parse(&s["--sort=".len()..].to_ascii_lowercase()));
            }
            s if !s.starts_with('-') && opts.path.is_none() => {
                opts.path = Some(PathBuf::from(s));
            }
            _ => {}
        }
    }
    opts
}

fn print_help() {
    println!(
        "PicView {} — 轻量、高速、纯本地 Rust 桌面图片阅读器\n\
用法:\n  picview [选项] [图片或文件夹路径]\n\n\
浏览选项:\n  \
  --slideshow             启动后自动开始幻灯片播放\n  \
  --interval <秒>         幻灯片间隔（0.5–30.0，默认读取配置）\n  \
  --fullscreen            启动时全屏显示\n  \
  --sort <name|size|date> 指定目录排序字段\n  \
  --asc / --desc          指定升序或降序\n  \
  -V, --version           显示版本号\n  \
  -h, --help              显示此帮助\n\n\
工具命令:\n  \
  --bench <目录>          缩略图解码吞吐基准\n  \
  --benchregion <图片>    WIC 区域解码耗时基准（Windows）\n  \
  --benchscale <图片> [长边]  WIC 缩放解码耗时基准（Windows）\n  \
  --register / --unregister   注册或撤销 Windows 文件关联",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> eframe::Result<()> {
    if let Some(flag) = std::env::args().nth(1)
        && flag == "--bench"
    {
        let dir = std::env::args().nth(2).unwrap_or_else(|| ".".to_owned());
        let files = scan_images(Path::new(&dir), SortKey::Name, false);
        if files.is_empty() {
            eprintln!("目录中没有图片: {dir}");
            std::process::exit(1);
        }
        let n = files.len();
        let started = std::time::Instant::now();
        let mut ok = 0usize;
        for f in &files {
            if browse::decode_thumb(f).is_ok() {
                ok += 1;
            }
        }
        let total = started.elapsed().as_secs_f64();
        let cores = std::thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1)
            .max(2);
        println!(
            "解码 {ok}/{n} 张缩略图(≤256px，单线程) 用时 {total:.2}s，平均 {:.1}ms/张",
            total / n as f64 * 1000.0
        );
        println!(
            "1000 张并行估算（{} 线程）≈ {:.2}s（实际首屏只需可见的几十张）",
            cores - 1,
            total / n as f64 * 1000.0 / (cores - 1) as f64
        );
        return Ok(());
    }

    #[cfg(windows)]
    if let Some(flag) = std::env::args().nth(1)
        && flag == "--benchscale"
    {
        let path = std::env::args().nth(2).unwrap_or_default();
        let long: u32 = std::env::args()
            .nth(3)
            .and_then(|s| s.parse().ok())
            .unwrap_or(8192);
        let t = std::time::Instant::now();
        match wic::decode_scaled(Path::new(&path), long) {
            Ok(img) => println!(
                "缩放解码 {}x{} (目标长边 {long}) 用时 {:.1} ms",
                img.width(),
                img.height(),
                t.elapsed().as_secs_f64() * 1000.0
            ),
            Err(e) => eprintln!("失败: {e}"),
        }
        return Ok(());
    }

    #[cfg(windows)]
    if let Some(flag) = std::env::args().nth(1)
        && flag == "--benchregion"
    {
        let path = std::env::args().nth(2).unwrap_or_default();
        match wic::RegionDecoder::open(Path::new(&path)) {
            Ok(rd) => {
                let (w, h) = rd.size();
                println!("图像 {w}x{h}");
                for i in 0..5u32 {
                    let rw = 1600.min(w);
                    let rh = 900.min(h);
                    let x = ((w - rw) as f32 * (i as f32 * 0.21)).min((w - rw) as f32) as u32;
                    let y = ((h - rh) as f32 * (i as f32 * 0.21)).min((h - rh) as f32) as u32;
                    let t = std::time::Instant::now();
                    match rd.copy_region(x, y, rw, rh) {
                        Ok(_) => println!(
                            "区域 {x},{y} {rw}x{rh}: {:.1} ms",
                            t.elapsed().as_secs_f64() * 1000.0
                        ),
                        Err(e) => println!("ERR {e}"),
                    }
                }
            }
            Err(e) => eprintln!("打开失败: {e}"),
        }
        return Ok(());
    }

    #[cfg(windows)]
    if let Some(flag) = std::env::args().nth(1) {
        match flag.as_str() {
            "--register" => {
                if let Err(e) = assoc::register() {
                    eprintln!("注册失败: {e}");
                    std::process::exit(1);
                }
                println!("已注册文件关联。可在「设置 → 默认应用」中把 PicView 设为默认。");
                return Ok(());
            }
            "--unregister" => {
                if let Err(e) = assoc::unregister() {
                    eprintln!("撤销注册失败: {e}");
                    std::process::exit(1);
                }
                println!("已撤销文件关联。");
                return Ok(());
            }
            _ => {}
        }
    }

    let launch = parse_launch_args(std::env::args().skip(1));
    if launch.show_help {
        print_help();
        return Ok(());
    }
    if launch.show_version {
        println!("PicView {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let win = Config::load()
        .window_size
        .map(|[w, h]| [w.max(480.0), h.max(360.0)])
        .unwrap_or([1400.0, 900.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(win)
        .with_title("PicView");
    if launch.fullscreen {
        viewport = viewport.with_fullscreen(true);
    }
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "PicView",
        options,
        Box::new(move |cc| Ok(Box::new(PicViewer::new(cc, launch)))),
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
struct RegionJob {
    serial: u64,
    path: PathBuf,
    rect: [u32; 4],
    orientation: u32,
    tw: u32,
    th: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
struct RegionDone {
    serial: u64,
    rect: [u32; 4],
    image: Result<egui::ColorImage, String>,
}

/// 区域解码线程：持有 WIC 解码器，按需解一块矩形，避免整图缓冲。
#[cfg(windows)]
fn spawn_region_worker(
    rx: std::sync::mpsc::Receiver<RegionJob>,
    tx: std::sync::mpsc::Sender<RegionDone>,
) {
    std::thread::spawn(move || {
        let mut dec: Option<(PathBuf, wic::RegionDecoder)> = None;
        while let Ok(job) = rx.recv() {
            if dec.as_ref().is_none_or(|(p, _)| p != &job.path) {
                dec = wic::RegionDecoder::open(&job.path)
                    .ok()
                    .map(|d| (job.path.clone(), d));
            }
            let image = match &dec {
                None => Err("区域解码器不可用".to_owned()),
                Some((_, d)) => d
                    .decode_viewport_region(job.rect, job.orientation, job.tw, job.th)
                    .map(|out| {
                        egui::ColorImage::from_rgba_unmultiplied(
                            [job.tw as usize, job.th as usize],
                            out.as_raw(),
                        )
                    }),
            };
            if tx
                .send(RegionDone {
                    serial: job.serial,
                    rect: job.rect,
                    image,
                })
                .is_err()
            {
                return;
            }
        }
    });
}

struct PicViewer {
    dir: Option<PathBuf>,
    files: Vec<PathBuf>,
    sel: Option<usize>,
    pool: Pool,
    thumbs: Lru<egui::TextureHandle>,
    fulls: Lru<egui::TextureHandle>,
    thumb_failed: HashSet<usize>,
    full_failed: HashSet<usize>,
    hi_attempted: HashSet<usize>,
    last_tex_dims: Option<(usize, usize)>,
    native: Option<(usize, image::DynamicImage)>,
    region_tx: Option<std::sync::mpsc::Sender<RegionJob>>,
    region_rx: Option<std::sync::mpsc::Receiver<RegionDone>>,
    region_gen: u64,
    region_pending: bool,
    region_rect: Option<[u32; 4]>,
    region_unavailable: bool,
    vp: Option<egui::TextureHandle>,
    vp_key: Option<(usize, [u32; 4], u32, u32)>,
    visible_thumbs: Option<(usize, usize)>,
    zoom: f32,
    offset: egui::Vec2,
    fit: bool,
    fullscreen: bool,
    want_one_to_one: bool,
    scroll_to_sel: bool,
    win_saved_at: f64,
    rotation: u8,
    slideshow: bool,
    slide_elapsed: f32,
    cfg: Config,
    anim: Option<anim::Animation>,
    anim_idx: Option<usize>,
    anim_tex: Option<egui::TextureHandle>,
    info: Option<(usize, Vec<(String, String)>)>,
    show_info: bool,
    editing: bool,
    edit: EditState,
    edit_undo: Vec<EditState>,
    edit_redo: Vec<EditState>,
    preview: Option<egui::TextureHandle>,
    preview_src: Option<(usize, egui::ColorImage)>,
    preview_key: Option<(usize, EditState, u8)>,
    crop_armed: bool,
    crop_drag: Option<(egui::Pos2, egui::Pos2)>,
    notice: Option<String>,
    error: Option<String>,
}

impl PicViewer {
    fn new(_cc: &eframe::CreationContext<'_>, launch: LaunchOpts) -> Self {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1))
            .unwrap_or(1)
            .clamp(1, 8);
        let mut cfg = Config::load();
        if let Some(secs) = launch.interval_secs {
            cfg.slide_interval_secs = secs;
        }
        if let Some(k) = launch.sort_key {
            cfg.sort_key = k.as_str().to_owned();
        }
        if let Some(desc) = launch.sort_desc {
            cfg.sort_desc = desc;
        }
        let cache_limit = cfg.cache_limit_mb.saturating_mul(1024 * 1024);
        let cache = Arc::new(ThumbCache::new(config::cache_dir(), cfg.cache_enabled));
        {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || cache.sweep(cache_limit));
        }
        #[cfg(windows)]
        let (region_tx, region_rx) = {
            let (jtx, jrx) = std::sync::mpsc::channel();
            let (dtx, drx) = std::sync::mpsc::channel();
            spawn_region_worker(jrx, dtx);
            (Some(jtx), Some(drx))
        };
        #[cfg(not(windows))]
        let (region_tx, region_rx) = (None, None);
        let mut app = Self {
            dir: None,
            files: Vec::new(),
            sel: None,
            pool: Pool::new(workers, cache),
            thumbs: Lru::new(THUMB_CACHE),
            fulls: Lru::new(FULL_CACHE),
            thumb_failed: HashSet::new(),
            full_failed: HashSet::new(),
            hi_attempted: HashSet::new(),
            last_tex_dims: None,
            native: None,
            region_tx,
            region_rx,
            region_gen: 0,
            region_pending: false,
            region_rect: None,
            region_unavailable: false,
            vp: None,
            vp_key: None,
            visible_thumbs: None,
            zoom: 1.0,
            offset: egui::Vec2::ZERO,
            fit: true,
            fullscreen: false,
            want_one_to_one: false,
            scroll_to_sel: false,
            win_saved_at: 0.0,
            rotation: 0,
            slideshow: false,
            slide_elapsed: 0.0,
            anim: None,
            anim_idx: None,
            anim_tex: None,
            info: None,
            show_info: false,
            editing: false,
            edit: EditState::default(),
            edit_undo: Vec::new(),
            edit_redo: Vec::new(),
            preview: None,
            preview_src: None,
            preview_key: None,
            crop_armed: false,
            crop_drag: None,
            notice: None,
            cfg,
            error: None,
        };
        if let Some(p) = launch.path {
            if p.is_dir() {
                app.open_dir(p);
            } else if p.is_file() && browse::is_image(&p) {
                app.open_path(p);
            }
        } else if let Some(dir) = app.cfg.last_dir.clone()
            && dir.is_dir()
        {
            app.open_dir(dir);
        }
        app.fullscreen = launch.fullscreen;
        if launch.slideshow && !app.files.is_empty() {
            app.slideshow = true;
            app.slide_elapsed = 0.0;
        }
        app
    }

    fn reset_caches(&mut self) {
        self.pool.clear();
        self.thumbs.clear();
        self.fulls.clear();
        self.thumb_failed.clear();
        self.full_failed.clear();
        self.hi_attempted.clear();
        self.last_tex_dims = None;
        self.native = None;
        self.reset_region();
        self.visible_thumbs = None;
        self.anim = None;
        self.anim_idx = None;
        self.anim_tex = None;
        self.info = None;
        self.fit = true;
        self.rotation = 0;
        self.slideshow = false;
        self.slide_elapsed = 0.0;
        self.reset_edit();
        self.error = None;
    }

    fn reset_edit(&mut self) {
        self.editing = false;
        self.edit = EditState::default();
        self.edit_undo.clear();
        self.edit_redo.clear();
        self.preview = None;
        self.preview_src = None;
        self.preview_key = None;
        self.crop_armed = false;
        self.crop_drag = None;
        self.notice = None;
    }

    fn reset_region(&mut self) {
        self.region_gen = self.region_gen.wrapping_add(1);
        self.region_pending = false;
        self.region_rect = None;
        self.region_unavailable = false;
        self.vp = None;
        self.vp_key = None;
    }

    fn push_undo(&mut self) {
        self.edit_undo.push(self.edit.clone());
        if self.edit_undo.len() > 50 {
            self.edit_undo.remove(0);
        }
        self.edit_redo.clear();
    }

    fn undo(&mut self) {
        if let Some(prev) = self.edit_undo.pop() {
            self.edit_redo.push(self.edit.clone());
            self.edit = prev;
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.edit_redo.pop() {
            self.edit_undo.push(self.edit.clone());
            self.edit = next;
        }
    }

    fn save_as(&mut self, ctx: &egui::Context) {
        let Some(sel) = self.sel else { return };
        let Some(src) = self.files.get(sel) else { return };
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".to_owned());
        let Some(out) = rfd::FileDialog::new()
            .set_file_name(format!("{stem}_edited.jpg"))
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("PNG", &["png"])
            .save_file()
        else {
            return;
        };
        let result = (|| -> Result<String, String> {
            #[cfg(windows)]
            let streamed =
                wic::save_edited_streaming(src, &out, &self.edit, self.rotation).is_ok();
            #[cfg(not(windows))]
            let streamed = false;

            if !streamed {
                let img = browse::load_full(src)?;
                let baked = edit::apply_full(img, &self.edit, self.rotation);
                let ext = out
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(ext.as_str(), "jpg" | "jpeg") {
                    image::DynamicImage::ImageRgb8(baked.to_rgb8())
                        .save(&out)
                        .map_err(|e| format!("保存失败: {e}"))?;
                } else {
                    baked.save(&out).map_err(|e| format!("保存失败: {e}"))?;
                }
            }
            Ok(out
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default())
        })();
        match result {
            Ok(name) => {
                self.error = None;
                self.notice = Some(format!("已保存: {name}"));
            }
            Err(e) => {
                self.notice = None;
                self.error = Some(e);
            }
        }
        ctx.request_repaint();
    }

    fn apply_dir(&mut self, dir: PathBuf, files: Vec<PathBuf>, sel: Option<usize>) {
        self.reset_caches();
        self.files = files;
        if self.files.is_empty() {
            self.error = Some(format!("{} 中没有支持的图片", dir.display()));
            self.sel = None;
        } else {
            self.sel = Some(sel.unwrap_or(0).min(self.files.len() - 1));
            self.scroll_to_sel = true;
            self.fit = self.cfg.zoom_fit_default;
            self.want_one_to_one = !self.cfg.zoom_fit_default;
        }
        self.dir = Some(dir.clone());
        self.cfg.last_dir = Some(dir);
        self.cfg.save();
    }

    fn open_dir(&mut self, dir: PathBuf) {
        let files = scan_images(&dir, self.sort_key(), self.cfg.sort_desc);
        self.apply_dir(dir, files, Some(0));
    }

    fn open_path(&mut self, path: PathBuf) {
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let files = scan_images(&dir, self.sort_key(), self.cfg.sort_desc);
        let sel = files.iter().position(|p| *p == path);
        self.apply_dir(dir, files, sel);
        let idx = self.sel.unwrap_or(0);
        if self.files.get(idx) != Some(&path) {
            // 目录扫描没包含它（如扩展名不支持）：退化为单张打开
            self.files = vec![path];
            self.sel = Some(0);
        }
    }

    fn sort_key(&self) -> SortKey {
        SortKey::parse(&self.cfg.sort_key)
    }

    fn resort(&mut self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let cur = self.sel.and_then(|i| self.files.get(i)).cloned();
        let files = scan_images(&dir, self.sort_key(), self.cfg.sort_desc);
        let sel = cur
            .and_then(|p| files.iter().position(|f| *f == p))
            .or(if files.is_empty() { None } else { Some(0) });
        self.apply_dir(dir, files, sel);
    }

    fn bg(&self) -> egui::Color32 {
        match self.cfg.background.as_str() {
            "black" => egui::Color32::from_rgb(8, 8, 8),
            "light" => egui::Color32::from_rgb(205, 205, 205),
            _ => egui::Color32::from_rgb(24, 24, 24),
        }
    }

    fn select_index(&mut self, idx: Option<usize>) {
        self.sel = idx;
        self.fit = true;
        self.scroll_to_sel = true;
        self.rotation = 0;
        self.info = None;
        self.last_tex_dims = None;
        self.hi_attempted.clear();
        self.reset_region();
        self.reset_edit();
    }

    fn slide_advance(&mut self) {
        let len = self.files.len();
        if len == 0 {
            return;
        }
        let next = (self.sel.unwrap_or(0) + 1) % len;
        self.sel = Some(next);
        self.fit = true;
        self.scroll_to_sel = true;
        self.rotation = 0;
        self.info = None;
        self.last_tex_dims = None;
        self.hi_attempted.clear();
        self.reset_region();
        self.reset_edit();
    }

    fn step(&mut self, delta: isize) {
        let len = self.files.len();
        if len == 0 {
            return;
        }
        let cur = self.sel.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, len as isize - 1) as usize;
        self.select_index(Some(next));
    }

    fn current_is_gif(&self) -> bool {
        self.sel
            .and_then(|i| self.files.get(i))
            .and_then(|p| p.extension())
            .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
    }

    fn open_dialog(&mut self, ctx: &egui::Context, folder: bool) {
        let dialog = rfd::FileDialog::new();
        if folder {
            if let Some(p) = dialog.pick_folder() {
                self.open_dir(p);
            }
        } else {
            let picked = dialog
                .add_filter(
                    "图片",
                    &[
                        "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "avif", "heic",
                        "heif", "cr2", "nef", "arw", "dng", "orf", "rw2", "pef", "raf",
                    ],
                )
                .pick_file();
            if let Some(p) = picked {
                self.open_path(p);
            }
        }
        ctx.request_repaint();
    }

    fn upload(&mut self, ctx: &egui::Context, item: Loaded) {
        match item.image {
            Ok(color) => {
                let tex = ctx.load_texture(
                    format!("{:?}-{}", item.kind, item.idx),
                    color,
                    egui::TextureOptions::LINEAR,
                );
                match item.kind {
                    Kind::Thumb => self.thumbs.put(item.idx, tex),
                    Kind::Full => self.fulls.put(item.idx, tex),
                }
            }
            Err(e) => {
                match item.kind {
                    Kind::Thumb => _ = self.thumb_failed.insert(item.idx),
                    Kind::Full => _ = self.full_failed.insert(item.idx),
                }
                if matches!(item.kind, Kind::Full) {
                    self.error = Some(e);
                }
            }
        }
    }
}

impl eframe::App for PicViewer {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // 记忆窗口尺寸（全屏时不记录），最多每 5 秒落一次盘
        if !self.fullscreen {
            let win = ui.max_rect().size();
            if win.x > 200.0 && win.y > 150.0 {
                let now = ctx.input(|i| i.time);
                let changed = self
                    .cfg
                    .window_size
                    .map(|[w, h]| (w - win.x).abs() > 2.0 || (h - win.y).abs() > 2.0)
                    .unwrap_or(true);
                if changed && now - self.win_saved_at > 5.0 {
                    self.cfg.window_size = Some([win.x, win.y]);
                    self.cfg.save();
                    self.win_saved_at = now;
                }
            }
        }

        // 拖拽：图片 → 打开；目录 → 浏览
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(p) = dropped.iter().map(|f| f.path().to_path_buf()).next() {
            if p.is_dir() {
                self.open_dir(p);
            } else {
                self.open_path(p);
            }
        }

        // 快捷键
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::O)) {
            self.open_dialog(&ctx, false);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.fullscreen {
                self.fullscreen = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            } else {
                self.slideshow = false;
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::R)) {
            self.rotation = (self.rotation + 1) % 4;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Space)) && !self.files.is_empty() {
            self.slideshow = !self.slideshow;
            self.slide_elapsed = 0.0;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            self.step(1);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            self.step(-1);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Home)) && !self.files.is_empty() {
            self.select_index(Some(0));
        }
        if ctx.input(|i| i.key_pressed(egui::Key::End)) && !self.files.is_empty() {
            self.select_index(Some(self.files.len() - 1));
        }

        // 幻灯片推进
        if self.slideshow {
            let dt = ctx.input(|i| i.stable_dt);
            self.slide_elapsed += dt;
            if self.slide_elapsed >= self.cfg.slide_interval_secs.max(0.5) {
                self.slide_elapsed = 0.0;
                self.slide_advance();
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        // 工具栏
        egui::Panel::top("bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("打开文件 (Ctrl+O)").clicked() {
                    self.open_dialog(&ctx, false);
                }
                if ui.button("打开文件夹").clicked() {
                    self.open_dialog(&ctx, true);
                }
                ui.separator();
                if ui.button("◀").clicked() {
                    self.step(-1);
                }
                if ui.button("▶").clicked() {
                    self.step(1);
                }
                if ui.button("适应窗口 (0)").clicked() {
                    self.fit = true;
                    self.cfg.zoom_fit_default = true;
                    self.cfg.save();
                }
                if ui.button("1:1 (1)").clicked() {
                    self.want_one_to_one = true;
                    self.cfg.zoom_fit_default = false;
                    self.cfg.save();
                }
                if ui.button("全屏 (F11)").clicked() {
                    self.fullscreen = !self.fullscreen;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                }
                if ui.button("旋转 (R)").clicked() {
                    self.rotation = (self.rotation + 1) % 4;
                }
                let slide_label = if self.slideshow {
                    "停止幻灯片 (Space)"
                } else {
                    "幻灯片 (Space)"
                };
                if ui.button(slide_label).clicked() {
                    self.slideshow = !self.slideshow;
                    self.slide_elapsed = 0.0;
                }
                ui.add(
                    egui::DragValue::new(&mut self.cfg.slide_interval_secs)
                        .range(0.5..=30.0)
                        .speed(0.1)
                        .suffix(" 秒"),
                );
                ui.separator();
                let prev_sort = self.sort_key();
                let curr_desc = self.cfg.sort_desc;
                egui::ComboBox::from_id_salt("sort")
                    .selected_text(match prev_sort {
                        SortKey::Name => "按名称",
                        SortKey::Size => "按大小",
                        SortKey::Date => "按日期",
                    })
                    .show_ui(ui, |ui| {
                        for (k, label) in [
                            (SortKey::Name, "按名称"),
                            (SortKey::Size, "按大小"),
                            (SortKey::Date, "按日期"),
                        ] {
                            if ui.selectable_label(prev_sort == k, label).clicked() {
                                self.cfg.sort_key = k.as_str().to_owned();
                                self.cfg.save();
                            }
                        }
                    });
                if ui.button(if curr_desc { "降序 ↓" } else { "升序 ↑" }).clicked() {
                    self.cfg.sort_desc = !curr_desc;
                    self.cfg.save();
                }
                if self.sort_key() != prev_sort || self.cfg.sort_desc != curr_desc {
                    self.resort();
                }
                if ui.button("背景").clicked() {
                    self.cfg.background = match self.cfg.background.as_str() {
                        "dark" => "black",
                        "black" => "light",
                        _ => "dark",
                    }
                    .to_owned();
                    self.cfg.save();
                }
                ui.toggle_value(&mut self.editing, "编辑");
                ui.toggle_value(&mut self.show_info, "信息");
                ui.separator();
                let name = self
                    .sel
                    .and_then(|i| self.files.get(i))
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "未打开文件".to_owned());
                ui.label(name);
                if let Some(i) = self.sel {
                    ui.weak(format!("{}/{}", i + 1, self.files.len()));
                }
            });
        });

        if let Some(err) = self.error.clone() {
            egui::Panel::bottom("err").show(ui, |ui| {
                ui.colored_label(egui::Color32::RED, err);
            });
        }
        if let Some(note) = self.notice.clone() {
            egui::Panel::bottom("notice").show(ui, |ui| {
                ui.colored_label(egui::Color32::from_rgb(90, 170, 90), note);
            });
        }

        // 编辑工具条
        if self.editing && self.sel.is_some() {
            egui::Panel::bottom("edit_bar").show(ui, |ui| {
                ui.horizontal(|ui| {
                    let b = ui.add(
                        egui::Slider::new(&mut self.edit.brightness, -100.0..=100.0)
                            .text("亮度"),
                    );
                    let c = ui.add(
                        egui::Slider::new(&mut self.edit.contrast, 0.2..=2.0).text("对比度"),
                    );
                    if b.drag_started() || c.drag_started() {
                        self.push_undo();
                    }
                    ui.separator();
                    ui.toggle_value(&mut self.crop_armed, "拖拽裁剪");
                    if ui.button("清除裁剪").clicked() {
                        self.push_undo();
                        self.edit.crop = None;
                    }
                    if ui
                        .add_enabled(!self.edit_undo.is_empty(), egui::Button::new("撤销"))
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(!self.edit_redo.is_empty(), egui::Button::new("重做"))
                        .clicked()
                    {
                        self.redo();
                    }
                    if ui.button("另存为…").clicked() {
                        self.save_as(&ctx);
                    }
                });
            });
        }

        // 信息面板（须在 CentralPanel 之前）
        if self.show_info
            && let Some(sel) = self.sel
            && let Some(path) = self.files.get(sel)
        {
            if self.info.as_ref().map(|(i, _)| *i) != Some(sel) {
                let (mut w, mut h) = browse::image_dimensions(path).unwrap_or((0, 0));
                if meta::orientation(path) >= 5 {
                    std::mem::swap(&mut w, &mut h);
                }
                self.info = Some((sel, meta::summary(path, w, h)));
            }
            egui::Panel::right("info")
                .resizable(true)
                .default_size(260.0)
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    if let Some((_, rows)) = &self.info {
                        egui::Grid::new("info_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                for (k, v) in rows {
                                    ui.weak(k);
                                    ui.label(v);
                                    ui.end_row();
                                }
                            });
                    }
                });
        }

        // 左侧缩略图网格（虚拟化：只解可见行）
        egui::Panel::left("grid")
            .resizable(true)
            .default_size(420.0)
            .frame(egui::Frame::NONE.fill(self.bg()))
            .show(ui, |ui| {
                if self.files.is_empty() {
                    ui.add_space(8.0);
                    ui.weak("拖入图片 / 文件夹，或用工具栏打开");
                    self.visible_thumbs = None;
                    return;
                }
                ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
                let avail = ui.available_width();
                let cols = (((avail + GAP) / (CELL_W + GAP)).floor() as usize).max(1);
                let rows = self.files.len().div_ceil(cols);
                let mut want_thumbs: Vec<usize> = Vec::new();
                let mut clicked: Option<usize> = None;

                egui::ScrollArea::vertical().show_rows(ui, CELL_H, rows, |ui, row_range| {
                    for row in row_range.clone() {
                        ui.horizontal(|ui| {
                            for col in 0..cols {
                                let idx = row * cols + col;
                                if idx >= self.files.len() {
                                    break;
                                }
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(CELL_W, CELL_H),
                                    egui::Sense::click(),
                                );
                                let painter = ui.painter();
                                let selected = self.sel == Some(idx);
                                painter.rect_filled(
                                    rect,
                                    3.0,
                                    if selected {
                                        egui::Color32::from_rgb(45, 90, 150)
                                    } else if resp.hovered() {
                                        egui::Color32::from_rgb(38, 38, 38)
                                    } else {
                                        egui::Color32::from_rgb(26, 26, 26)
                                    },
                                );
                                let box_rect = egui::Rect::from_min_size(
                                    rect.min + egui::vec2((CELL_W - THUMB_BOX) / 2.0, 2.0),
                                    egui::vec2(THUMB_BOX, THUMB_BOX),
                                );
                                if let Some(tex) = self.thumbs.get(idx) {
                                    painter.image(
                                        tex.id(),
                                        box_rect,
                                        egui::Rect::from_min_max(
                                            egui::pos2(0.0, 0.0),
                                            egui::pos2(1.0, 1.0),
                                        ),
                                        egui::Color32::WHITE,
                                    );
                                } else {
                                    painter.rect_filled(
                                        box_rect,
                                        2.0,
                                        egui::Color32::from_gray(40),
                                    );
                                    if self.thumb_failed.contains(&idx) {
                                        painter.text(
                                            box_rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            "×",
                                            egui::FontId::proportional(28.0),
                                            egui::Color32::from_rgb(180, 80, 80),
                                        );
                                    }
                                    want_thumbs.push(idx);
                                }
                                let label = short_name(
                                    self.files[idx]
                                        .file_name()
                                        .map(|s| s.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                );
                                painter.text(
                                    egui::pos2(rect.center().x, rect.bottom() - 8.0),
                                    egui::Align2::CENTER_BOTTOM,
                                    label,
                                    egui::FontId::proportional(11.0),
                                    egui::Color32::from_gray(170),
                                );
                                if resp.clicked() {
                                    clicked = Some(idx);
                                }
                            }
                        });
                    }

                    if self.scroll_to_sel
                        && let Some(sel) = self.sel
                    {
                        let row = sel / cols;
                        let origin = ui.min_rect().min;
                        let target = egui::Rect::from_min_size(
                            origin + egui::vec2(0.0, row as f32 * (CELL_H + GAP)),
                            egui::vec2(1.0, CELL_H),
                        );
                        ui.scroll_to_rect(target, Some(egui::Align::Center));
                    }

                    let first = row_range.start * cols;
                    let last = (row_range.end * cols).min(self.files.len());
                    self.visible_thumbs = Some((first, last));
                });
                self.scroll_to_sel = false;

                for idx in want_thumbs {
                    let path = self.files[idx].clone();
                    self.pool.request(Kind::Thumb, idx, &path, THUMB_DECODE);
                }
                if let Some(idx) = clicked {
                    self.select_index(Some(idx));
                }
            });

        // 主视图
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.bg()))
            .show(ui, |ui| {
                let available = ui.available_size();
                let (rect, response) =
                    ui.allocate_exact_size(available, egui::Sense::click_and_drag());
                let painter = ui.painter_at(rect);
                let Some(sel) = self.sel else {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "拖入图片，或 Ctrl+O 打开",
                        egui::FontId::proportional(20.0),
                        egui::Color32::GRAY,
                    );
                    return;
                };

                // 编辑预览：优先 WIC 区域/缩放解码（≤4096，默认 2048）并渲染参数
                if self.editing {
                    if self.preview_src.as_ref().map(|(i, _)| *i) != Some(sel) {
                        self.preview_src = self
                            .files
                            .get(sel)
                            .and_then(|p| browse::decode_preview(p).ok())
                            .map(|ci| (sel, ci));
                        self.preview_key = None;
                    }
                    let key = (sel, self.edit.clone(), self.rotation);
                    if self.preview_key.as_ref() != Some(&key) {
                        if let Some((_, src)) = &self.preview_src {
                            let ci = edit::apply_preview(src, &self.edit, self.rotation);
                            match &mut self.preview {
                                Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                                None => {
                                    self.preview = Some(ui.ctx().load_texture(
                                        "edit_preview",
                                        ci,
                                        egui::TextureOptions::LINEAR,
                                    ));
                                }
                            }
                            self.preview_key = Some(key);
                        }
                    }
                }

                // 当前图按原生分辨率（≤8192）解码保证放大清晰；邻居按屏尺寸快速预取
                if !self.editing {
                    let screen_dim = ((rect.width().max(rect.height())
                        * ui.ctx().pixels_per_point()
                        * 2.0)
                        .ceil() as u32)
                        .clamp(1024, 8192);
                    let sel_target = self
                        .files
                        .get(sel)
                        .and_then(|p| browse::image_dimensions(p))
                        .map(|(w, h)| {
                            let native = w.max(h) as u32;
                            // 超纹理上限的巨图：首屏只要屏尺寸（WIC 会取 1/2、1/4 档），放大靠区域解码
                            if native > 8192 {
                                screen_dim
                            } else {
                                native.min(8192)
                            }
                        })
                        .unwrap_or(screen_dim);
                    let lo = sel.saturating_sub(1);
                    let hi = (sel + 1).min(self.files.len() - 1);
                    for i in lo..=hi {
                        if self.full_failed.contains(&i) {
                            continue;
                        }
                        let want = if i == sel { sel_target } else { screen_dim };
                        let have = self
                            .fulls
                            .get(i)
                            .map(|t| t.resolution()[0].max(t.resolution()[1]) as u32);
                        match have {
                            None => {
                                let path = self.files[i].clone();
                                self.pool.request(Kind::Full, i, &path, want);
                            }
                            Some(c) if i == sel && c + 64 < want => {
                                // 升档只尝试一次，避免失败/取消后无限重试
                                if self.hi_attempted.insert(i) {
                                    let path = self.files[i].clone();
                                    self.pool.request(Kind::Full, i, &path, want);
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // GIF：加载并推进动画
                let is_gif = self.current_is_gif();
                if is_gif && self.anim_idx != self.sel {
                    self.anim_idx = self.sel;
                    self.anim = self.files.get(sel).and_then(|p| anim::Animation::load(p));
                    self.anim_tex = None;
                }
                if let Some(a) = &mut self.anim {
                    let dt = Duration::from_secs_f32(ui.ctx().input(|i| i.stable_dt));
                    if a.advance(dt) {
                        match &mut self.anim_tex {
                            Some(tex) => tex.set(a.frame().clone(), egui::TextureOptions::LINEAR),
                            None => {
                                self.anim_tex = Some(ui.ctx().load_texture(
                                    "anim",
                                    a.frame().clone(),
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                    ui.ctx().request_repaint_after(a.frame_delay());
                }

                if ui.ctx().input(|i| i.key_pressed(egui::Key::Num0)) {
                    self.fit = true;
                    self.cfg.zoom_fit_default = true;
                    self.cfg.save();
                }
                if ui.ctx().input(|i| i.key_pressed(egui::Key::Num1)) {
                    self.want_one_to_one = true;
                    self.cfg.zoom_fit_default = false;
                    self.cfg.save();
                }
                let zoom_key = ui.ctx().input(|i| {
                    if i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals) {
                        Some(1.25_f32)
                    } else if i.key_pressed(egui::Key::Minus) {
                        Some(0.8_f32)
                    } else {
                        None
                    }
                });

                let tex = if self.editing {
                    self.preview.clone()
                } else if is_gif {
                    self.anim_tex
                        .clone()
                        .or_else(|| self.fulls.get(sel).cloned())
                } else {
                    self.fulls.get(sel).cloned()
                };
                let Some(tex) = tex else {
                    let msg = if self.full_failed.contains(&sel) {
                        "无法解码该图片"
                    } else {
                        "加载中…"
                    };
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        msg,
                        egui::FontId::proportional(18.0),
                        egui::Color32::GRAY,
                    );
                    return;
                };

                let tex_dims = (tex.resolution()[0], tex.resolution()[1]);
                // 纹理从小档升级到高清档时，按比例修正平移，保持视野不跳
                if !self.fit
                    && let Some((pw, ph)) = self.last_tex_dims
                    && (pw, ph) != tex_dims
                    && pw > 0
                    && ph > 0
                {
                    self.offset.x *= tex_dims.0 as f32 / pw as f32;
                    self.offset.y *= tex_dims.1 as f32 / ph as f32;
                }
                self.last_tex_dims = Some(tex_dims);

                // 编辑模式下旋转已烘焙进预览纹理
                let rot = if self.editing { 0 } else { self.rotation };

                // 几何基准优先用原生尺寸：高清纹理与视口渲染之间切换无跳变
                let sel_orient = self
                    .files
                    .get(sel)
                    .map(|p| meta::orientation(p))
                    .unwrap_or(1);
                let native = if !self.editing && !is_gif && rot == 0 {
                    self.files
                        .get(sel)
                        .and_then(|p| browse::image_dimensions(p))
                        .map(|(w, h)| meta::oriented_dims(w, h, sel_orient))
                } else {
                    None
                };
                let img = native
                    .map(|(w, h)| (w as f32, h as f32))
                    .unwrap_or((tex.resolution()[0] as f32, tex.resolution()[1] as f32));
                let (dw, dh) = if rot % 2 == 0 {
                    img
                } else {
                    (img.1, img.0)
                };
                let canvas = (rect.width(), rect.height());

                if self.want_one_to_one {
                    self.want_one_to_one = false;
                    let v = viewport::one_to_one(
                        canvas,
                        (dw, dh),
                        ui.ctx().pixels_per_point(),
                        ZOOM_LIMITS,
                    );
                    self.zoom = v.zoom;
                    self.offset = egui::vec2(v.offset.0, v.offset.1);
                    self.fit = false;
                }

                if self.fit {
                    let v = viewport::fit_view(canvas, (dw, dh), ZOOM_LIMITS, FIT_MARGIN);
                    self.zoom = v.zoom;
                    self.offset = egui::vec2(v.offset.0, v.offset.1);
                    // 适应窗口时不保留原生像素缓冲/区域纹理，释放内存
                    self.native = None;
                    self.vp = None;
                    self.vp_key = None;
                    self.region_rect = None;
                    ui.ctx().request_repaint();
                }

                if let Some(factor) = zoom_key {
                    let center = rect.center();
                    let v = viewport::zoom_about(
                        (center.x, center.y),
                        (rect.min.x, rect.min.y),
                        viewport::View {
                            zoom: self.zoom,
                            offset: (self.offset.x, self.offset.y),
                        },
                        factor,
                        ZOOM_LIMITS,
                    );
                    self.zoom = v.zoom;
                    self.offset = egui::vec2(v.offset.0, v.offset.1);
                    self.fit = false;
                }

                if response.hovered() {
                    let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
                    if scroll != 0.0 {
                        let cursor = response.hover_pos().unwrap_or(rect.center());
                        let v = viewport::zoom_about(
                            (cursor.x, cursor.y),
                            (rect.min.x, rect.min.y),
                            viewport::View {
                                zoom: self.zoom,
                                offset: (self.offset.x, self.offset.y),
                            },
                            (scroll * 0.0025).exp(),
                            ZOOM_LIMITS,
                        );
                        self.zoom = v.zoom;
                        self.offset = egui::vec2(v.offset.0, v.offset.1);
                        self.fit = false;
                    }
                }

                let image_rect = egui::Rect::from_min_size(
                    rect.min + self.offset,
                    egui::vec2(dw * self.zoom, dh * self.zoom),
                );

                // 裁剪框：拖拽定义（仅在编辑模式的裁剪状态下接管拖拽）
                if self.editing && self.crop_armed {
                    if response.drag_started() {
                        if let Some(p) = response.interact_pointer_pos() {
                            self.crop_drag = Some((p, p));
                        }
                    } else if response.dragged() {
                        if let Some((s, _)) = self.crop_drag
                            && let Some(p) = response.interact_pointer_pos()
                        {
                            self.crop_drag = Some((s, p));
                        }
                    } else if response.drag_stopped() {
                        if let Some((s, e)) = self.crop_drag.take() {
                            let sel_rect = egui::Rect::from_two_pos(s, e).intersect(image_rect);
                            if sel_rect.width() > 4.0
                                && sel_rect.height() > 4.0
                                && image_rect.width() > 0.0
                                && image_rect.height() > 0.0
                            {
                                let rel = [
                                    (sel_rect.left() - image_rect.left()) / image_rect.width(),
                                    (sel_rect.top() - image_rect.top()) / image_rect.height(),
                                    sel_rect.width() / image_rect.width(),
                                    sel_rect.height() / image_rect.height(),
                                ];
                                let src_rect = edit::disp_to_src(self.rotation, rel);
                                self.push_undo();
                                self.edit.crop =
                                    Some(edit::compose(self.edit.crop, src_rect));
                                self.crop_armed = false;
                            }
                        }
                    }
                }

                if response.dragged() && !(self.editing && self.crop_armed) {
                    self.offset += response.drag_delta();
                    self.fit = false;
                }

                // 视口级渲染：原生分辨率超出纹理上限且已放大时，从原始像素裁取可见区域（同 Photos 思路）
                let mut vp_rect: Option<[u32; 4]> = None;
                let native_long = native.map(|(w, h)| w.max(h)).unwrap_or(0);
                let ppp = ui.ctx().pixels_per_point();
                if native_long > 8192
                    && rot == 0
                    && !self.editing
                    && !is_gif
                    && self.zoom * ppp > 8192.0 / native_long as f32
                {
                    let origin = rect.min + self.offset;
                    let pad = rect.width() * 0.02 / self.zoom.max(1e-6);
                    let tw = ((rect.width() * ppp).ceil() as u32).clamp(64, 4096);
                    let th = ((rect.height() * ppp).ceil() as u32).clamp(64, 4096);

                    // 优先：WIC 区域解码（后台线程，支持 EXIF 方向映射），只解可见矩形，内存与 Photos 同级
                    #[cfg(windows)]
                    let used_region = {
                        if self.region_unavailable {
                            false
                        } else {
                            let (nw, nh) = native
                                .map(|(w, h)| (w as f32, h as f32))
                                .unwrap_or((native_long as f32, native_long as f32));
                            let pad = rect.width() * 0.5 / self.zoom.max(1e-6);
                            if let Some(need) = visible_src_rect(rect, origin, self.zoom, nw, nh, pad)
                            {
                                let covered = self.region_rect.is_some_and(|r| {
                                    r[0] <= need[0]
                                        && r[1] <= need[1]
                                        && r[0] + r[2] >= need[0] + need[2]
                                        && r[1] + r[3] >= need[1] + need[3]
                                });
                                if !self.region_pending && !covered {
                                    self.region_gen = self.region_gen.wrapping_add(1);
                                    let serial = self.region_gen;
                                    let (nw_i, nh_i) = (nw as u32, nh as u32);
                                    let q = 128.0;
                                    let x = (((need[0] as f32 / q).floor() * q) as u32)
                                        .min(nw_i - 1);
                                    let y = (((need[1] as f32 / q).floor() * q) as u32)
                                        .min(nh_i - 1);
                                    let w = need[2].min(nw_i - x).max(1);
                                    let h = need[3].min(nh_i - y).max(1);
                                    if let Some(tx) = &self.region_tx
                                        && tx
                                            .send(RegionJob {
                                                serial,
                                                path: self.files[sel].clone(),
                                                rect: [x, y, w, h],
                                                orientation: sel_orient,
                                                tw,
                                                th,
                                            })
                                            .is_ok()
                                    {
                                        self.region_pending = true;
                                    }
                                }
                            }
                            if self.vp.is_some() {
                                vp_rect = self.region_rect;
                            }
                            // 首块未返回时沿用旧纹理，绝不回退到整图缓冲
                            true
                        }
                    };
                    #[cfg(not(windows))]
                    let used_region = false;

                    // 回退：整图原生缓冲（非 Windows 或无 WIC 解码器时）
                    if !used_region {
                        if self.native.as_ref().map(|(i, _)| *i) != Some(sel) {
                            self.native = self
                                .files
                                .get(sel)
                                .and_then(|p| browse::load_native(p).ok())
                                .map(|im| (sel, im));
                            self.vp_key = None;
                        }
                        if let Some((_, full)) = &self.native {
                            let (nw, nh) = (full.width() as f32, full.height() as f32);
                            if let Some([x, y, w, h]) =
                                visible_src_rect(rect, origin, self.zoom, nw, nh, pad)
                            {
                                let key = (sel, [x, y, w, h], tw, th);
                                if self.vp_key.as_ref() != Some(&key) {
                                    let region =
                                        image::imageops::crop_imm(full, x, y, w, h).to_image();
                                    let out = image::imageops::thumbnail(&region, tw, th);
                                    let color = egui::ColorImage::from_rgba_unmultiplied(
                                        [tw as usize, th as usize],
                                        out.as_raw(),
                                    );
                                    match &mut self.vp {
                                        Some(t) => t.set(color, egui::TextureOptions::LINEAR),
                                        None => {
                                            self.vp = Some(ui.ctx().load_texture(
                                                "viewport",
                                                color,
                                                egui::TextureOptions::LINEAR,
                                            ));
                                        }
                                    }
                                    self.vp_key = Some(key);
                                }
                                vp_rect = Some([x, y, w, h]);
                            }
                        }
                    }
                }

                if let (Some([x, y, w, h]), Some(vpt)) = (vp_rect, self.vp.as_ref()) {
                    let pos = rect.min
                        + self.offset
                        + egui::vec2(x as f32 * self.zoom, y as f32 * self.zoom);
                    let r = egui::Rect::from_min_size(
                        pos,
                        egui::vec2(w as f32 * self.zoom, h as f32 * self.zoom),
                    );
                    painter.image(
                        vpt.id(),
                        r,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    let size = egui::vec2(dw * self.zoom, dh * self.zoom);
                    let draw_rect = egui::Rect::from_min_size(rect.min + self.offset, size);
                    draw_rotated(&painter, &tex, draw_rect, rot);
                }

                if let Some((s, e)) = self.crop_drag {
                    let r = egui::Rect::from_two_pos(s, e);
                    let stroke = egui::Stroke::new(1.5, egui::Color32::WHITE);
                    painter.line_segment([r.left_top(), r.right_top()], stroke);
                    painter.line_segment([r.right_top(), r.right_bottom()], stroke);
                    painter.line_segment([r.right_bottom(), r.left_bottom()], stroke);
                    painter.line_segment([r.left_bottom(), r.left_top()], stroke);
                }
            });

        // 区域解码结果：只接受当前代次，避免旧区域覆盖新视野
        #[cfg(windows)]
        if let Some(rx) = &self.region_rx {
            while let Ok(done) = rx.try_recv() {
                if done.serial != self.region_gen {
                    continue;
                }
                self.region_pending = false;
                match done.image {
                    Ok(color) => {
                        match &mut self.vp {
                            Some(t) => t.set(color, egui::TextureOptions::LINEAR),
                            None => {
                                self.vp = Some(ctx.load_texture(
                                    "viewport",
                                    color,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                        self.region_rect = Some(done.rect);
                    }
                    Err(e) => {
                        self.region_unavailable = true;
                        self.error = Some(e);
                    }
                }
            }
            if self.region_pending {
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }

        // 取消不再可见的任务，收结果上传纹理
        let visible = self.visible_thumbs;
        let sel = self.sel;
        self.pool.retain(|kind, idx| match kind {
            Kind::Thumb => visible.is_some_and(|(a, b)| idx >= a && idx < b),
            Kind::Full => sel.is_some_and(|s| idx.abs_diff(s) <= 1),
        });
        for item in self.pool.drain(12) {
            self.upload(&ctx, item);
        }
        if self.pool.has_pending() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

/// 计算当前视口对应的源像素矩形（按 128px 量化并钳制到图像内）。
fn visible_src_rect(
    canvas: egui::Rect,
    origin: egui::Pos2,
    zoom: f32,
    nw: f32,
    nh: f32,
    pad_screen: f32,
) -> Option<[u32; 4]> {
    let inv = 1.0 / zoom.max(1e-6);
    let x0 = ((canvas.left() - origin.x) * inv - pad_screen).clamp(0.0, nw);
    let y0 = ((canvas.top() - origin.y) * inv - pad_screen).clamp(0.0, nh);
    let x1 = ((canvas.right() - origin.x) * inv + pad_screen).clamp(0.0, nw);
    let y1 = ((canvas.bottom() - origin.y) * inv + pad_screen).clamp(0.0, nh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let q = 128.0;
    let x = (((x0 / q).floor() * q) as u32).min(nw as u32 - 1);
    let y = (((y0 / q).floor() * q) as u32).min(nh as u32 - 1);
    let w = ((((x1 - x as f32) / q).ceil() * q) as u32).clamp(1, nw as u32 - x);
    let h = ((((y1 - y as f32) / q).ceil() * q) as u32).clamp(1, nh as u32 - y);
    Some([x, y, w, h])
}

fn short_name(name: String) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(16).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// 以网格绘制任意 90° 倍数旋转，避免复制像素。
fn draw_rotated(
    painter: &egui::Painter,
    tex: &egui::TextureHandle,
    rect: egui::Rect,
    rotation: u8,
) {
    let k = rotation % 4;
    if k == 0 {
        painter.image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        return;
    }
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    let mut mesh = egui::Mesh::default();
    mesh.texture_id = tex.id();
    for (i, uv) in rotated_uvs(k).into_iter().enumerate() {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: corners[i],
            uv: egui::pos2(uv.0, uv.1),
            color: egui::Color32::WHITE,
        });
    }
    mesh.indices = vec![0, 1, 2, 0, 2, 3];
    painter.add(egui::Shape::mesh(mesh));
}

/// 顺时针旋转 k*90° 时，屏幕四角 (TL,TR,BR,BL) 对应的纹理 UV。
fn rotated_uvs(k: u8) -> [(f32, f32); 4] {
    let base = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]; // TL,TR,BR,BL
    let k = (k % 4) as usize;
    let mut out = [(0.0, 0.0); 4];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = base[(i + 4 - k) % 4];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_uvs_sampling_matches_clockwise_quarter() {
        // 顺时针 90°：屏幕左上角应采样原图左下角 (0,1)
        assert_eq!(
            rotated_uvs(1),
            [(0.0, 1.0), (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]
        );
        // 180°
        assert_eq!(
            rotated_uvs(2),
            [(1.0, 1.0), (0.0, 1.0), (0.0, 0.0), (1.0, 0.0)]
        );
        // 0° 恒等
        assert_eq!(
            rotated_uvs(0),
            [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        );
    }

    #[test]
    fn visible_src_rect_covers_viewport_and_clamps() {
        let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let r = visible_src_rect(canvas, egui::pos2(0.0, 0.0), 1.0, 10_000.0, 10_000.0, 0.0)
            .expect("应覆盖视口");
        let [x, y, w, h] = r;
        assert_eq!((x, y), (0, 0));
        assert!(w >= 800 && h >= 600);
        assert!(x + w <= 10_000 && y + h <= 10_000);

        // 视图完全落在图像外 → 无区域
        assert!(
            visible_src_rect(canvas, egui::pos2(-5000.0, 0.0), 1.0, 1000.0, 1000.0, 0.0).is_none()
        );
    }

    #[test]
    fn app_icon_decodes_valid_rgba() {
        let icon = load_app_icon().expect("内嵌应用图标应能正确解码");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }

    #[test]
    fn parse_launch_args_handles_flags_and_path_in_any_order() {
        let opts = parse_launch_args(
            [
                "--slideshow",
                "--interval",
                "4.5",
                "--fullscreen",
                "--sort=date",
                "--desc",
                "D:/photos",
            ]
            .into_iter()
            .map(String::from),
        );
        assert!(opts.slideshow);
        assert_eq!(opts.interval_secs, Some(4.5));
        assert!(opts.fullscreen);
        assert_eq!(opts.sort_key, Some(SortKey::Date));
        assert_eq!(opts.sort_desc, Some(true));
        assert_eq!(opts.path, Some(PathBuf::from("D:/photos")));

        let help = parse_launch_args(["-h"].into_iter().map(String::from));
        assert!(help.show_help);
        let ver = parse_launch_args(["--version"].into_iter().map(String::from));
        assert!(ver.show_version);
    }
}
