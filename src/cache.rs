//! 磁盘缩略图缓存：键 = 规范化路径 + 文件大小 + mtime；存 JPEG；按数量配额清扫。
//! 文件被修改后 size/mtime 变化 → 键变化 → 自动失效。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use eframe::egui;
use image::codecs::jpeg::JpegEncoder;

const QUALITY: u8 = 80;

pub struct ThumbCache {
    dir: PathBuf,
    enabled: bool,
}

impl ThumbCache {
    pub fn new(dir: PathBuf, enabled: bool) -> Self {
        if enabled {
            let _ = std::fs::create_dir_all(&dir);
        }
        Self { dir, enabled }
    }

    fn key(path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let mut h = DefaultHasher::new();
        path.to_string_lossy().to_lowercase().hash(&mut h);
        meta.len().hash(&mut h);
        mtime.hash(&mut h);
        Some(format!("{:016x}", h.finish()))
    }

    pub fn load(&self, path: &Path) -> Option<egui::ColorImage> {
        if !self.enabled {
            return None;
        }
        let key = Self::key(path)?;
        let bytes = std::fs::read(self.dir.join(format!("{key}.jpg"))).ok()?;
        let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        Some(egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            rgba.as_raw(),
        ))
    }

    pub fn store(&self, path: &Path, img: &egui::ColorImage) {
        if !self.enabled {
            return;
        }
        let Some(key) = Self::key(path) else {
            return;
        };
        let mut raw = Vec::with_capacity(img.width() * img.height() * 4);
        for p in img.pixels() {
            raw.extend_from_slice(&p.to_array());
        }
        let Some(buf) = image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, raw)
        else {
            return;
        };
        let rgb = image::DynamicImage::ImageRgba8(buf).to_rgb8();
        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, QUALITY);
        if enc.encode_image(&rgb).is_ok() {
            let _ = std::fs::write(self.dir.join(format!("{key}.jpg")), out);
        }
    }

    /// 超过容量配额时按文件 mtime 从旧到新删除，直到低于配额。
    pub fn sweep(&self, max_bytes: u64) {
        if !self.enabled {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(std::time::SystemTime, PathBuf, u64)> = rd
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                Some((meta.modified().ok()?, e.path(), meta.len()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|(_, _, len)| *len).sum();
        if total <= max_bytes {
            return;
        }
        files.sort_by_key(|(t, _, _)| *t);
        for (_, p, len) in files {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_then_load_hits_cache() {
        let base = std::env::temp_dir().join(format!("picview_cache_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("src.png");
        let raw: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255];
        image::RgbaImage::from_raw(2, 2, raw).unwrap().save(&src).unwrap();

        let cache = ThumbCache::new(base.join("thumbs"), true);
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [2, 2],
            &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255],
        );
        cache.store(&src, &color);
        let loaded = cache.load(&src).expect("缓存应命中");
        assert_eq!(loaded.resolution(), [2, 2]);

        std::fs::remove_dir_all(&base).ok();
    }
}
