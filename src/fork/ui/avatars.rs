use egui::{Color32, ColorImage, Rect, Ui};

use crate::{
    fork::matrix::{identity, media::Preview},
    relay::models::Buffer,
    ui::app::WeeChatApp,
};

pub(super) struct Avatar<'a> {
    pub name: &'a str,
    pub id: &'a str,
    pub uri: Option<&'a str>,
}

pub(super) fn room<'a>(app: &'a WeeChatApp, buffer: &'a Buffer) -> Option<Avatar<'a>> {
    let meta = app.fork.matrix.buffer(&buffer.id)?;
    if !matches!(buffer.kind.as_str(), "channel" | "private") || meta.is_thread() {
        return None;
    }
    Some(Avatar {
        name: &buffer.name,
        id: meta.room_id.as_deref()?,
        uri: meta.avatar_mxc.as_deref(),
    })
}

pub(super) fn member<'a>(
    app: &'a WeeChatApp,
    buffer: &str,
    name: &'a str,
    user: Option<&'a str>,
) -> Option<Avatar<'a>> {
    let id = user.or(app.fork.matrix.buffer(buffer)?.room_id.as_deref())?;
    let profile = user.and_then(|id| identity::roster(&app.fork.matrix, buffer)?.member(id));
    Some(Avatar {
        name: profile
            .map(|profile| profile.display_name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(name),
        id,
        uri: profile.and_then(|profile| profile.avatar_mxc.as_deref()),
    })
}

pub(in crate::fork) fn small_edge(app: &WeeChatApp) -> f32 {
    (app.font_size * 0.85).min(18.0)
}

pub(super) fn label_row<R>(ui: &mut Ui, size: egui::Vec2, draw: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), draw)
        .inner
}

pub(super) fn member_slot(
    app: &WeeChatApp,
    ui: &mut Ui,
    buffer: &str,
    name: &str,
    user: Option<&str>,
) -> Option<egui::Response> {
    let avatar = member(app, buffer, name, user)?;
    let size = small_edge(app);
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click());
    paint(app, ui, rect, buffer, avatar);
    Some(response)
}

pub(in crate::fork) fn thumbnail(image: &image::DynamicImage, edge: u32) -> ColorImage {
    let side = image.width().min(image.height());
    // Sample the centered square directly. Premultiplying as we sample keeps
    // transparent pixels from tinting the filter without copying the source.
    struct Crop<'a> {
        image: &'a image::DynamicImage,
        side: u32,
        x: u32,
        y: u32,
    }
    impl image::GenericImageView for Crop<'_> {
        type Pixel = image::Rgba<u8>;

        fn dimensions(&self) -> (u32, u32) {
            (self.side, self.side)
        }

        fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
            let mut pixel = self.image.get_pixel(self.x + x, self.y + y);
            let alpha = u16::from(pixel.0[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
            pixel
        }
    }
    let crop = Crop {
        image,
        side,
        x: (image.width() - side) / 2,
        y: (image.height() - side) / 2,
    };
    let mut rgba =
        image::imageops::resize(&crop, edge, edge, image::imageops::FilterType::Lanczos3);
    let radius = edge as f32 / 2.0;
    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let distance = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
        let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
        let alpha = pixel.0[3];
        for channel in &mut pixel.0 {
            *channel = (f32::from((*channel).min(alpha)) * coverage).round() as u8;
        }
    }
    ColorImage::from_rgba_premultiplied([edge as usize; 2], rgba.as_raw())
}

pub(in crate::fork) fn pixel_edge(size: f32, pixels_per_point: f32) -> u16 {
    (size * pixels_per_point).round().max(1.0) as u16
}

pub(in crate::fork) fn initial(name: &str) -> String {
    name.chars()
        .find(|ch| ch.is_alphanumeric())
        .map_or_else(|| "?".into(), |ch| ch.to_uppercase().to_string())
}

fn color(id: &str) -> Color32 {
    const PALETTE: [(u8, u8, u8); 8] = [
        (57, 92, 151),
        (91, 62, 154),
        (142, 54, 114),
        (151, 66, 57),
        (133, 85, 34),
        (56, 110, 46),
        (42, 106, 101),
        (47, 99, 138),
    ];
    let hash = id.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let (r, g, b) = PALETTE[hash as usize % PALETTE.len()];
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, Copy)]
enum Placeholder {
    Initial,
    Loading,
    Failed,
}

impl Placeholder {
    fn paint(self, ui: &Ui, rect: Rect, avatar: &Avatar<'_>) {
        let center = rect.center();
        let radius = rect.width() * 0.5;
        let fill = color(avatar.id);
        let painter = ui.painter();
        painter.circle_filled(center, radius, fill);
        let (label, ink) = match self {
            Self::Initial => (initial(avatar.name), Color32::WHITE),
            Self::Loading => ("…".into(), Color32::WHITE),
            Self::Failed => ("!".into(), Color32::from_rgb(255, 212, 157)),
        };
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(radius * 1.18),
            ink,
        );
    }
}

pub(super) fn paint(app: &WeeChatApp, ui: &Ui, rect: Rect, buffer: &str, avatar: Avatar<'_>) {
    if ui.is_sizing_pass() || !ui.is_rect_visible(rect) {
        return;
    }
    let placeholder = if app.show_inline_images {
        paint_media(app, ui, rect, buffer, avatar.uri)
    } else {
        Some(Placeholder::Initial)
    };
    if let Some(placeholder) = placeholder {
        placeholder.paint(ui, rect, &avatar);
    }
}

fn paint_media(
    app: &WeeChatApp,
    ui: &Ui,
    rect: Rect,
    buffer: &str,
    uri: Option<&str>,
) -> Option<Placeholder> {
    let Some(uri) = uri else {
        return Some(Placeholder::Initial);
    };
    let Some((conn, _)) = buffer.split_once('/') else {
        return Some(Placeholder::Failed);
    };
    let Some(super::previews::Source {
        key,
        client,
        buffer,
        target,
    }) = super::previews::source(app, buffer, conn, uri)
    else {
        return Some(Placeholder::Failed);
    };
    let pixels_per_point = ui.pixels_per_point();
    let edge = pixel_edge(rect.width(), pixels_per_point);
    let mut cache = app.fork.previews.borrow_mut();
    match cache.avatar(ui.ctx(), key, client, buffer, target, edge) {
        Preview::Image(texture) => {
            let size = f32::from(edge) / pixels_per_point;
            let min = rect.center() - egui::Vec2::splat(size * 0.5);
            let snap = |point: f32| (point * pixels_per_point).round() / pixels_per_point;
            let aligned = Rect::from_min_size(
                egui::pos2(snap(min.x), snap(min.y)),
                egui::Vec2::splat(size),
            );
            ui.painter().image(
                texture.id(),
                aligned,
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            None
        }
        Preview::Failed(_) => Some(Placeholder::Failed),
        Preview::Offscreen => Some(Placeholder::Initial),
        _ => Some(Placeholder::Loading),
    }
}
