//! Windows Imaging Component (WIC) 解码：复用系统 HEIF/AVIF 编解码器。
//! 系统未装对应扩展时会返回可读的错误提示。

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use image::DynamicImage;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppRGBA,
    IWICBitmapFrameEncode, IWICBitmapSource, IWICBitmapSourceTransform, IWICFormatConverter,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapPaletteTypeCustom, WICBitmapTransformOptions, WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{Interface, PCWSTR};

/// 缩放解码：走 IWICBitmapSourceTransform，让编解码器按比例出图（JPEG 原生 DCT 缩放，
/// 不做整图 RGB 缓冲）。不支持时返回 Err，调用方回退整图解码。
pub fn decode_scaled(path: &Path, target_long: u32) -> Result<DynamicImage, String> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建 WIC 工厂失败: {e}"))?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR::from_raw(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("打开解码器失败: {e}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("读取图像帧失败: {e}"))?;
        let source: IWICBitmapSource = frame
            .cast()
            .map_err(|e| format!("转换位图源失败: {e}"))?;
        let (mut nw, mut nh) = (0u32, 0u32);
        source
            .GetSize(&mut nw, &mut nh)
            .map_err(|e| format!("获取尺寸失败: {e}"))?;
        if nw == 0 || nh == 0 {
            return Err("图像尺寸为 0".to_owned());
        }

        let transform: IWICBitmapSourceTransform = frame
            .cast()
            .map_err(|e| format!("该格式不支持缩放解码: {e}"))?;
        let scale = (target_long as f32 / nw.max(nh) as f32).min(1.0);
        let mut cw = ((nw as f32 * scale).round() as u32).max(1);
        let mut ch = ((nh as f32 * scale).round() as u32).max(1);
        transform
            .GetClosestSize(&mut cw, &mut ch)
            .map_err(|e| format!("缩放尺寸协商失败: {e}"))?;
        if cw == 0 || ch == 0 {
            return Err("缩放尺寸为 0".to_owned());
        }

        let rect = WICRect {
            X: 0,
            Y: 0,
            Width: nw as i32,
            Height: nh as i32,
        };
        let _ = rect;
        // 协商可用格式（JPEG 变换通常支持 24bppBGR）
        let mut want = GUID_WICPixelFormat24bppBGR;
        transform
            .GetClosestPixelFormat(&mut want)
            .map_err(|e| format!("格式协商失败: {e}"))?;
        let is_bgr24 = want == GUID_WICPixelFormat24bppBGR;
        let is_rgba = want == GUID_WICPixelFormat32bppRGBA;
        if !is_bgr24 && !is_rgba {
            return Err(format!("缩放解码不支持像素格式 {want:?}"));
        }
        let bpp = if is_bgr24 { 3 } else { 4 };
        let mut buf = vec![0u8; cw as usize * ch as usize * bpp];
        // 整图缩放：prc 传 null，尺寸用协商后的 cw/ch
        transform
            .CopyPixels(
                std::ptr::null(),
                cw,
                ch,
                &want,
                WICBitmapTransformOptions(0),
                cw * bpp as u32,
                &mut buf,
            )
            .map_err(|e| format!("缩放解码失败: {e}"))?;
        let rgba: Vec<u8> = if is_bgr24 {
            let mut v = Vec::with_capacity(cw as usize * ch as usize * 4);
            for px in buf.chunks_exact(3) {
                v.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            v
        } else {
            buf
        };
        let img = image::RgbaImage::from_raw(cw, ch, rgba)
            .ok_or_else(|| "缩放缓冲不匹配".to_owned())?;
        Ok(DynamicImage::ImageRgba8(img))
    }
}

/// 常驻的区域解码器：每次只解需要的矩形，避免整图 RGB 缓冲（Photos 同款思路）。
pub struct RegionDecoder {
    converter: IWICFormatConverter,
    width: u32,
    height: u32,
}

impl RegionDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("创建 WIC 工厂失败: {e}"))?;
            let decoder = factory
                .CreateDecoderFromFilename(
                    PCWSTR::from_raw(wide.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(|e| format!("打开解码器失败: {e}"))?;
            let frame = decoder
                .GetFrame(0)
                .map_err(|e| format!("读取图像帧失败: {e}"))?;
            let source: IWICBitmapSource = frame
                .cast()
                .map_err(|e| format!("转换位图源失败: {e}"))?;
            let converter = factory
                .CreateFormatConverter()
                .map_err(|e| format!("创建格式转换器失败: {e}"))?;
            converter
                .Initialize(
                    &source,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|e| format!("像素格式转换失败: {e}"))?;
            let (mut w, mut h) = (0u32, 0u32);
            converter
                .GetSize(&mut w, &mut h)
                .map_err(|e| format!("获取尺寸失败: {e}"))?;
            Ok(Self {
                converter,
                width: w,
                height: h,
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 只解码指定矩形（原生分辨率像素）。
    pub fn copy_region(&self, x: u32, y: u32, w: u32, h: u32) -> Result<image::RgbaImage, String> {
        if w == 0 || h == 0 {
            return Err("空区域".to_owned());
        }
        let rect = WICRect {
            X: x as i32,
            Y: y as i32,
            Width: w as i32,
            Height: h as i32,
        };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        unsafe {
            self.converter
                .CopyPixels(&rect, w * 4, &mut buf)
                .map_err(|e| format!("区域解码失败: {e}"))?;
        }
        image::RgbaImage::from_raw(w, h, buf).ok_or_else(|| "区域缓冲不匹配".to_owned())
    }

    /// 低内存区域缩放解码：将原生矩形 [x, y, w, h] 缩放到最长边 <= max_dim。
    /// 大区域按水平条带分批拷贝并下采样，单次条带缓冲上限约 16MB，避免 GB 级瞬时分配。
    pub fn copy_region_scaled(
        &self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        max_dim: u32,
    ) -> Result<image::RgbaImage, String> {
        if w == 0 || h == 0 || x >= self.width || y >= self.height {
            return Err("空区域或越界".to_owned());
        }
        let w = w.min(self.width - x);
        let h = h.min(self.height - y);
        let max_dim = max_dim.max(1);
        let (dst_w, dst_h) = if w.max(h) > max_dim {
            let scale = max_dim as f32 / w.max(h) as f32;
            (
                ((w as f32 * scale).round() as u32).max(1),
                ((h as f32 * scale).round() as u32).max(1),
            )
        } else {
            (w, h)
        };

        const STRIP_MAX_PIXELS: u64 = 4 * 1024 * 1024;
        if (w as u64) * (h as u64) <= STRIP_MAX_PIXELS {
            let region = self.copy_region(x, y, w, h)?;
            return Ok(if (dst_w, dst_h) == (w, h) {
                region
            } else {
                image::imageops::thumbnail(&region, dst_w, dst_h)
            });
        }

        let mut out = image::RgbaImage::new(dst_w, dst_h);
        let max_src_rows = (STRIP_MAX_PIXELS / (w as u64).max(1)).max(1) as u32;
        let rows_per_out = (h as f64 / dst_h as f64).max(1.0);
        let out_strip_h = ((max_src_rows as f64 / rows_per_out).floor() as u32).clamp(1, dst_h);

        let mut dy = 0u32;
        while dy < dst_h {
            let dh = out_strip_h.min(dst_h - dy);
            let sy0 = ((dy as u64 * h as u64) / dst_h as u64) as u32;
            let sy1 = (((dy + dh) as u64 * h as u64).div_ceil(dst_h as u64) as u32).min(h);
            let sh = sy1.saturating_sub(sy0).max(1).min(h - sy0);
            let strip = self.copy_region(x, y + sy0, w, sh)?;
            let scaled = image::imageops::thumbnail(&strip, dst_w, dh);
            let dst_off = dy as usize * dst_w as usize * 4;
            let len = dh as usize * dst_w as usize * 4;
            out.as_mut()[dst_off..dst_off + len].copy_from_slice(&scaled.as_raw()[..len]);
            dy += dh;
        }
        Ok(out)
    }

    /// 视口区域放大解码（支持全部 EXIF 方向 1..=8）：
    /// 将显示坐标系矩形 `disp_rect` 映射回未旋转原图坐标，低内存解码并校正方向后输出 `(tw, th)`。
    pub fn decode_viewport_region(
        &self,
        disp_rect: [u32; 4],
        orientation: u32,
        tw: u32,
        th: u32,
    ) -> Result<image::RgbaImage, String> {
        let tw = tw.max(1);
        let th = th.max(1);
        let [rx, ry, rw, rh] =
            crate::meta::map_disp_rect_to_raw(disp_rect, self.width, self.height, orientation);
        let raw_rgba = self.copy_region_scaled(rx, ry, rw, rh, tw.max(th))?;
        let oriented =
            crate::meta::apply_orientation(DynamicImage::ImageRgba8(raw_rgba), orientation)
                .to_rgba8();
        Ok(if oriented.dimensions() == (tw, th) {
            oriented
        } else {
            image::imageops::thumbnail(&oriented, tw, th)
        })
    }
}

/// 低内存缩放/区域解码入口（供编辑预览与大图降采样使用，输出最长边 <= max_dim，已应用 EXIF 方向）。
/// `disp_rect` 为已校正显示坐标系矩形 `[x, y, w, h]`；为 `None` 时解全图。
pub fn decode_region_scaled(
    path: &Path,
    disp_rect: Option<[u32; 4]>,
    orientation: u32,
    max_dim: u32,
) -> Result<DynamicImage, String> {
    let max_dim = max_dim.max(1);
    if disp_rect.is_none()
        && let Ok(img) = decode_scaled(path, max_dim)
    {
        let img = if img.width().max(img.height()) > max_dim {
            let (w, h) = (img.width(), img.height());
            let scale = max_dim as f32 / w.max(h) as f32;
            let tw = ((w as f32 * scale).round() as u32).max(1);
            let th = ((h as f32 * scale).round() as u32).max(1);
            DynamicImage::ImageRgba8(image::imageops::thumbnail(&img, tw, th))
        } else {
            img
        };
        return Ok(crate::meta::apply_orientation(img, orientation));
    }

    let rd = RegionDecoder::open(path)?;
    let (raw_w, raw_h) = rd.size();
    let [rx, ry, rw, rh] = match disp_rect {
        Some(r) => crate::meta::map_disp_rect_to_raw(r, raw_w, raw_h, orientation),
        None => [0, 0, raw_w, raw_h],
    };
    let rgba = rd.copy_region_scaled(rx, ry, rw, rh, max_dim)?;
    Ok(crate::meta::apply_orientation(
        DynamicImage::ImageRgba8(rgba),
        orientation,
    ))
}

/// 分块/流式烘焙导出（JPEG / PNG）：通过 WIC 区域解码 + 逐条带 WritePixels 编码，
/// 全程单条带缓冲约 16MB，避免 390MP 巨图另存为时整图加载 OOM。
pub fn save_edited_streaming(
    src: &Path,
    dst: &Path,
    st: &crate::edit::EditState,
    rotation: u8,
) -> Result<(), String> {
    let ext = dst
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let (container_guid, want_fmt, is_jpeg) = match ext.as_str() {
        "jpg" | "jpeg" => (GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, true),
        "png" => (GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, false),
        _ => return Err(format!("流式保存暂不支持扩展名 .{ext}")),
    };

    let tmp_path = dst.with_file_name(format!(
        ".{}.picview_tmp_{}",
        dst.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "out".to_owned()),
        std::process::id()
    ));

    let write_res = (|| -> Result<(), String> {
        let rd = RegionDecoder::open(src)?;
        let (raw_w, raw_h) = rd.size();
        let orient = crate::meta::orientation(src);
        let (disp_w, disp_h) = crate::meta::oriented_dims(raw_w, raw_h, orient);
        let (cx, cy, cw, ch) = match st.crop {
            Some(c) => {
                let (x, y, w, h) = crate::edit::crop_px(c, disp_w as usize, disp_h as usize);
                (x as u32, y as u32, w as u32, h as u32)
            }
            None => (0, 0, disp_w, disp_h),
        };
        let rot_exif = crate::edit::rotation_to_exif(rotation);
        let (out_w, out_h) = crate::meta::oriented_dims(cw, ch, rot_exif);
        if out_w == 0 || out_h == 0 {
            return Err("导出尺寸为 0".to_owned());
        }

        let wide_tmp: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("创建 WIC 工厂失败: {e}"))?;
            let stream = factory
                .CreateStream()
                .map_err(|e| format!("创建 WIC 流失败: {e}"))?;
            stream
                .InitializeFromFilename(PCWSTR::from_raw(wide_tmp.as_ptr()), GENERIC_WRITE.0)
                .map_err(|e| format!("打开输出文件失败: {e}"))?;

            let encoder = factory
                .CreateEncoder(&container_guid, std::ptr::null())
                .map_err(|e| format!("创建 WIC 编码器失败: {e}"))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| format!("初始化 WIC 编码器失败: {e}"))?;

            let mut frame: Option<IWICBitmapFrameEncode> = None;
            encoder
                .CreateNewFrame(&mut frame, std::ptr::null_mut())
                .map_err(|e| format!("创建编码帧失败: {e}"))?;
            let frame = frame.ok_or_else(|| "WIC 未返回编码帧".to_owned())?;
            frame
                .Initialize(None)
                .map_err(|e| format!("初始化编码帧失败: {e}"))?;
            frame
                .SetSize(out_w, out_h)
                .map_err(|e| format!("设置输出尺寸失败: {e}"))?;

            let mut fmt = want_fmt;
            frame
                .SetPixelFormat(&mut fmt)
                .map_err(|e| format!("设置输出像素格式失败: {e}"))?;
            let fmt_ok = if is_jpeg {
                fmt == GUID_WICPixelFormat24bppBGR
            } else {
                fmt == GUID_WICPixelFormat32bppBGRA || fmt == GUID_WICPixelFormat32bppRGBA
            };
            if !fmt_ok {
                return Err(format!("WIC 编码器返回不支持的像素格式: {fmt:?}"));
            }

            // 单条带像素上限 ~4M（16MB RGBA），390MP 巨图导出峰值保持在百 MB 内
            const STRIP_MAX_PIXELS: u64 = 4 * 1024 * 1024;
            let strip_h = (STRIP_MAX_PIXELS / (out_w as u64).max(1)).clamp(1, out_h as u64) as u32;
            let bpp = if is_jpeg { 3usize } else { 4usize };
            let stride = out_w * bpp as u32;
            let mut enc_buf = Vec::with_capacity(strip_h as usize * stride as usize);

            let mut oy = 0u32;
            while oy < out_h {
                let sh = strip_h.min(out_h - oy);
                let [sx, sy, sw, sh_c] =
                    crate::meta::map_disp_rect_to_raw([0, oy, out_w, sh], cw, ch, rot_exif);
                let disp_sub = [cx + sx, cy + sy, sw, sh_c];
                let [rx, ry, rw, rh] =
                    crate::meta::map_disp_rect_to_raw(disp_sub, raw_w, raw_h, orient);

                let raw_strip = rd.copy_region(rx, ry, rw, rh)?;
                let mut oriented =
                    crate::meta::apply_orientation(DynamicImage::ImageRgba8(raw_strip), orient)
                        .to_rgba8();
                crate::edit::apply_lut_rgba(&mut oriented, st.brightness, st.contrast);
                let final_strip =
                    crate::edit::apply_rotation(DynamicImage::ImageRgba8(oriented), rotation)
                        .to_rgba8();
                if final_strip.dimensions() != (out_w, sh) {
                    return Err(format!(
                        "流式条带尺寸不匹配: 实际 {:?}, 预期 ({out_w}, {sh})",
                        final_strip.dimensions()
                    ));
                }

                enc_buf.clear();
                if is_jpeg {
                    for px in final_strip.as_raw().chunks_exact(4) {
                        enc_buf.extend_from_slice(&[px[2], px[1], px[0]]);
                    }
                } else if fmt == GUID_WICPixelFormat32bppBGRA {
                    for px in final_strip.as_raw().chunks_exact(4) {
                        enc_buf.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                    }
                } else {
                    enc_buf.extend_from_slice(final_strip.as_raw());
                }

                frame
                    .WritePixels(sh, stride, &enc_buf)
                    .map_err(|e| format!("写入编码条带失败: {e}"))?;
                oy += sh;
            }

            frame
                .Commit()
                .map_err(|e| format!("提交编码帧失败: {e}"))?;
            encoder
                .Commit()
                .map_err(|e| format!("提交输出文件失败: {e}"))?;
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    if dst.exists() {
        std::fs::remove_file(dst).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("替换目标文件失败: {e}")
        })?;
    }
    std::fs::rename(&tmp_path, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("保存输出文件失败: {e}")
    })?;
    Ok(())
}

pub fn decode(path: &Path) -> Result<DynamicImage, String> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        // 已初始化时返回 S_FALSE / RPC_E_CHANGED_MODE，忽略即可
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("创建 WIC 工厂失败: {e}"))?;

        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR::from_raw(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("系统缺少该格式的解码器（请安装 HEIF/AV1 图像扩展）: {e}"))?;

        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("读取图像帧失败: {e}"))?;
        let source: IWICBitmapSource = frame
            .cast()
            .map_err(|e| format!("转换位图源失败: {e}"))?;

        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("创建格式转换器失败: {e}"))?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("像素格式转换失败: {e}"))?;

        let (mut w, mut h) = (0u32, 0u32);
        converter
            .GetSize(&mut w, &mut h)
            .map_err(|e| format!("获取尺寸失败: {e}"))?;
        if w == 0 || h == 0 {
            return Err("图像尺寸为 0".to_owned());
        }

        let mut buf = vec![0u8; w as usize * h as usize * 4];
        converter
            .CopyPixels(std::ptr::null(), w * 4, &mut buf)
            .map_err(|e| format!("复制像素失败: {e}"))?;

        let rgba = image::RgbaImage::from_raw(w, h, buf)
            .ok_or_else(|| "像素缓冲尺寸不匹配".to_owned())?;
        // shortcut: HEIC 容器内的 EXIF Orientation 未读取；升级点：IWICMetadataQueryReader("System.Photo.Orientation")
        Ok(DynamicImage::ImageRgba8(rgba))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_rgb_strips_jpeg(path: &Path, w: u32, h: u32) {
        let mut img = image::RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let rgb = if x < w / 3 {
                    [240, 10, 10]
                } else if x < (w * 2) / 3 {
                    [10, 240, 10]
                } else {
                    [10, 10, 240]
                };
                img.put_pixel(x, y, image::Rgb(rgb));
            }
        }
        img.save(path).unwrap();
    }

    #[test]
    fn decode_scaled_preserves_rgb_channel_order() {
        let path = std::env::temp_dir().join(format!("picview_wic_v1_{}.jpg", std::process::id()));
        write_rgb_strips_jpeg(&path, 400, 200);

        let scaled = decode_scaled(&path, 200).expect("WIC 缩放解码 JPEG 应成功");
        let rgba = scaled.to_rgba8();
        let (w, h) = rgba.dimensions();
        assert!(w > 0 && h > 0 && w <= 400);

        let left = rgba.get_pixel(w / 6, h / 2).0;
        let mid = rgba.get_pixel(w / 2, h / 2).0;
        let right = rgba.get_pixel((w * 5) / 6, h / 2).0;
        assert!(left[0] > 200 && left[1] < 50 && left[2] < 50, "左区应为红色: {left:?}");
        assert!(mid[1] > 200 && mid[0] < 50 && mid[2] < 50, "中区应为绿色: {mid:?}");
        assert!(right[2] > 200 && right[0] < 50 && right[1] < 50, "右区应为蓝色: {right:?}");

        let rd = RegionDecoder::open(&path).expect("WIC 区域解码打开应成功");
        assert_eq!(rd.size(), (400, 200));
        let region = rd.copy_region(0, 0, 400, 200).expect("区域拷贝应成功");
        let rl = region.get_pixel(50, 100).0;
        let rr = region.get_pixel(350, 100).0;
        assert!(rl[0] > 200 && rl[2] < 50, "区域解码左区应为红色: {rl:?}");
        assert!(rr[2] > 200 && rr[0] < 50, "区域解码右区应为蓝色: {rr:?}");

        // 奇数宽缩放（199px，非 4 字节对齐）验证 stride 无行偏移
        let odd_path =
            std::env::temp_dir().join(format!("picview_wic_v1_odd_{}.jpg", std::process::id()));
        write_rgb_strips_jpeg(&odd_path, 398, 198);
        let odd_scaled = decode_scaled(&odd_path, 199).expect("奇数宽 WIC 缩放解码应成功");
        let odd_rgba = odd_scaled.to_rgba8();
        let (ow, oh) = odd_rgba.dimensions();
        let ol = odd_rgba.get_pixel(ow / 6, oh - 2).0;
        let or = odd_rgba.get_pixel((ow * 5) / 6, oh - 2).0;
        assert!(ol[0] > 200 && ol[2] < 50, "奇数宽底行左区应为红色: {ol:?}");
        assert!(or[2] > 200 && or[0] < 50, "奇数宽底行右区应为蓝色: {or:?}");

        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&odd_path).ok();
    }

    #[test]
    fn decode_region_scaled_handles_png_crop_and_orientation() {
        let path = std::env::temp_dir().join(format!("picview_wic_reg_{}.png", std::process::id()));
        // PNG 不走 JPEG DCT 缩放，覆盖 RegionDecoder 路径与方向映射
        let mut img = image::RgbImage::new(300, 200);
        for y in 0..200 {
            for x in 0..300 {
                let rgb = if x < 150 { [220, 20, 20] } else { [20, 20, 220] };
                img.put_pixel(x, y, image::Rgb(rgb));
            }
        }
        img.save(&path).unwrap();

        // 全图缩放 <= 150，带 EXIF orientation=6（顺时针 90°）：300x200 → 100x150
        let full = decode_region_scaled(&path, None, 6, 150).expect("PNG 区域缩放解码应成功");
        assert_eq!((full.width(), full.height()), (100, 150));
        // 原图左半（红）旋转 90° 后在上半
        let top = full.to_rgba8().get_pixel(50, 25).0;
        let bot = full.to_rgba8().get_pixel(50, 125).0;
        assert!(top[0] > 200 && top[2] < 50, "上半应为红色: {top:?}");
        assert!(bot[2] > 200 && bot[0] < 50, "下半应为蓝色: {bot:?}");

        // 在显示坐标（200x300）上只裁下半区域（蓝色）：[0, 150, 200, 150]，限长边 100
        let crop = decode_region_scaled(&path, Some([0, 150, 200, 150]), 6, 100)
            .expect("带方向裁剪区域缩放解码应成功");
        assert_eq!((crop.width(), crop.height()), (100, 75));
        let px = crop.to_rgba8().get_pixel(50, 35).0;
        assert!(px[2] > 200 && px[0] < 50, "裁剪下半应为蓝色: {px:?}");

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn copy_region_scaled_multi_strip_preserves_vertical_bands() {
        let path =
            std::env::temp_dir().join(format!("picview_wic_strip_{}.png", std::process::id()));
        // 2500x1800 = 4.5M 像素 > STRIP_MAX_PIXELS(4M)，确保覆盖多条带分批拷贝路径
        let (w, h) = (2500u32, 1800u32);
        let mut raw = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            let color: [u8; 3] = if y < 600 {
                [230, 20, 20]
            } else if y < 1200 {
                [20, 230, 20]
            } else {
                [20, 20, 230]
            };
            let row = (y * w * 3) as usize;
            for x in 0..w as usize {
                raw[row + x * 3..row + x * 3 + 3].copy_from_slice(&color);
            }
        }
        image::RgbImage::from_raw(w, h, raw)
            .unwrap()
            .save(&path)
            .unwrap();

        let rd = RegionDecoder::open(&path).expect("打开大图 PNG 应成功");
        let scaled = rd
            .copy_region_scaled(0, 0, w, h, 500)
            .expect("多条带缩放解码应成功");
        assert_eq!(scaled.dimensions(), (500, 360));
        let top = scaled.get_pixel(250, 60).0;
        let mid = scaled.get_pixel(250, 180).0;
        let bot = scaled.get_pixel(250, 300).0;
        assert!(top[0] > 200 && top[2] < 50, "顶带应为红: {top:?}");
        assert!(mid[1] > 200 && mid[0] < 50, "中带应为绿: {mid:?}");
        assert!(bot[2] > 200 && bot[0] < 50, "底带应为蓝: {bot:?}");

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn save_edited_streaming_matches_apply_full_for_crop_lut_and_rotations() {
        let base = std::env::temp_dir().join(format!("picview_stream_save_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let src_path = base.join("src.png");

        // 构造非对称彩色图
        let (w, h) = (120u32, 80u32);
        let mut src = image::RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                src.put_pixel(
                    x,
                    y,
                    image::Rgba([
                        ((x * 2) % 256) as u8,
                        ((y * 3) % 256) as u8,
                        (((x + y) * 5) % 256) as u8,
                        255,
                    ]),
                );
            }
        }
        src.save(&src_path).unwrap();

        let st = crate::edit::EditState {
            crop: Some([0.1, 0.15, 0.7, 0.65]),
            brightness: 12.0,
            contrast: 1.15,
        };
        let src_dyn = DynamicImage::ImageRgba8(src);

        for rot in 0..4u8 {
            let expected = crate::edit::apply_full(src_dyn.clone(), &st, rot).to_rgba8();
            let out_png = base.join(format!("out_{rot}.png"));
            save_edited_streaming(&src_path, &out_png, &st, rot)
                .expect("流式导出 PNG 应成功");
            let actual = image::open(&out_png).unwrap().to_rgba8();
            assert_eq!(actual, expected, "rotation={rot} 流式导出 PNG 应与 apply_full 逐像素一致");

            let out_jpg = base.join(format!("out_{rot}.jpg"));
            save_edited_streaming(&src_path, &out_jpg, &st, rot)
                .expect("流式导出 JPEG 应成功");
            let jpg = image::open(&out_jpg).unwrap().to_rgba8();
            assert_eq!(jpg.dimensions(), expected.dimensions(), "rotation={rot} JPEG 尺寸应一致");
        }

        // 多条带流式保存验证（2500x1800 = 4.5M > 4M，旋转 90° + 裁剪）
        let big_src = base.join("big.png");
        let (bw, bh) = (2500u32, 1800u32);
        let mut big = vec![0u8; (bw * bh * 3) as usize];
        for y in 0..bh {
            let color: [u8; 3] = if y < 900 { [220, 30, 30] } else { [30, 30, 220] };
            let row = (y * bw * 3) as usize;
            for x in 0..bw as usize {
                big[row + x * 3..row + x * 3 + 3].copy_from_slice(&color);
            }
        }
        image::RgbImage::from_raw(bw, bh, big)
            .unwrap()
            .save(&big_src)
            .unwrap();
        let big_out = base.join("big_rot90.jpg");
        save_edited_streaming(&big_src, &big_out, &crate::edit::EditState::default(), 1)
            .expect("多条带大尺寸旋转 90° 流式导出 JPEG 应成功");
        let saved = image::open(&big_out).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (bh, bw));
        // 原图上半红、下半蓝；顺时针 90° 后左半蓝、右半红
        let left_px = saved.get_pixel(300, 1250).0;
        let right_px = saved.get_pixel(1500, 1250).0;
        assert!(left_px[2] > 180 && left_px[0] < 60, "左半应为蓝: {left_px:?}");
        assert!(right_px[0] > 180 && right_px[2] < 60, "右半应为红: {right_px:?}");

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn viewport_region_handles_exif_orientations_without_full_decode() {
        let path =
            std::env::temp_dir().join(format!("picview_wic_vp_exif_{}.png", std::process::id()));
        // 四象限不同色块：左上红、右上绿、左下蓝、右下黄（200x120）
        let (rw, rh) = (200u32, 120u32);
        let mut raw = image::RgbaImage::new(rw, rh);
        for y in 0..rh {
            for x in 0..rw {
                let c = match (x < rw / 2, y < rh / 2) {
                    (true, true) => [240, 10, 10, 255],
                    (false, true) => [10, 240, 10, 255],
                    (true, false) => [10, 10, 240, 255],
                    (false, false) => [240, 240, 10, 255],
                };
                raw.put_pixel(x, y, image::Rgba(c));
            }
        }
        raw.save(&path).unwrap();

        let rd = RegionDecoder::open(&path).expect("打开测试 PNG 应成功");
        let raw_dyn = DynamicImage::ImageRgba8(raw);

        for o in 1..=8u32 {
            let full_oriented = crate::meta::apply_orientation(raw_dyn.clone(), o);
            let (dw, dh) = crate::meta::oriented_dims(rw, rh, o);
            // 取显示坐标左上角局部区域放大（1/2 宽 x 1/2 高）
            let disp_rect = [0, 0, dw / 2, dh / 2];
            let actual = rd
                .decode_viewport_region(disp_rect, o, dw / 2, dh / 2)
                .expect("带方向视口区域解码应成功");
            let expected =
                image::imageops::crop_imm(&full_oriented, 0, 0, dw / 2, dh / 2).to_image();
            assert_eq!(actual, expected, "EXIF orientation={o} 区域放大像素应完全一致");
        }

        std::fs::remove_file(&path).ok();
    }
}
