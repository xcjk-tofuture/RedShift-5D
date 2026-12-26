//! Bottom-left AI order buttons for delegated RTS play, shared by 2D, 3D and
//! FPS layouts (`control_modes::order_buttons`). It is an input mirror: the
//! hit boxes come from the same geometry the clicks use.

use crate::app::AppState;
use crate::app::input::control_modes::{self, AiOrder, AiOrderVisual};
use crate::render::batch::SpriteInstance;

pub(super) fn instances(
    state: &AppState,
    camera: [f32; 2],
) -> (Vec<SpriteInstance>, Vec<SpriteInstance>) {
    let mut shapes = Vec::new();
    let mut text = Vec::new();
    let font = &state.renderer.bit_font;
    // Online in-match crew role-swap pill (top-center): shows current role, AI/FPS seats,
    // and clickable [F11] swap trigger when a valid role transition exists.
    if let Some(([left, top, right, bottom], _, action, label)) =
        control_modes::crew_swap_button(state)
    {
        let hovered = control_modes::crew_swap_hovered(state);
        let (fill, ink) = match (action.is_some(), hovered) {
            (true, true) => ([0.10, 0.22, 0.28], [0.95, 1.0, 0.72]),
            (true, false) => ([0.05, 0.13, 0.18], [0.48, 0.96, 0.78]),
            (false, _) => ([0.05, 0.08, 0.11], [0.70, 0.78, 0.85]),
        };
        let width = right - left;
        let height = bottom - top;
        let mut quad = |x, y, w, h, tint, alpha| {
            shapes.push(SpriteInstance {
                position: [x + camera[0], y + camera[1]],
                size: [w, h],
                uv_size: [1.0, 1.0],
                tint,
                alpha,
                ..Default::default()
            });
        };
        quad(left, top, width, height, fill, 0.90);
        quad(left, top, width, 2.0, ink, 0.95);
        quad(left, bottom - 2.0, width, 2.0, ink, 0.95);
        quad(left, top, 2.0, height, ink, 0.95);
        quad(right - 2.0, top, 2.0, height, ink, 0.95);
        let natural = font.text_width(&label).max(1) as f32;
        let scale = 0.85_f32.min((width - 12.0).max(8.0) / natural);
        let center = (left + right) * 0.5;
        text.extend(font.build_text(
            &label,
            center - natural * scale * 0.5,
            top + (height - 10.0 * scale) * 0.5,
            scale,
            0.0,
            ink,
            camera,
        ));
    }
    let Some(buttons) = control_modes::order_buttons(state) else {
        return (shapes, text);
    };
    let active = control_modes::active_ai_order(state);
    let pending = control_modes::pending_ai_order(state);
    let hovered = control_modes::pointed_order(state);
    for (order, [left, top, right, bottom]) in buttons {
        let visual = control_modes::order_visual(order, pending, active, hovered);
        let (fill, ink) = match visual {
            AiOrderVisual::Pending => ([0.20, 0.12, 0.04], [1.0, 0.75, 0.35]),
            AiOrderVisual::Active => ([0.04, 0.18, 0.13], [0.35, 1.0, 0.70]),
            AiOrderVisual::Hovered => ([0.11, 0.17, 0.22], [0.82, 0.95, 1.0]),
            AiOrderVisual::Idle => ([0.04, 0.07, 0.10], [0.62, 0.75, 0.82]),
        };
        let width = right - left;
        let height = bottom - top;
        let mut quad = |x, y, w, h, tint, alpha| {
            shapes.push(SpriteInstance {
                position: [x + camera[0], y + camera[1]],
                size: [w, h],
                uv_size: [1.0, 1.0],
                tint,
                alpha,
                ..Default::default()
            });
        };
        quad(left, top, width, height, fill, 0.95);
        // Every state keeps an edge cue: pending is outlined all round so a
        // pick waiting for its left click cannot be mistaken for the order
        // already driving the AI (which carries a solid bottom bar).
        match visual {
            AiOrderVisual::Pending => {
                quad(left, top, width, 2.0, ink, 1.0);
                quad(left, bottom - 2.0, width, 2.0, ink, 1.0);
                quad(left, top, 2.0, height, ink, 1.0);
                quad(right - 2.0, top, 2.0, height, ink, 1.0);
            }
            AiOrderVisual::Active => {
                quad(left, top, 2.0, height, ink, 1.0);
                quad(left, bottom - 2.0, width, 2.0, ink, 1.0);
            }
            AiOrderVisual::Hovered | AiOrderVisual::Idle => {
                quad(left, top, 2.0, height, ink, 1.0);
            }
        }
        let (label, icon) = ai_order_icon(order);
        let center = (left + right) * 0.5;
        let spacious = height >= 40.0;
        let pixel = if spacious { 2.0 } else { 1.0 };
        for (row, bits) in icon.iter().enumerate() {
            for (column, bit) in bits.bytes().enumerate() {
                if bit == b'#' {
                    quad(
                        center + (column as f32 - 4.5) * pixel,
                        top + 3.0 + row as f32 * pixel,
                        pixel,
                        pixel,
                        ink,
                        1.0,
                    );
                }
            }
        }
        let mut caption = |label, y, max_scale: f32| {
            let natural = font.text_width(label).max(1) as f32;
            let scale = max_scale.min((width - 6.0).max(8.0) / natural);
            text.extend(font.build_text(
                label,
                center - natural * scale * 0.5,
                y,
                scale,
                0.0,
                ink,
                camera,
            ));
        };
        if spacious {
            caption(label, bottom - 24.0, 0.85);
        }
        caption(order.shortcut_label(), bottom - 12.0, 0.85);
        // A short state tag names the distinction in words as well as colour,
        // where the button is wide enough for it not to sit over the icon.
        let tag = match visual {
            AiOrderVisual::Pending => Some("PICK"),
            AiOrderVisual::Active => Some("ON"),
            AiOrderVisual::Hovered | AiOrderVisual::Idle => None,
        };
        if let (Some(tag), true) = (tag, width >= 48.0) {
            let scale = 0.7;
            text.extend(font.build_text(
                tag,
                right - 4.0 - font.text_width(tag) as f32 * scale,
                top + 4.0,
                scale,
                0.0,
                ink,
                camera,
            ));
        }
    }
    (shapes, text)
}

fn ai_order_icon(order: AiOrder) -> (&'static str, [&'static str; 9]) {
    match order {
        AiOrder::Normal => (
            "正常",
            [
                "..#####..",
                ".#.....#.",
                "#.......#",
                "#...#...#",
                "#..###..#",
                "#...#...#",
                "#.......#",
                ".#.....#.",
                "..#####..",
            ],
        ),
        AiOrder::ActiveDefense => (
            "积极防御",
            [
                "#########",
                "#.......#",
                "#.#####.#",
                "#.#...#.#",
                "#.#.#.#.#",
                "#.#...#.#",
                "#..#.#..#",
                "...#.#...",
                "....#....",
            ],
        ),
        AiOrder::PlannedAttack => (
            "计划攻击",
            [
                "....#....",
                "...###...",
                "..#####..",
                "....#....",
                "..#.#.#..",
                ".##.#.##.",
                "#...#...#",
                "....#....",
                "...###...",
            ],
        ),
        AiOrder::PrecisionStrike => (
            "指定攻击",
            [
                "....#....",
                "..#####..",
                ".#..#..#.",
                ".#.....#.",
                "###.#.###",
                ".#.....#.",
                ".#..#..#.",
                "..#####..",
                "....#....",
            ],
        ),
        AiOrder::Occupy => (
            "区域驻守",
            [
                ".##......",
                ".####....",
                ".######..",
                ".####....",
                ".#.......",
                ".#...###.",
                ".#..#...#",
                ".#..#...#",
                "###..###.",
            ],
        ),
        AiOrder::RallyForce => (
            "集结部队",
            [
                "....#....",
                "...###...",
                "..#####..",
                ".........",
                "..#...#..",
                ".###.###.",
                "#########",
                "..#...#..",
                ".........",
            ],
        ),
    }
}
