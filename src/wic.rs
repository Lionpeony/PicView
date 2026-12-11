//! Windows Imaging Component (WIC) 解码：复用系统 HEIF/AVIF 编解码器。
//! 系统未装对应扩展时会返回可读的错误提示。

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use image::DynamicImage;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppRGBA,
    IWICBitmapSource, IWICBitmapSourceTransform, IWICFormatConverter, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICBitmapTransformOptions,
    WICDecodeMetadataCacheOnDemand, WICRect,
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
