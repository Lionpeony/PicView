//! 目录扫描、后台解码线程池、纹理 LRU 缓存。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use crossbeam_channel::{Sender as JobSender, bounded};
use eframe::egui;

use crate::cache::ThumbCache;
use crate::meta;
use crate::raw;

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "avif", "heic", "heif", "cr2",
    "nef", "arw", "dng", "orf", "rw2", "pef", "raf",
];

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Date,
}

impl SortKey {
    pub fn parse(s: &str) -> Self {
        match s {
            "size" => Self::Size,
            "date" => Self::Date,
            _ => Self::Name,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Date => "date",
        }
    }
}

/// 扫描目录下支持的图片并排序。大小/日期读取元数据；同名按名字兜底，保证稳定。
pub fn scan_images(dir: &Path, key: SortKey, desc: bool) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() || !is_image(&p) {
                return None;
            }
            let meta = e.metadata().ok()?;
            Some((
                p,
                meta.len(),
                meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            ))
        })
        .collect();
    entries.sort_by(|a, b| {
        let name = |p: &PathBuf| {
            p.file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let ord = match key {
            SortKey::Name => name(&a.0).cmp(&name(&b.0)),
            SortKey::Size => a.1.cmp(&b.1).then_with(|| name(&a.0).cmp(&name(&b.0))),
            SortKey::Date => a.2.cmp(&b.2).then_with(|| name(&a.0).cmp(&name(&b.0))),
        };
        if desc { ord.reverse() } else { ord }
    });
    entries.into_iter().map(|(p, _, _)| p).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Thumb,
    Full,
}

pub struct Loaded {
    pub kind: Kind,
    pub idx: usize,
    pub image: Result<egui::ColorImage, String>,
}

struct Job {
    kind: Kind,
    idx: usize,
    path: PathBuf,
    max_dim: u32,
    cancel: Arc<AtomicBool>,
}

/// image crate 解不了的格式（HEIC/AVIF）回退到系统 WIC 解码器。
fn decode_any(path: &Path, reader_err: image::ImageError) -> Result<image::DynamicImage, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "heic" | "heif" | "avif") {
        #[cfg(windows)]
        {
            return crate::wic::decode(path).map_err(|we| format!("{}: {we}", path.display()));
        }
        #[cfg(not(windows))]
        {
            return Err(format!("{}: 该格式需要系统解码器", path.display()));
        }
    }
    Err(format!("{}: {reader_err}", path.display()))
}

/// 以放宽的内存额度解码整图（未应用 EXIF 方向）。
fn decode_raw(path: &Path) -> Result<image::DynamicImage, String> {
    if raw::is_raw(path) {
        return raw::decode_preview(path);
    }
    // image 默认 512MiB 解码额度，会误杀几十上百 MP 的巨图；放宽到 3GiB。
    // shortcut: 整图解码的瞬时内存可达数 GB；升级点：解码器级降采样（JPEG DCT scale / libjpeg-turbo）
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(3 * 1024 * 1024 * 1024);
    let mut reader =
        image::ImageReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    reader.limits(limits);
    match reader.decode() {
        Ok(img) => Ok(img),
        Err(e) => decode_any(path, e),
    }
}

/// 解码整图并应用 EXIF 方向（编辑/另存为使用）。
pub fn load_full(path: &Path) -> Result<image::DynamicImage, String> {
    let img = decode_raw(path)?;
    Ok(meta::apply_orientation(img, meta::orientation(path)))
}

/// 视口级渲染用：原生分辨率像素（已应用 EXIF 方向）。
pub fn load_native(path: &Path) -> Result<image::DynamicImage, String> {
    load_full(path)
}

/// 编辑预览默认上限（<= 4096，兼顾清晰度与实时滑块交互）。
pub const EDIT_PREVIEW_MAX: u32 = 2048;

/// 编辑预览用：优先走 Windows WIC 区域/缩放解码（≤4096），避免巨图进入编辑模式时整图解码。
pub fn decode_preview(path: &Path) -> Result<egui::ColorImage, String> {
    decode_preview_bounded(path, EDIT_PREVIEW_MAX)
}

/// 按指定上限（钳制至 ≤4096）解码编辑预览图（已应用 EXIF 方向）。
pub fn decode_preview_bounded(path: &Path, max_dim: u32) -> Result<egui::ColorImage, String> {
    let max_dim = max_dim.clamp(64, 4096);
    if raw::is_raw(path) {
        return decode(path, max_dim);
    }
    #[cfg(windows)]
    {
        let orient = meta::orientation(path);
        if let Ok(img) = crate::wic::decode_region_scaled(path, None, orient, max_dim) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return Ok(egui::ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize],
                rgba.as_raw(),
            ));
        }
    }
    decode(path, max_dim)
}

/// 快捷读取图片原生尺寸（含 RAW 内嵌预览）。
pub fn image_dimensions(path: &Path) -> Option<(u32, u32)> {
    if raw::is_raw(path) {
        return raw::preview_dimensions(path);
    }
    image::image_dimensions(path).ok()
}

/// 基准/测试用：按缩略图尺寸解码。
pub fn decode_thumb(path: &Path) -> Result<egui::ColorImage, String> {
    decode(path, 256)
}

fn decode(path: &Path, max_dim: u32) -> Result<egui::ColorImage, String> {
    let small = decode_downscaled(path, max_dim)?;
    let small = meta::apply_orientation(small, meta::orientation(path));
    let rgba = small.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

/// 优先走 WIC 缩放/区域解码（JPEG 原生 DCT 缩放，其余 WIC 格式分条带缩放，不产生整图 RGB 缓冲）；
/// 失败再整图解码 + thumbnail（只分配输出缓冲）。
fn decode_downscaled(path: &Path, max_dim: u32) -> Result<image::DynamicImage, String> {
    #[cfg(windows)]
    if !raw::is_raw(path)
        && let Ok(img) = crate::wic::decode_region_scaled(path, None, 1, max_dim)
    {
        return Ok(img);
    }
    let img = decode_raw(path)?;
    let (w, h) = (img.width(), img.height());
    Ok(if w.max(h) > max_dim {
        let scale = max_dim as f32 / w.max(h) as f32;
        let tw = ((w as f32 * scale).round() as u32).max(1);
        let th = ((h as f32 * scale).round() as u32).max(1);
        image::DynamicImage::ImageRgba8(image::imageops::thumbnail(&img, tw, th))
    } else {
        img
    })
}

/// 解码线程池：有界任务队列 + 每任务取消标志 + 结果回传。
pub struct Pool {
    tx: JobSender<Job>,
    results: Receiver<Loaded>,
    pending: HashMap<(Kind, usize), Arc<AtomicBool>>,
}

impl Pool {
    pub fn new(workers: usize, cache: Arc<ThumbCache>) -> Self {
        let (tx, rx) = bounded::<Job>(64);
        let (out_tx, out_rx) = channel::<Loaded>();
        // 大图解码串行化：每次整图解码瞬时内存可达 GB 级，不能多线程同时爆
        let huge: Arc<std::sync::Mutex<()>> = Arc::new(std::sync::Mutex::new(()));
        for _ in 0..workers.max(1) {
            let rx = rx.clone();
            let out = out_tx.clone();
            let cache = Arc::clone(&cache);
            let huge = Arc::clone(&huge);
            thread::spawn(move || {
                while let Ok(job) = rx.recv() {
                    if job.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    // 大图解码串行化：整图解码瞬时内存可达 GB 级（缩略图也要整图解），不能并发
                    let big_file = std::fs::metadata(&job.path)
                        .map(|m| m.len() > 32 * 1024 * 1024)
                        .unwrap_or(false);
                    let _guard = (job.max_dim > 2048 || big_file)
                        .then(|| huge.lock().unwrap_or_else(|e| e.into_inner()));
                    let is_thumb = job.kind == Kind::Thumb;
                    let cached = if is_thumb {
                        cache.load(&job.path).map(Ok)
                    } else {
                        None
                    };
                    let was_decoded = cached.is_none();
                    let res = cached.unwrap_or_else(|| {
                        let path = job.path.clone();
                        let max_dim = job.max_dim;
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            decode(&path, max_dim)
                        }))
                        .unwrap_or_else(|_| Err("解码崩溃（畸形文件？）".to_owned()))
                    });
                    if is_thumb
                        && was_decoded
                        && let Ok(color) = &res
                    {
                        cache.store(&job.path, color);
                    }
                    if job.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    if out
                        .send(Loaded {
                            kind: job.kind,
                            idx: job.idx,
                            image: res,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
        Self {
            tx,
            results: out_rx,
            pending: HashMap::new(),
        }
    }

    /// 队列满时直接跳过，下一帧会重试（靠每帧从可见区重新推导请求）。
    pub fn request(&mut self, kind: Kind, idx: usize, path: &Path, max_dim: u32) {
        let key = (kind, idx);
        if self.pending.contains_key(&key) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job {
            kind,
            idx,
            path: path.to_owned(),
            max_dim,
            cancel: Arc::clone(&cancel),
        };
        if self.tx.try_send(job).is_ok() {
            self.pending.insert(key, cancel);
        }
    }

    /// 取消不再需要的任务（仍在排队的不会开始，已完成的会被丢弃）。
    pub fn retain(&mut self, keep: impl Fn(Kind, usize) -> bool) {
        self.pending.retain(|&(kind, idx), cancel| {
            let needed = keep(kind, idx);
            if !needed {
                cancel.store(true, Ordering::Relaxed);
            }
            needed
        });
    }

    pub fn drain(&mut self, max: usize) -> Vec<Loaded> {
        let mut out = Vec::new();
        for _ in 0..max {
            match self.results.try_recv() {
                Ok(l) => {
                    self.pending.remove(&(l.kind, l.idx));
                    out.push(l);
                }
                Err(_) => break,
            }
        }
        out
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 切换目录时调用：取消全部在途任务并丢弃旧结果。
    pub fn clear(&mut self) {
        for cancel in std::mem::take(&mut self.pending).into_values() {
            cancel.store(true, Ordering::Relaxed);
        }
        while self.results.try_recv().is_ok() {}
    }
}

/// 按插入顺序淘汰的定容缓存（键为图片索引）。
/// shortcut: 只按插入顺序淘汰，不做访问序 touch；容量 >> 可见区时不触发抖动，升级点：滚动热区再换真 LRU
pub struct Lru<T> {
    cap: usize,
    map: HashMap<usize, T>,
    order: VecDeque<usize>,
}

impl<T> Lru<T> {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&self, idx: usize) -> Option<&T> {
        self.map.get(&idx)
    }

    pub fn put(&mut self, idx: usize, value: T) {
        if self.map.contains_key(&idx) {
            self.map.insert(idx, value);
            return;
        }
        while self.map.len() >= self.cap {
            match self.order.pop_front() {
                Some(old) => _ = self.map.remove(&old),
                None => break,
            }
        }
        self.map.insert(idx, value);
        self.order.push_back(idx);
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_in_insertion_order() {
        let mut lru = Lru::new(2);
        lru.put(1, "a");
        lru.put(2, "b");
        lru.put(3, "c");
        assert!(lru.get(1).is_none());
        assert!(lru.get(2).is_some() && lru.get(3).is_some());
    }

    #[test]
    fn lru_overwrite_does_not_grow() {
        let mut lru = Lru::new(2);
        lru.put(1, "a");
        lru.put(1, "b");
        lru.put(2, "c");
        assert!(lru.get(1).is_some() && lru.get(2).is_some());
        assert_eq!(lru.get(1), Some(&"b"));
        assert_eq!(lru.order.len(), 2);
    }

    fn make_dir(tag: &str, files: &[(&str, usize)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("picview_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, size) in files {
            std::fs::write(dir.join(name), vec![0u8; *size]).unwrap();
        }
        dir
    }

    fn names(v: &[PathBuf]) -> Vec<String> {
        v.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn sorts_by_name_case_insensitive() {
        let dir = make_dir("sortname", &[("b.jpg", 1), ("A.jpg", 1), ("C.jpg", 1)]);
        let asc = scan_images(&dir, SortKey::Name, false);
        assert_eq!(names(&asc), vec!["A.jpg", "b.jpg", "C.jpg"]);
        let desc = scan_images(&dir, SortKey::Name, true);
        assert_eq!(names(&desc), vec!["C.jpg", "b.jpg", "A.jpg"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sorts_by_size() {
        let dir = make_dir("sortsize", &[("a.jpg", 30), ("b.jpg", 10), ("c.jpg", 20)]);
        let asc = scan_images(&dir, SortKey::Size, false);
        assert_eq!(names(&asc), vec!["b.jpg", "c.jpg", "a.jpg"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_images_are_filtered() {
        let dir = make_dir("filter", &[("a.jpg", 1), ("readme.txt", 1)]);
        let files = scan_images(&dir, SortKey::Name, false);
        assert_eq!(names(&files), vec!["a.jpg"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_image_returns_error_not_panic() {
        let dir = make_dir("corrupt", &[]);
        let bad = dir.join("bad.jpg");
        std::fs::write(&bad, b"this is not a jpeg").unwrap();
        assert!(decode_thumb(&bad).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
