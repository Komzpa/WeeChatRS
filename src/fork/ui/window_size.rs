use std::{collections::HashMap, path::Path};

use serde::Deserialize;

const WINDOW_KEY: &str = "window";

pub fn restore_legacy_size(app_id: &str, viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if let Some(size) = eframe::storage_dir(app_id).and_then(|dir| legacy_size(&dir.join("app.ron"))) {
        viewport.with_inner_size(size)
    } else {
        viewport
    }
}

pub(in crate::fork) fn legacy_size(path: &Path) -> Option<[f32; 2]> {
    let file = std::fs::read_to_string(path).ok()?;
    let settings: HashMap<String, String> = eframe::get_value(&RonText(&file), "app.ron")?;
    let window = RonText(settings.get(WINDOW_KEY)?);
    if eframe::get_value::<CurrentWindow>(&window, WINDOW_KEY).is_some() {
        return None;
    }
    let old: LegacyWindow = eframe::get_value(&window, WINDOW_KEY)?;
    let size = old.inner_size_points?;
    (size.is_finite() && size.x > 0.0 && size.y > 0.0).then_some([size.x, size.y])
}

// egui-winit 0.37 uses this schema for the native window settings. A successful
// decode leaves position, size and window mode entirely to eframe.
#[derive(Deserialize)]
struct CurrentWindow {
    #[serde(rename = "normal_geometry")]
    _geometry: Geometry,
    #[serde(rename = "fullscreen")]
    _fullscreen: bool,
    #[serde(rename = "maximized")]
    _maximized: bool,
}

#[derive(Deserialize)]
struct Geometry {
    #[serde(rename = "outer_position_pixels")]
    _outer_position: Option<egui::Pos2>,
    #[serde(rename = "scale_factor")]
    _scale_factor: f32,
    #[serde(rename = "inner_size_points")]
    _size: egui::Vec2,
}

#[derive(Deserialize)]
struct LegacyWindow {
    inner_size_points: Option<egui::Vec2>,
}

/// Adapt an already-read string to eframe's RON parser.
struct RonText<'a>(&'a str);

impl eframe::Storage for RonText<'_> {
    fn get_string(&self, _key: &str) -> Option<String> {
        Some(self.0.to_owned())
    }

    fn set_string(&mut self, _key: &str, _value: String) {}
    fn remove_string(&mut self, _key: &str) {}
    fn flush(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: &str = "(inner_position_pixels:None,outer_position_pixels:None,fullscreen:false,inner_size_points:Some((x:1920.0,y:2068.0)))";
    const CURRENT: &str = "(normal_geometry:(outer_position_pixels:Some((x:24.0,y:24.0)),scale_factor:1.0,inner_size_points:(x:1100.0,y:700.0)),fullscreen:false,maximized:false)";

    fn with_entry(path: &Path, entry: &str) -> Option<[f32; 2]> {
        let file = format!("{{\"window\":{entry:?}}}");
        std::fs::write(path, &file).unwrap();
        let size = legacy_size(path);
        assert_eq!(std::fs::read_to_string(path).unwrap(), file);
        size
    }

    #[test]
    fn reads_eframe_027_size_without_writing_storage() {
        let directory = tempfile::tempdir_in(".").unwrap();
        assert_eq!(
            with_entry(&directory.path().join("app.ron"), LEGACY),
            Some([1920.0, 2068.0])
        );
    }

    #[test]
    fn leaves_current_window_settings_to_eframe() {
        let directory = tempfile::tempdir_in(".").unwrap();
        let path = directory.path().join("app.ron");
        assert_eq!(with_entry(&path, CURRENT), None);
        // A readable current entry takes precedence even with a stale old-size field.
        let mixed = format!(
            "{},inner_size_points:Some((x:1920.0,y:2068.0)))",
            CURRENT.strip_suffix(')').unwrap()
        );
        assert_eq!(with_entry(&path, &mixed), None);
    }

    #[test]
    fn ignores_malformed_and_missing_storage() {
        let directory = tempfile::tempdir_in(".").unwrap();
        let path = directory.path().join("app.ron");
        assert_eq!(legacy_size(&path), None);
        assert!(!path.exists());
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(legacy_size(&path), None);
        assert_eq!(with_entry(&path, "garbage"), None);
        assert_eq!(
            with_entry(&path, "(inner_size_points:Some((x:0.0,y:600.0)))"),
            None
        );
    }
}
