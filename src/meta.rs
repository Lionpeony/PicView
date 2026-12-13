//! EXIF：方向自动修正 + 关键信息提取（信息面板）。

use std::io::BufReader;
use std::path::Path;

pub fn read(path: &Path) -> Option<exif::Exif> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "tif" | "tiff" | "cr2" | "nef" | "arw" | "dng" | "orf" | "rw2" | "pef"
    ) {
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

/// 应用 EXIF 方向后的显示尺寸。
pub fn oriented_dims(raw_w: u32, raw_h: u32, o: u32) -> (u32, u32) {
    if (5..=8).contains(&o) {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    }
}

/// 将已校正显示坐标系中的矩形 [dx, dy, dw, dh] 逆映射到未旋转原图坐标系 [rx, ry, rw, rh]。
/// 满足：apply_orientation(crop(raw, mapped), o) == crop(apply_orientation(raw, o), disp)。
pub fn map_disp_rect_to_raw(rect: [u32; 4], raw_w: u32, raw_h: u32, o: u32) -> [u32; 4] {
    let (disp_w, disp_h) = oriented_dims(raw_w, raw_h, o);
    if raw_w == 0 || raw_h == 0 || disp_w == 0 || disp_h == 0 {
        return [0, 0, 0, 0];
    }
    let dx = rect[0].min(disp_w.saturating_sub(1));
    let dy = rect[1].min(disp_h.saturating_sub(1));
    let dw = rect[2].max(1).min(disp_w - dx);
    let dh = rect[3].max(1).min(disp_h - dy);
    match o {
        2 => [raw_w - dx - dw, dy, dw, dh],
        3 => [raw_w - dx - dw, raw_h - dy - dh, dw, dh],
        4 => [dx, raw_h - dy - dh, dw, dh],
        5 => [dy, dx, dh, dw],
        6 => [dy, raw_h - dx - dw, dh, dw],
        7 => [raw_w - dy - dh, raw_h - dx - dw, dh, dw],
        8 => [raw_w - dy - dh, dx, dh, dw],
        _ => [dx, dy, dw, dh],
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

    #[test]
    fn map_disp_rect_matches_full_orientation_for_all_orientations() {
        let (rw, rh) = (7u32, 5u32);
        let mut raw = image::RgbImage::new(rw, rh);
        for y in 0..rh {
            for x in 0..rw {
                raw.put_pixel(x, y, image::Rgb([(x * 31) as u8, (y * 47) as u8, (x + y * 13) as u8]));
            }
        }
        let raw_dyn = image::DynamicImage::ImageRgb8(raw);

        for o in 1..=8u32 {
            let full_oriented = apply_orientation(raw_dyn.clone(), o);
            let (dw, dh) = oriented_dims(rw, rh, o);
            assert_eq!((full_oriented.width(), full_oriented.height()), (dw, dh));

            let disp_rect = [1, 1, dw - 2, dh - 2];
            let expected = image::imageops::crop_imm(
                &full_oriented,
                disp_rect[0],
                disp_rect[1],
                disp_rect[2],
                disp_rect[3],
            )
            .to_image();

            let [rx, ry, cw, ch] = map_disp_rect_to_raw(disp_rect, rw, rh, o);
            let cropped_raw = image::DynamicImage::ImageRgba8(
                image::imageops::crop_imm(&raw_dyn, rx, ry, cw, ch).to_image(),
            );
            let actual = apply_orientation(cropped_raw, o).to_rgba8();
            assert_eq!(actual, expected, "EXIF orientation={o} 区域逆映射结果不一致");
        }
    }
}
