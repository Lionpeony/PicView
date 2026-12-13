//! RAW（CR2/NEF/ARW/DNG/ORF/RW2/PEF/RAF）内嵌 JPEG 预览提取（纯 Rust，零外部依赖）。
//! 优先通过 TIFF/IFD 精确跳转定位最大分辨率内嵌预览，避免扫描整文件；
//! 非标准容器回退到结构化 JPEG 段扫描。

use std::collections::HashSet;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

pub const RAW_EXTS: &[&str] = &["cr2", "nef", "arw", "dng", "orf", "rw2", "pef", "raf"];

const MAX_IFDS: usize = 64;
const MAX_FALLBACK_SCAN_BYTES: usize = 32 * 1024 * 1024;

pub fn is_raw(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| RAW_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// 从 RAW 文件提取最大有效内嵌 JPEG 预览字节流。
pub fn extract_preview_jpeg(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|e| format!("打开 RAW 文件失败: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("读取 RAW 元数据失败: {e}"))?
        .len();
    if file_len < 16 {
        return Err("RAW 文件过小，无内嵌预览".to_owned());
    }

    if let Some((offset, len)) = find_largest_tiff_jpeg(&mut file, file_len) {
        let mut buf = vec![0u8; len as usize];
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("定位 RAW 预览失败: {e}"))?;
        file.read_exact(&mut buf)
            .map_err(|e| format!("读取 RAW 预览失败: {e}"))?;
        return Ok(buf);
    }

    // 回退：结构化扫描前 32MB 内最大的完整 JPEG（覆盖 RAF 等非 TIFF 容器）
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("重置 RAW 文件指针失败: {e}"))?;
    let scan_len = (file_len as usize).min(MAX_FALLBACK_SCAN_BYTES);
    let mut data = vec![0u8; scan_len];
    file.read_exact(&mut data)
        .map_err(|e| format!("读取 RAW 扫描缓冲失败: {e}"))?;
    find_largest_embedded_jpeg(&data).ok_or_else(|| "RAW 中未找到可用的内嵌 JPEG 预览".to_owned())
}

/// 解码 RAW 内嵌预览为 DynamicImage（未应用 EXIF 方向，交由调用方统一校正）。
pub fn decode_preview(path: &Path) -> Result<image::DynamicImage, String> {
    let jpeg = extract_preview_jpeg(path)?;
    image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        .map_err(|e| format!("解码 RAW 内嵌预览失败: {e}"))
}

/// 读取 RAW 内嵌预览像素尺寸（未应用 EXIF 方向）。
pub fn preview_dimensions(path: &Path) -> Option<(u32, u32)> {
    let jpeg = extract_preview_jpeg(path).ok()?;
    image::ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg)
        .into_dimensions()
        .ok()
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }

    fn u32(self, b: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

fn read_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Option<()> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(buf).ok()
}

fn starts_with_jpeg_soi(file: &mut File, offset: u64) -> bool {
    let mut magic = [0u8; 3];
    read_at(file, offset, &mut magic).is_some() && magic == [0xFF, 0xD8, 0xFF]
}

fn read_ifd_u32_values(
    file: &mut File,
    endian: Endian,
    file_len: u64,
    field_type: u16,
    count: u32,
    value_bytes: &[u8; 4],
) -> Vec<u32> {
    if count == 0 || count > 64 {
        return Vec::new();
    }
    let elem_size: u64 = match field_type {
        3 => 2, // SHORT
        4 => 4, // LONG
        _ => return Vec::new(),
    };
    let total = elem_size * count as u64;
    if total <= 4 {
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let off = i * elem_size as usize;
            let v = if field_type == 3 {
                endian.u16(&value_bytes[off..off + 2]) as u32
            } else {
                endian.u32(&value_bytes[off..off + 4])
            };
            out.push(v);
        }
        return out;
    }
    let ptr = endian.u32(value_bytes) as u64;
    if ptr.checked_add(total).is_none_or(|end| end > file_len) {
        return Vec::new();
    }
    let mut raw = vec![0u8; total as usize];
    if read_at(file, ptr, &mut raw).is_none() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let off = i * elem_size as usize;
        let v = if field_type == 3 {
            endian.u16(&raw[off..off + 2]) as u32
        } else {
            endian.u32(&raw[off..off + 4])
        };
        out.push(v);
    }
    out
}

fn find_largest_tiff_jpeg(file: &mut File, file_len: u64) -> Option<(u64, u64)> {
    let mut hdr = [0u8; 8];
    read_at(file, 0, &mut hdr)?;
    let endian = match &hdr[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    // 常规 TIFF (42)、Olympus ORF (0x4F52 / 0x5352)、Panasonic RW2 (0x0055)
    let magic = endian.u16(&hdr[2..4]);
    if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x0055) {
        return None;
    }

    let first_ifd = endian.u32(&hdr[4..8]) as u64;
    let mut queue = vec![first_ifd];
    let mut visited = HashSet::new();
    let mut best: Option<(u64, u64)> = None;

    while let Some(ifd_off) = queue.pop() {
        if ifd_off == 0 || ifd_off + 2 > file_len || !visited.insert(ifd_off) {
            continue;
        }
        if visited.len() > MAX_IFDS {
            break;
        }

        let mut cnt_buf = [0u8; 2];
        if read_at(file, ifd_off, &mut cnt_buf).is_none() {
            continue;
        }
        let count = endian.u16(&cnt_buf) as usize;
        let entries_bytes = count.saturating_mul(12);
        let next_off_pos = ifd_off + 2 + entries_bytes as u64;
        if next_off_pos + 4 > file_len {
            continue;
        }
        let mut table = vec![0u8; entries_bytes + 4];
        if read_at(file, ifd_off + 2, &mut table).is_none() {
            continue;
        }

        let mut jpeg_off: Option<u64> = None;
        let mut jpeg_len: Option<u64> = None;
        let mut strip_off: Option<u64> = None;
        let mut strip_len: Option<u64> = None;

        for i in 0..count {
            let e = &table[i * 12..(i + 1) * 12];
            let tag = endian.u16(&e[0..2]);
            let ftype = endian.u16(&e[2..4]);
            let fcount = endian.u32(&e[4..8]);
            let val: [u8; 4] = [e[8], e[9], e[10], e[11]];

            match tag {
                // JPEGInterchangeFormat / Length
                0x0201 => {
                    jpeg_off = read_ifd_u32_values(file, endian, file_len, ftype, fcount, &val)
                        .first()
                        .map(|&v| v as u64);
                }
                0x0202 => {
                    jpeg_len = read_ifd_u32_values(file, endian, file_len, ftype, fcount, &val)
                        .first()
                        .map(|&v| v as u64);
                }
                // StripOffsets / StripByteCounts（部分 CR2/NEF/DNG 预览以单 Strip 存放 JPEG）
                0x0111 if fcount == 1 => {
                    strip_off = read_ifd_u32_values(file, endian, file_len, ftype, fcount, &val)
                        .first()
                        .map(|&v| v as u64);
                }
                0x0117 if fcount == 1 => {
                    strip_len = read_ifd_u32_values(file, endian, file_len, ftype, fcount, &val)
                        .first()
                        .map(|&v| v as u64);
                }
                // SubIFDs / ExifIFD / Interop / PreviewIFD
                0x014A | 0x8769 => {
                    for sub in read_ifd_u32_values(file, endian, file_len, ftype, fcount, &val) {
                        queue.push(sub as u64);
                    }
                }
                _ => {}
            }
        }

        let next_ifd = endian.u32(&table[entries_bytes..entries_bytes + 4]) as u64;
        if next_ifd != 0 {
            queue.push(next_ifd);
        }

        for (o, l) in [(jpeg_off, jpeg_len), (strip_off, strip_len)] {
            if let (Some(off), Some(len)) = (o, l)
                && len >= 128
                && off.checked_add(len).is_some_and(|end| end <= file_len)
                && best.is_none_or(|(_, bl)| len > bl)
                && starts_with_jpeg_soi(file, off)
            {
                best = Some((off, len));
            }
        }
    }

    best
}

/// 按 JPEG 段结构查找缓冲中最大的完整 JPEG（避免被 APP1 内嵌缩略图的 EOI 截断）。
fn find_largest_embedded_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let mut best: Option<&[u8]> = None;
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0xFF && data[i + 1] == 0xD8 && data[i + 2] == 0xFF {
            if let Some(end) = jpeg_end(data, i) {
                let slice = &data[i..end];
                if slice.len() >= 128 && best.is_none_or(|b| slice.len() > b.len()) {
                    best = Some(slice);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    best.map(|s| s.to_vec())
}

fn jpeg_end(data: &[u8], start: usize) -> Option<usize> {
    let mut pos = start + 2;
    let mut in_scan = false;
    while pos + 1 < data.len() {
        if in_scan {
            if data[pos] == 0xFF {
                let m = data[pos + 1];
                if m == 0x00 || (0xD0..=0xD7).contains(&m) || m == 0xFF {
                    pos += if m == 0xFF { 1 } else { 2 };
                    continue;
                }
                if m == 0xD9 {
                    return Some(pos + 2);
                }
                in_scan = false;
            } else {
                pos += 1;
            }
            continue;
        }
        if data[pos] != 0xFF {
            return None;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            return None;
        }
        let marker = data[pos];
        pos += 1;
        if marker == 0xD9 {
            return Some(pos);
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if pos + 2 > data.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > data.len() {
            return None;
        }
        pos += seg_len;
        if marker == 0xDA {
            in_scan = true;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jpeg_bytes(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        for p in img.pixels_mut() {
            *p = image::Rgb(rgb);
        }
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
        enc.encode_image(&img).unwrap();
        out
    }

    fn push_ifd_entry(buf: &mut Vec<u8>, tag: u16, ftype: u16, count: u32, val: u32, big: bool) {
        if big {
            buf.extend_from_slice(&tag.to_be_bytes());
            buf.extend_from_slice(&ftype.to_be_bytes());
            buf.extend_from_slice(&count.to_be_bytes());
            buf.extend_from_slice(&val.to_be_bytes());
        } else {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&ftype.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        }
    }

    /// 构造含 IFD0 小缩略图 + SubIFD 大预览图的合成 TIFF-RAW（支持小端 CR2 / 大端 NEF）。
    fn build_synthetic_tiff_raw(small: &[u8], large: &[u8], big_endian: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        let put_u16 = |b: &mut Vec<u8>, v: u16| {
            b.extend_from_slice(&if big_endian { v.to_be_bytes() } else { v.to_le_bytes() });
        };
        let put_u32 = |b: &mut Vec<u8>, v: u32| {
            b.extend_from_slice(&if big_endian { v.to_be_bytes() } else { v.to_le_bytes() });
        };
        put_u16(&mut buf, 42);
        put_u32(&mut buf, 8); // IFD0 offset = 8

        // IFD0: 3 entries (JPEGInterchangeFormat, Length, SubIFDs) => 2 + 36 + 4 = 42 bytes => ends at 50
        let sub_ifd_off = 50u32;
        // SubIFD: 2 entries (StripOffsets, StripByteCounts) => 2 + 24 + 4 = 30 bytes => ends at 80
        let small_off = 80u32;
        let large_off = small_off + small.len() as u32;

        put_u16(&mut buf, 3);
        push_ifd_entry(&mut buf, 0x014A, 4, 1, sub_ifd_off, big_endian);
        push_ifd_entry(&mut buf, 0x0201, 4, 1, small_off, big_endian);
        push_ifd_entry(&mut buf, 0x0202, 4, 1, small.len() as u32, big_endian);
        put_u32(&mut buf, 0);

        assert_eq!(buf.len(), sub_ifd_off as usize);
        put_u16(&mut buf, 2);
        push_ifd_entry(&mut buf, 0x0111, 4, 1, large_off, big_endian);
        push_ifd_entry(&mut buf, 0x0117, 4, 1, large.len() as u32, big_endian);
        put_u32(&mut buf, 0);

        assert_eq!(buf.len(), small_off as usize);
        buf.extend_from_slice(small);
        buf.extend_from_slice(large);
        buf
    }

    #[test]
    fn extracts_largest_jpeg_from_le_and_be_tiff_raw() {
        let small = make_jpeg_bytes(48, 32, [20, 20, 230]);
        let large = make_jpeg_bytes(320, 200, [230, 30, 30]);
        assert!(large.len() > small.len());

        for (ext, be) in [("cr2", false), ("nef", true)] {
            let path = std::env::temp_dir()
                .join(format!("picview_raw_{ext}_{}.{ext}", std::process::id()));
            std::fs::write(&path, build_synthetic_tiff_raw(&small, &large, be)).unwrap();

            assert!(is_raw(&path));
            assert_eq!(preview_dimensions(&path), Some((320, 200)));
            let decoded = decode_preview(&path).expect("RAW 预览解码应成功").to_rgba8();
            assert_eq!(decoded.dimensions(), (320, 200));
            let px = decoded.get_pixel(160, 100).0;
            assert!(px[0] > 200 && px[2] < 50, "{ext} 应提取红色大预览而非蓝色小缩略图: {px:?}");

            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn fallback_scans_non_tiff_raw_container_and_handles_corrupt() {
        let large = make_jpeg_bytes(160, 120, [20, 220, 20]);
        let path = std::env::temp_dir().join(format!("picview_raw_raf_{}.raf", std::process::id()));
        let mut blob = b"FUJIFILMCCD-RAW 0201".to_vec();
        blob.resize(128, 0);
        blob.extend_from_slice(&large);
        blob.extend_from_slice(&[0u8; 64]);
        std::fs::write(&path, &blob).unwrap();

        let img = decode_preview(&path).expect("RAF 回退扫描应解码成功");
        assert_eq!((img.width(), img.height()), (160, 120));
        std::fs::remove_file(&path).ok();

        let bad = std::env::temp_dir().join(format!("picview_raw_bad_{}.arw", std::process::id()));
        std::fs::write(&bad, b"not a valid raw file at all").unwrap();
        assert!(decode_preview(&bad).is_err());
        std::fs::remove_file(&bad).ok();
    }
}
