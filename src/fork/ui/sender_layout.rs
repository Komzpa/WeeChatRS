use egui::{text::LayoutJob, FontId, Response, Ui};

use crate::fork::matrix::identity::{self, Identity};
use crate::relay::models::Line;
use crate::ui::{ansi::AnsiStyle, app::WeeChatApp, theme::AppTheme};

use super::{avatars, text};

pub(super) fn cap(ui: &Ui, upstream_cap: f32) -> f32 {
    upstream_cap.min((ui.available_width() * 0.48).min(260.0))
}

/// Preserve the relay's separate mode styling and any styled parts in the
/// visible name. Synthesized bridge names use the original nick's format.
pub(super) fn compact(job: &mut LayoutJob, offset: usize, identity: &Identity<'_>) {
    let mut out = LayoutJob {
        halign: job.halign,
        ..Default::default()
    };
    let Some(format) = job
        .sections
        .iter()
        .find(|s| s.byte_range.end.0 > offset)
        .map(|s| s.format.clone())
    else {
        return;
    };
    let original = &job.text[offset..];
    if original == identity.name && identity.qualifier.is_none() && identity.disambiguator.is_none()
    {
        return;
    }
    let keep = if original.starts_with(identity.name) {
        offset + identity.name.len()
    } else {
        offset
    };
    for section in &job.sections {
        let start = section.byte_range.start.0;
        let end = section.byte_range.end.0.min(keep);
        if start < end {
            out.append(
                &job.text[start..end],
                section.leading_space,
                section.format.clone(),
            );
        }
    }
    if keep == offset {
        out.append(identity.name, 0.0, format.clone());
    }
    {
        let mut muted = format;
        if muted.color != egui::Color32::PLACEHOLDER {
            muted.color = muted.color.gamma_multiply(0.72);
        }
        if let Some(qualifier) = identity.qualifier {
            out.append(&format!(" ·{qualifier}"), 0.0, muted.clone());
        }
        if let Some(suffix) = &identity.disambiguator {
            out.append(suffix, 0.0, muted);
        }
    }
    *job = out;
}

pub(super) fn measure(
    app: &WeeChatApp,
    ui: &Ui,
    buffer_id: &str,
    line: &Line,
    nick_mode: Option<(char, AnsiStyle)>,
    font: &FontId,
    theme: &AppTheme,
    budget: f32,
) -> f32 {
    let mut job = LayoutJob {
        halign: egui::Align::RIGHT,
        ..Default::default()
    };
    if let Some((mode, style)) = nick_mode {
        job.append(&mode.to_string(), 0.0, style.to_format(font.clone(), theme));
    }
    for section in &line.parsed_prefix {
        job.append(
            &section.text,
            0.0,
            section.style.to_format(font.clone(), theme),
        );
    }
    if author_job(app, buffer_id, line, &mut job).is_some() {
        if let Some((layout, reserved)) = avatar_layout(app, ui, &job, budget) {
            return (layout.width() + reserved).min(budget);
        }
    }
    text::layout_name_wrapped(ui, &job, budget, app.emoji_rendering)
        .map_or(0.0, |layout| layout.width().min(budget))
}

fn avatar_layout(
    app: &WeeChatApp,
    ui: &Ui,
    job: &LayoutJob,
    budget: f32,
) -> Option<(std::sync::Arc<text::NameLayout>, f32)> {
    let reserved = avatars::small_edge(app) + ui.spacing().item_spacing.x;
    // Egui rounds the wrapped galley to pixels. Round down the available
    // space first, allowing for floating-point noise when subtracting the slot.
    let scale = ui.pixels_per_point();
    let name_budget = (((budget - reserved) * scale) + 0.0001).floor() / scale;
    if name_budget <= 0.0 {
        return None;
    }
    let layout = text::layout_name_wrapped(ui, job, name_budget, app.emoji_rendering)?;
    (layout.width() <= name_budget).then_some((layout, reserved))
}

fn author_job<'a>(
    app: &'a WeeChatApp,
    buffer_id: &str,
    line: &'a Line,
    job: &mut LayoutJob,
) -> Option<Identity<'a>> {
    let identity = identity::sender(&app.fork.matrix, buffer_id, line)?;
    apply_author(job, line, &identity);
    Some(identity)
}

pub(super) fn apply_author(job: &mut LayoutJob, line: &Line, identity: &Identity<'_>) {
    let mode_len = job.text.len().saturating_sub(line.plain_prefix.len());
    let inline_mode = mode_prefix_len(&line.plain_prefix, identity.name);
    compact(job, mode_len + inline_mode, identity);
}

fn mode_prefix_len(prefix: &str, name: &str) -> usize {
    // An MXID or a display name can itself begin with a rank symbol.
    if prefix.starts_with(name) {
        return 0;
    }
    prefix.len() - prefix.trim_start_matches(['~', '&', '@', '%', '+']).len()
}

pub(super) fn author(
    app: &mut WeeChatApp,
    ui: &mut Ui,
    buffer_id: &str,
    line: &Line,
    job: &mut LayoutJob,
    budget: f32,
) -> Option<Response> {
    let identity = author_job(app, buffer_id, line, job);
    let tooltip = identity.map(|identity| format!("{}\n{}", identity.label(), identity.user_id));
    let with_avatar = tooltip.as_ref().and_then(|_| avatar_layout(app, ui, job, budget));
    let response = if let Some((layout, reserved)) = with_avatar {
        // The archive estimates row heights using this chat font. The UI Body
        // font can be taller, which would shift the viewport when rows reflow.
        let height = job.sections.first().map_or(0.0, |section| {
            ui.fonts_mut(|fonts| fonts.row_height(&section.format.font_id))
        });
        avatars::label_row(ui, egui::vec2(layout.width() + reserved, height), |ui| {
            let sender = identity::sender_id(&app.fork.matrix, buffer_id, line);
            let avatar = avatars::member_slot(app, ui, buffer_id, &line.plain_prefix, sender);
            let label = layout.show(ui, app, &job.text);
            if let Some(avatar) = avatar {
                label.union(avatar)
            } else {
                label
            }
        })
    } else {
        let layout = text::layout_name_wrapped(ui, job, budget, app.emoji_rendering)?;
        layout.show(ui, app, &job.text)
    };
    Some(if let Some(tooltip) = tooltip {
        response.on_hover_text(tooltip)
    } else {
        response
    })
}
