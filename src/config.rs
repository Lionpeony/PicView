//! 配置：TOML 持久化。
//! - Windows: `%APPDATA%\PicView\config.toml` / `%LOCALAPPDATA%\PicView\cache\thumbs`
//! - macOS: `~/Library/Application Support/PicView/config.toml` / `~/Library/Caches/PicView/thumbs`
//! - Linux: `$XDG_CONFIG_HOME/picview/config.toml` / `$XDG_CACHE_HOME/picview/thumbs`

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub last_dir: Option<PathBuf>,
    pub cache_enabled: bool,
    pub slide_interval_secs: f32,
    pub sort_key: String,
    pub sort_desc: bool,
    /// true = 打开图片时适应窗口；false = 1:1
    pub zoom_fit_default: bool,
    /// "dark" | "black" | "light"
    pub background: String,
    pub cache_limit_mb: u64,
    pub window_size: Option<[f32; 2]>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            last_dir: None,
            cache_enabled: true,
            slide_interval_secs: 2.5,
            sort_key: "name".to_owned(),
            sort_desc: false,
            zoom_fit_default: true,
            background: "dark".to_owned(),
            cache_limit_mb: 200,
            window_size: None,
        }
    }
}

fn resolve_config_path(
    appdata: Option<PathBuf>,
    xdg_config: Option<PathBuf>,
    home: Option<PathBuf>,
    os: &str,
) -> PathBuf {
    match os {
        "windows" => appdata
            .unwrap_or_else(std::env::temp_dir)
            .join("PicView")
            .join("config.toml"),
        "macos" => home
            .map(|h| h.join("Library").join("Application Support"))
            .unwrap_or_else(std::env::temp_dir)
            .join("PicView")
            .join("config.toml"),
        _ => xdg_config
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| home.map(|h| h.join(".config")))
            .unwrap_or_else(std::env::temp_dir)
            .join("picview")
            .join("config.toml"),
    }
}

fn resolve_cache_dir(
    local_appdata: Option<PathBuf>,
    xdg_cache: Option<PathBuf>,
    home: Option<PathBuf>,
    os: &str,
) -> PathBuf {
    match os {
        "windows" => local_appdata
            .unwrap_or_else(std::env::temp_dir)
            .join("PicView")
            .join("cache")
            .join("thumbs"),
        "macos" => home
            .map(|h| h.join("Library").join("Caches"))
            .unwrap_or_else(std::env::temp_dir)
            .join("PicView")
            .join("thumbs"),
        _ => xdg_cache
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| home.map(|h| h.join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
            .join("picview")
            .join("thumbs"),
    }
}

pub fn config_path() -> PathBuf {
    resolve_config_path(
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::consts::OS,
    )
}

pub fn cache_dir() -> PathBuf {
    resolve_cache_dir(
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::consts::OS,
    )
}

impl Config {
    pub fn load() -> Self {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        self.save_to(&config_path());
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = toml::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_keeps_last_dir() {
        let path =
            std::env::temp_dir().join(format!("picview_cfg_{}.toml", std::process::id()));
        let cfg = Config {
            last_dir: Some(PathBuf::from("F:/pics")),
            cache_enabled: false,
            slide_interval_secs: 1.5,
            sort_key: "size".to_owned(),
            sort_desc: true,
            zoom_fit_default: false,
            background: "black".to_owned(),
            cache_limit_mb: 64,
            window_size: Some([1000.0, 700.0]),
        };
        cfg.save_to(&path);
        let loaded = Config::load_from(&path);
        assert_eq!(loaded.last_dir, Some(PathBuf::from("F:/pics")));
        assert!(!loaded.cache_enabled);
        assert_eq!(loaded.sort_key, "size");
        assert!(loaded.sort_desc);
        assert!(!loaded.zoom_fit_default);
        assert_eq!(loaded.background, "black");
        assert_eq!(loaded.cache_limit_mb, 64);
        assert_eq!(loaded.window_size, Some([1000.0, 700.0]));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn missing_file_gives_default() {
        let loaded = Config::load_from(Path::new("F:/definitely/not/here.toml"));
        assert!(loaded.cache_enabled);
        assert_eq!(loaded.last_dir, None);
    }

    #[test]
    fn resolves_platform_standard_paths() {
        assert_eq!(
            resolve_config_path(Some(PathBuf::from("C:/AppData")), None, None, "windows"),
            PathBuf::from("C:/AppData/PicView/config.toml")
        );
        assert_eq!(
            resolve_cache_dir(Some(PathBuf::from("C:/LocalAppData")), None, None, "windows"),
            PathBuf::from("C:/LocalAppData/PicView/cache/thumbs")
        );
        assert_eq!(
            resolve_config_path(None, None, Some(PathBuf::from("/Users/alice")), "macos"),
            PathBuf::from("/Users/alice/Library/Application Support/PicView/config.toml")
        );
        assert_eq!(
            resolve_cache_dir(None, None, Some(PathBuf::from("/Users/alice")), "macos"),
            PathBuf::from("/Users/alice/Library/Caches/PicView/thumbs")
        );
        assert_eq!(
            resolve_config_path(
                None,
                Some(PathBuf::from("/custom/cfg")),
                Some(PathBuf::from("/home/bob")),
                "linux"
            ),
            PathBuf::from("/custom/cfg/picview/config.toml")
        );
        assert_eq!(
            resolve_cache_dir(None, None, Some(PathBuf::from("/home/bob")), "linux"),
            PathBuf::from("/home/bob/.cache/picview/thumbs")
        );
    }
}
