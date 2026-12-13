//! 非破坏式编辑参数与渲染：裁剪（归一化坐标）+ 亮度/对比度 LUT + 旋转烘焙。

use eframe::egui;

#[derive(Clone, Debug, PartialEq)]
pub struct EditState {
    /// 相对原图（未裁剪前）的归一化裁剪框 [x,y,w,h]，范围 0..1
    pub crop: Option<[f32; 4]>,
    /// -100..100
    pub brightness: f32,
    /// 0.2..2.0（1.0 = 不变）
    pub contrast: f32,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            crop: None,
            brightness: 0.0,
            contrast: 1.0,
        }
    }
}

/// 8 位亮度/对比度查找表。out = clamp((in-128)*c + 128 + b)
pub fn lut(brightness: f32, contrast: f32) -> [u8; 256] {
    let mut t = [0u8; 256];
    for (i, slot) in t.iter_mut().enumerate() {
        let v = (i as f32 - 128.0) * contrast + 128.0 + brightness;
        *slot = v.clamp(0.0, 255.0) as u8;
    }
    t
}

/// 把归一化裁剪框换算成像素矩形（已做边界钳制，至少 1×1）。
pub fn crop_px(crop: [f32; 4], w: usize, h: usize) -> (usize, usize, usize, usize) {
    let [x, y, cw, ch] = crop;
    let x = (x.max(0.0) * w as f32) as usize;
    let y = (y.max(0.0) * h as f32) as usize;
    let cw = (cw.max(0.0) * w as f32).round() as usize;
    let ch = (ch.max(0.0) * h as f32).round() as usize;
    let x = x.min(w.saturating_sub(1));
    let y = y.min(h.saturating_sub(1));
    let cw = cw.max(1).min(w - x);
    let ch = ch.max(1).min(h - y);
    (x, y, cw, ch)
}

/// 预览渲染（源是降采样后的 ColorImage）：裁剪 → LUT → 旋转烘焙。
pub fn apply_preview(src: &egui::ColorImage, st: &EditState, rotation: u8) -> egui::ColorImage {
    let [w, h] = src.resolution();
    let (x, y, cw, ch) = match st.crop {
        Some(c) => crop_px(c, w, h),
        None => (0, 0, w, h),
    };
    let t = lut(st.brightness, st.contrast);
    let mut buf = Vec::with_capacity(cw * ch * 4);
    let px = src.pixels();
    for yy in y..y + ch {
        for xx in x..x + cw {
            let p = px[yy * w + xx].to_array();
            buf.extend_from_slice(&[
                t[p[0] as usize],
                t[p[1] as usize],
                t[p[2] as usize],
                p[3],
            ]);
        }
    }
    let cropped = egui::ColorImage::from_rgba_unmultiplied([cw, ch], &buf);
    rotate_color_image(cropped, rotation)
}

pub fn rotate_color_image(img: egui::ColorImage, k: u8) -> egui::ColorImage {
    let k = k % 4;
    if k == 0 {
        return img;
    }
    let [w, h] = img.resolution();
    let src = img.pixels();
    let (nw, nh) = if k % 2 == 0 { (w, h) } else { (h, w) };
    let mut px = vec![egui::Color32::TRANSPARENT; nw * nh];
    for yy in 0..h {
        for xx in 0..w {
            let (dx, dy) = match k {
                1 => (h - 1 - yy, xx),
                2 => (w - 1 - xx, h - 1 - yy),
                _ => (yy, w - 1 - xx),
            };
            px[dy * nw + dx] = src[yy * w + xx];
        }
    }
    let mut buf = Vec::with_capacity(nw * nh * 4);
    for p in px {
        buf.extend_from_slice(&p.to_array());
    }
    egui::ColorImage::from_rgba_unmultiplied([nw, nh], &buf)
}

/// 将用户顺时针 90°×k 旋转映射为等价 EXIF 方向（1..8）。
pub fn rotation_to_exif(k: u8) -> u32 {
    match k % 4 {
        1 => 6,
        2 => 3,
        3 => 8,
        _ => 1,
    }
}

/// 就地对 RGBA 像素块应用亮度/对比度查找表。
pub fn apply_lut_rgba(rgba: &mut image::RgbaImage, brightness: f32, contrast: f32) {
    if brightness.abs() < 1e-4 && (contrast - 1.0).abs() < 1e-4 {
        return;
    }
    let t = lut(brightness, contrast);
    for p in rgba.pixels_mut() {
        p.0[0] = t[p.0[0] as usize];
        p.0[1] = t[p.0[1] as usize];
        p.0[2] = t[p.0[2] as usize];
    }
}

/// 对图像应用顺时针 90°×k 旋转。
pub fn apply_rotation(img: image::DynamicImage, k: u8) -> image::DynamicImage {
    match k % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img,
    }
}

/// 全分辨率烘焙：裁剪 → LUT → 旋转，供另存为使用。
pub fn apply_full(
    img: image::DynamicImage,
    st: &EditState,
    rotation: u8,
) -> image::DynamicImage {
    let img = match st.crop {
        Some(c) => {
            let (x, y, cw, ch) = crop_px(c, img.width() as usize, img.height() as usize);
            image::DynamicImage::ImageRgba8(
                image::imageops::crop_imm(&img, x as u32, y as u32, cw as u32, ch as u32)
                    .to_image(),
            )
        }
        None => img,
    };
    let mut rgba = img.to_rgba8();
    apply_lut_rgba(&mut rgba, st.brightness, st.contrast);
    apply_rotation(image::DynamicImage::ImageRgba8(rgba), rotation)
}

/// 显示坐标系（已烘焙旋转）里的归一化矩形 → 源坐标系（未旋转）矩形。
pub fn disp_to_src(k: u8, r: [f32; 4]) -> [f32; 4] {
    let map = |u: f32, v: f32| -> (f32, f32) {
        match k % 4 {
            1 => (v, 1.0 - u),
            2 => (1.0 - u, 1.0 - v),
            3 => (1.0 - v, u),
            _ => (u, v),
        }
    };
    let (x0, y0) = map(r[0], r[1]);
    let (x1, y1) = map(r[0] + r[2], r[1] + r[3]);
    [
        x0.min(x1),
        y0.min(y1),
        (x1 - x0).abs(),
        (y1 - y0).abs(),
    ]
}

/// 在已有裁剪基础上叠加新的相对裁剪（相对 = 相对当前裁剪区域）。
pub fn compose(old: Option<[f32; 4]>, rel: [f32; 4]) -> [f32; 4] {
    match old {
        Some(c) => [
            c[0] + rel[0] * c[2],
            c[1] + rel[1] * c[3],
            rel[2] * c[2],
            rel[3] * c[3],
        ],
        None => rel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_lut_is_linear() {
        let t = lut(0.0, 1.0);
        for i in 0..256 {
            assert_eq!(t[i] as usize, i);
        }
    }

    #[test]
    fn crop_px_clamps_to_image() {
        let (x, y, w, h) = crop_px([0.9, 0.9, 0.5, 0.5], 100, 50);
        assert!(x < 100 && y < 50);
        assert!(x + w <= 100 && y + h <= 50);
        assert!(w >= 1 && h >= 1);
    }

    #[test]
    fn preview_crop_changes_size() {
        let src = egui::ColorImage::from_rgba_unmultiplied([10, 8], &[128u8; 10 * 8 * 4]);
        let st = EditState {
            crop: Some([0.0, 0.0, 0.5, 0.5]),
            ..Default::default()
        };
        let out = apply_preview(&src, &st, 0);
        assert_eq!(out.resolution(), [5, 4]);
    }

    #[test]
    fn preview_rotation_swaps_dimensions() {
        let src = egui::ColorImage::from_rgba_unmultiplied([10, 8], &[255u8; 10 * 8 * 4]);
        let out = apply_preview(&src, &EditState::default(), 1);
        assert_eq!(out.resolution(), [8, 10]);
    }

    #[test]
    fn disp_to_src_inverts_quarter_rotation() {
        // 顺时针 90° 后，显示图的上半部分对应源图左半部分
        let src_rect = disp_to_src(1, [0.0, 0.0, 1.0, 0.5]);
        assert!((src_rect[0] - 0.0).abs() < 1e-5);
        assert!((src_rect[2] - 0.5).abs() < 1e-5);
        assert!((src_rect[1] - 0.0).abs() < 1e-5);
        assert!((src_rect[3] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn compose_relative_to_existing_crop() {
        let c = compose(Some([0.2, 0.2, 0.4, 0.4]), [0.5, 0.5, 0.5, 0.5]);
        assert!((c[0] - 0.4).abs() < 1e-5);
        assert!((c[2] - 0.2).abs() < 1e-5);
    }
}
