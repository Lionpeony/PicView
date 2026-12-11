//! EXIF：方向自动修正 + 关键信息提取（信息面板）。

use std::io::BufReader;
use std::path::Path;

pub fn read(path: &Path) -> Option<exif::Exif> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "tif" | "tiff") {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    exif::Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()
}

/// EXIF 方向 1..8；读不到按 1（不旋转）。
pub fn orientation(path: &Path) -> u32 {
    let Some(exif) = read(path) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1)
}

pub fn apply_orientation(img: image::DynamicImage, o: u32) -> image::DynamicImage {
    match o {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// 信息面板用键值对。w/h 为解码后（已旋转）的显示尺寸。
pub fn summary(path: &Path, w: u32, h: u32) -> Vec<(String, String)> {
    let mut out = vec![("尺寸".to_owned(), format!("{w} × {h}"))];
    let Some(exif) = read(path) else {
        return out;
    };
    let mut push = |label: &str, tag: exif::Tag| {
        if let Some(field) = exif.get_field(tag, exif::In::PRIMARY) {
            let value = field.display_value().with_unit(&exif).to_string();
            if !value.is_empty() {
                out.push((label.to_owned(), value));
            }
        }
    };
    push("相机", exif::Tag::Model);
    push("镜头", exif::Tag::LensModel);
    push("拍摄时间", exif::Tag::DateTimeOriginal);
    push("曝光", exif::Tag::ExposureTime);
    push("光圈", exif::Tag::FNumber);
    push("ISO", exif::Tag::PhotographicSensitivity);
    push("焦距", exif::Tag::FocalLength);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(img: &image::DynamicImage) -> Vec<(u8, u8, u8)> {
        img.to_rgb8().pixels().map(|p| p.0.into()).collect()
    }

    #[test]
    fn rotate90_maps_horizontal_to_vertical() {
        // 红 绿 两个像素横排；顺时针 90° 后红在上、绿在下
        let raw = vec![255u8, 0, 0, 0, 255, 0];
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(2, 1, raw).unwrap());
        let rotated = apply_orientation(img, 6);
        assert_eq!((rotated.width(), rotated.height()), (1, 2));
        assert_eq!(pixels(&rotated), vec![(255, 0, 0), (0, 255, 0)]);
    }

    #[test]
    fn identity_keeps_size() {
        let raw = vec![1u8, 2, 3, 4, 5, 6];
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(2, 1, raw).unwrap());
        let same = apply_orientation(img, 1);
        assert_eq!((same.width(), same.height()), (2, 1));
    }
}
