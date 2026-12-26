//! Interactive oscilloscope-style waveform widget with loop & clipping overlays.

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use toneloom_core::riff::SmplChunk;

use crate::theme::{ACCENT_TEAL, BG_INPUT, BORDER_SUBTLE, STATUS_FAIL, STATUS_WARN, TEXT_MUTED};

pub fn draw_waveform(
    ui: &mut egui::Ui,
    peaks: &[(f32, f32)],
    duration_secs: f64,
    num_frames: Option<u64>,
    smpl: Option<&SmplChunk>,
    height: f32,
) {
    let desired = Vec2::new(ui.available_width().max(160.0), height);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    // Background + subtle border
    painter.rect_filled(rect, CornerRadius::same(6), BG_INPUT);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let mid_y = rect.center().y;
    let half_h = (rect.height() * 0.44).max(4.0);

    // Subtle horizontal guide lines (-6 dB and 0 line)
    let guide_color = Color32::from_rgba_unmultiplied(138, 150, 170, 35);
    painter.line_segment(
        [Pos2::new(rect.left(), mid_y), Pos2::new(rect.right(), mid_y)],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(138, 150, 170, 70)),
    );
    painter.line_segment(
        [
            Pos2::new(rect.left(), mid_y - half_h * 0.5),
            Pos2::new(rect.right(), mid_y - half_h * 0.5),
        ],
        Stroke::new(1.0_f32, guide_color),
    );
    painter.line_segment(
        [
            Pos2::new(rect.left(), mid_y + half_h * 0.5),
            Pos2::new(rect.right(), mid_y + half_h * 0.5),
        ],
        Stroke::new(1.0_f32, guide_color),
    );

    // Loop overlay from RIFF smpl chunk
    if let (Some(smpl_chunk), Some(total_frames)) = (smpl, num_frames)
        && total_frames > 0
    {
        for lp in &smpl_chunk.loops {
            let x0 = rect.left() + (lp.start as f32 / total_frames as f32) * rect.width();
            let x1 = rect.left() + (lp.end as f32 / total_frames as f32) * rect.width();
            let loop_rect = Rect::from_min_max(
                Pos2::new(x0.clamp(rect.left(), rect.right()), rect.top() + 1.0),
                Pos2::new(x1.clamp(rect.left(), rect.right()), rect.bottom() - 1.0),
            );
            painter.rect_filled(
                loop_rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(245, 158, 11, 32),
            );
            painter.line_segment(
                [
                    Pos2::new(loop_rect.left(), rect.top()),
                    Pos2::new(loop_rect.left(), rect.bottom()),
                ],
                Stroke::new(1.5_f32, STATUS_WARN),
            );
            painter.line_segment(
                [
                    Pos2::new(loop_rect.right(), rect.top()),
                    Pos2::new(loop_rect.right(), rect.bottom()),
                ],
                Stroke::new(1.5_f32, STATUS_WARN),
            );
        }
    }

    if peaks.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No waveform data (select an audio asset)",
            egui::FontId::proportional(13.0),
            TEXT_MUTED,
        );
        return;
    }

    let n = peaks.len();
    let step_x = rect.width() / n as f32;
    let stroke_w = step_x.clamp(1.2, 3.0);

    for (i, &(mn, mx)) in peaks.iter().enumerate() {
        let x = rect.left() + (i as f32 + 0.5) * step_x;
        let y_top = mid_y - mx.clamp(-1.0, 1.0) * half_h;
        let y_bot = mid_y - mn.clamp(-1.0, 1.0) * half_h;
        let clipping = mx.abs() >= 0.99 || mn.abs() >= 0.99;
        let color = if clipping { STATUS_FAIL } else { ACCENT_TEAL };
        painter.line_segment(
            [Pos2::new(x, y_top), Pos2::new(x, y_bot.max(y_top + 1.0))],
            Stroke::new(stroke_w, color),
        );
    }

    // Hover crosshair with timestamp readout
    if let Some(pointer) = response.hover_pos() {
        let frac = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        painter.line_segment(
            [
                Pos2::new(pointer.x, rect.top()),
                Pos2::new(pointer.x, rect.bottom()),
            ],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(232, 237, 245, 110)),
        );
        let t = duration_secs * f64::from(frac);
        let label = format!("{t:.3}s");
        painter.text(
            Pos2::new((pointer.x + 6.0).min(rect.right() - 56.0), rect.top() + 6.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::monospace(11.0),
            Color32::WHITE,
        );
    }
}
