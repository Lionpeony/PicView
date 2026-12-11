//! 文件关联：注册 ProgID 与「打开方式」，走 HKCU 无需管理员权限。

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS};

pub const PROG_ID: &str = "PicView.Image";
const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "avif", "heic", "heif",
];

fn exe_path() -> std::io::Result<String> {
    Ok(std::env::current_exe()?.to_string_lossy().into_owned())
}

pub fn register() -> std::io::Result<()> {
    let exe = exe_path()?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = hkcu.open_subkey_with_flags("Software\\Classes", KEY_ALL_ACCESS)?;

    // ProgID：图标与打开命令
    let (prog, _) = classes.create_subkey(PROG_ID)?;
    prog.set_value("FriendlyTypeName", &"PicView 图片")?;
    prog.create_subkey("DefaultIcon")?
        .0
        .set_value("", &format!("\"{exe}\",0"))?;
    prog.create_subkey("shell\\open\\command")?
        .0
        .set_value("", &format!("\"{exe}\" \"%1\""))?;

    // 每种扩展名加入「打开方式」候选
    for ext in EXTENSIONS {
        classes
            .create_subkey(format!(".{ext}\\OpenWithProgids"))?
            .0
            .set_value(PROG_ID, &"")?;
    }

    // 让本程序出现在 Win10/11 的「默认应用」列表里
    hkcu.open_subkey_with_flags("Software", KEY_ALL_ACCESS)?
        .create_subkey("PicView\\Capabilities")?
        .0
        .set_value("ApplicationName", &"PicView")?;
    let caps = hkcu.open_subkey_with_flags("Software\\PicView\\Capabilities", KEY_ALL_ACCESS)?;
    caps.set_value("ApplicationDescription", &"快速纯本地的图片浏览器")?;
    let fa = caps.create_subkey("FileAssociations")?.0;
    for ext in EXTENSIONS {
        fa.set_value(format!(".{ext}"), &PROG_ID)?;
    }
    hkcu.open_subkey_with_flags("Software\\RegisteredApplications", KEY_ALL_ACCESS)?
        .set_value("PicView", &"Software\\PicView\\Capabilities")?;
    Ok(())
}

pub fn unregister() -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = hkcu.open_subkey_with_flags("Software\\Classes", KEY_ALL_ACCESS)?;
    let _ = classes.delete_subkey_all(PROG_ID);
    for ext in EXTENSIONS {
        if let Ok(k) =
            classes.open_subkey_with_flags(format!(".{ext}\\OpenWithProgids"), KEY_ALL_ACCESS)
        {
            let _ = k.delete_value(PROG_ID);
        }
    }
    if let Ok(ra) = hkcu.open_subkey_with_flags("Software\\RegisteredApplications", KEY_ALL_ACCESS)
    {
        let _ = ra.delete_value("PicView");
    }
    let _ = hkcu.delete_subkey_all("Software\\PicView");
    Ok(())
}
