//! Actor-specific quick reference, drawn in window pixels on both zoom paths.
//! Nothing is allocated, measured, uploaded or sent over the network while closed.
use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::TextRaster;
use crate::render::shell_text::ScissorRect;
use crate::sim::world::FpsEmbarkedKind;

type Row = (&'static str, &'static str);

fn abilities(
    code: &str,
    embarked: Option<FpsEmbarkedKind>,
    deployed: bool,
    transport: bool,
    can_land: bool,
    armed: bool,
) -> &'static [Row] {
    match embarked {
        Some(FpsEmbarkedKind::Garrison) => {
            return &[
                ("G", "撤出建筑内的驻军"),
                ("注意", "驻军状态优先于个人部署技能"),
            ];
        }
        Some(FpsEmbarkedKind::Transport) => return &[("G", "从载具卸客，可能同时释放其他乘员")],
        Some(FpsEmbarkedKind::Bunker) => return &[("F", "离开碉堡")],
        None => {}
    }
    match code {
        "GI" | "E1" if deployed => &[("左键", "阵地机枪射击"), ("G", "收起沙袋，恢复移动")],
        "GI" | "E1" => &[("G", "展开沙袋，改用机枪"), ("F", "进驻可驻守的建筑")],
        "GGI" if deployed => &[("左键", "导弹攻击装甲或空中目标"), ("G", "解除部署")],
        "GGI" => &[("G", "原地部署，切换反装甲和防空导弹")],
        "E2" | "CONS" | "INIT" => &[("F", "靠近可驻守的建筑后进驻"), ("G", "驻军时撤离建筑")],
        "ENGINEER" | "SENGINEER" | "YENGINEER" | "ENGI" => &[
            ("F", "接近后拆弹、修复友方建筑或占领"),
            ("F", "对准桥头小屋修桥"),
            ("注意", "带炸弹的目标优先拆弹"),
        ],
        "SPY" => &[
            ("G", "瞄准另一名存活步兵，复制伪装"),
            ("F", "靠近并渗透敌方建筑，消耗间谍"),
            ("注意", "军犬能识破伪装"),
        ],
        "GHOST" | "SEAL" | "CCOMAND" => &[
            ("F", "敌方可爆破建筑边缘 2.5 格内安放 C4"),
            ("左键", "近距瞄准建筑也能爆破，普通目标用枪"),
        ],
        "TANY" | "E7" => &[
            ("F", "近身对有效建筑、载具或舰船使用 C4"),
            ("左键", "双枪射击，不触发 C4"),
        ],
        "BORIS" => &[
            ("R", "切换步枪和激光空袭指示器"),
            ("左键", "激光标记建筑，呼叫米格空袭"),
            ("注意", "离开指示范围会丢失标记"),
        ],
        "SHK" => &[("F", "靠近己方磁暴线圈，为线圈充能"), ("左键", "电弧攻击")],
        "IVAN" | "CIVAN" => &[
            ("F", "靠近目标安放定时炸弹"),
            ("注意", "友军也可能成为炸弹载体"),
        ],
        "DESO" => &[
            ("G", "切换部署状态，部署后释放辐射"),
            ("注意", "污染会殃及友军，撤收后仍有残留"),
        ],
        "YURI" | "YURIPR" | "YURIX" => &[
            ("左键", "控制可受心灵影响的目标"),
            ("G", "以自身为中心释放心灵震荡波"),
        ],
        "MIND" => &[
            ("左键", "可同时控制多个目标"),
            ("注意", "超过安全数量后过载，持续自损"),
        ],
        "VIRUS" => &[("击杀", "击杀步兵后在其位置生成毒云")],
        "DOG" | "ADOG" | "YDOG" => &[("左键", "近身扑咬步兵，探测附近间谍")],
        "BRUTE" | "BRUT" => &[("左键", "近战攻击，面对装甲自动切换砸击")],
        "CLEG" => &[
            ("方向", "定向跃迁，距离越远恢复越慢"),
            ("左键", "持续照射目标将其抹除"),
        ],
        "CAOS" => &[("G", "近距离释放狂暴毒气，影响周围单位")],
        "TELE" => &[
            ("左键", "按住牵引敌车，松开释放"),
            ("建筑", "对建筑直接造成伤害，不能举起"),
        ],
        "SCHP" if deployed => &[("左键", "使用展开的地面重炮"), ("G", "收炮，恢复飞行")],
        "SCHP" => &[
            ("G", "在平坦空地降落并架炮"),
            ("F", "单独切换起降，不会架炮"),
            ("限制", "陡坡、悬崖边或受阻地点不能部署"),
        ],
        "AMCV" | "MCV" | "SMCV" | "PCV" => &[
            ("G", "转向并展开成建造厂"),
            ("条件", "预留平整空地，展开后交还指挥席"),
        ],
        "SMIN" => &[("G", "展开为奴隶矿场，转换后保留控制")],
        "YAREFN" => &[("G", "收起矿场，恢复移动形态")],
        "CMIN" => &[
            ("F", "在矿区采矿"),
            ("R", "传回己方精炼厂"),
            ("G", "在厂旁手动卸矿"),
        ],
        "HARV" => &[
            ("F", "在矿区采矿"),
            ("R", "自动驶回己方精炼厂"),
            ("G", "在厂旁手动卸矿"),
        ],
        "FV" => &[
            ("F", "接乘员，车载武器随乘员变化"),
            ("G / R", "卸客，恢复空车武器"),
        ],
        "BFRT" if transport => &[
            ("F", "装载地图允许的友方单位，乘员从射击孔开火"),
            ("G / R", "整车卸客"),
        ],
        "SHAD" | "HIND" => &[
            ("F", "先落地，再对准附近乘客装载"),
            ("F", "载人后对空地起飞"),
            ("G / R", "落地后卸客"),
        ],
        "BSUB" => &[
            ("左键", "海面或舰船自动发射鱼雷"),
            ("左键", "岸上目标自动发射巡航导弹"),
            ("条件", "对地需停稳、导弹就绪，无需按 R"),
        ],
        "V3" | "DRED" | "DREAD" | "VLAD" => &[
            ("左键", "停稳后指定目标，等待弹体就绪"),
            ("注意", "已离架的导弹不能改点"),
        ],
        "DLPH" => &[
            ("左键", "声波沿前方区域贯穿多个目标"),
            ("F", "解救附近被乌贼缠住的友舰"),
        ],
        "SQD" => &[("左键", "缠住可攻击的敌舰并持续伤害")],
        "DISK" => &[
            ("悬停", "敌方电厂上空断电，矿厂上空吸金"),
            ("悬停", "压制带武器的防御建筑"),
        ],
        "DRON" => &[("左键", "接触目标车辆后钻入车体寄生")],
        "MGTK" => &[("伪装", "静止并停火后伪装，移动或射击解除")],
        "ROBO" => &[("条件", "依赖己方遥控中心和充足电力")],
        "YTNK" | "GATT" => &[("左键", "连续射击逐级升档，停火后降档")],
        "CARRIER" => &[("左键", "指定目标，派出就绪的舰载机")],
        "DEST" => &[("左键", "水面用舰炮，水下目标调用反潜机")],
        "DTRUCK" | "TERROR" | "TRST" => &[
            ("F", "立即自爆，消耗当前单位"),
            ("注意", "自爆卡车还会在爆点留下辐射"),
        ],
        "BEAG" | "ORCA" | "FALC" => &[("R", "返回可用机场补弹")],
        "ZEP" => &[("左键", "对下方地面目标投放炸弹")],
        _ if transport => &[
            ("F", "接近己方单位装载，满员不卸客"),
            ("G / R", "在出口有空间时卸客"),
        ],
        _ if can_land => &[("F", "切换起飞和降落")],
        _ if armed => &[
            ("左键", "使用当前武器，目标需在有效范围内"),
            ("右键", "按住精瞄，松开还原"),
        ],
        _ => &[("交互", "当前单位没有已识别的直射武器")],
    }
}

enum ManualItem {
    Section(&'static str),
    Key(&'static str, &'static str),
}

const GLOBAL_MANUAL_ITEMS: &[ManualItem] = &[
    ManualItem::Section("视角与画面切换"),
    ManualItem::Key("F3", "切换 2D 战术地图 / 3D 立体战场"),
    ManualItem::Key("F4", "3D 透视 / 等距切换（直控时切第一 / 第三人称）"),
    ManualItem::Key("F5", "切换 3D 渲染风格（Shift+F5 快速轮换光影包）"),
    ManualItem::Key("~", "3D 锁定 / 解锁视角（锁定时左右键齐按拖转）"),
    ManualItem::Key("右键拖动", "3D 旋转俯仰视角 · 滚轮缩放 · Home 重置视角"),
    ManualItem::Key("WASD / Q E", "3D 自由平移 / 旋转镜头"),
    ManualItem::Section("第一 / 第三人称直控"),
    ManualItem::Key("V", "接管选中单位进入直控 / 脱离（未选单位进自由魂游）"),
    ManualItem::Key("E / 中键", "瞄准切换附近友军单位（含武装防御建筑）"),
    ManualItem::Key("~ / M", "解锁鼠标指针 / 开关左下雷达小窗"),
    ManualItem::Key("空格 / C", "自由魂游与直升机垂直上升 / 下降"),
    ManualItem::Key("?", "接管单位时按 ? 查看该单位专属按键"),
    ManualItem::Section("显示开关与数值面板"),
    ManualItem::Key("F6 / F7", "开关 3D 黑雾（单人/观战） / 开关 3D 伤害飘字"),
    ManualItem::Key("F8", "打开 / 关闭 3D 光影与显示数值面板（Shift+F8 切包）"),
    ManualItem::Key("F11", "联机局内切换指挥官 / 驾驶员角色"),
];

fn help_chrome_allowed(state: &AppState) -> bool {
    !state.match_state.paused()
        && !state.match_state.input.camera_3d.mc_shader_ui_open
        && matches!(
            state.match_state.match_presentation.in_game_menu,
            crate::ui::pause_menu::InGameMenuState::Closed
        )
}

fn help_viewport_native(state: &AppState) -> Option<[f32; 4]> {
    let gpu = &state.renderer.gpu;
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    let [left, top] = raster.point([vx as f32, vy as f32]);
    let w = (vw as f32 * raster.scale).min(gpu.config.width as f32 - left);
    let h = (vh as f32 * raster.scale).min(gpu.config.height as f32 - top);
    (w >= 180. && h >= 150.).then_some([left, top, w, h])
}

fn help_button_rect(state: &AppState) -> Option<[f32; 4]> {
    if !help_chrome_allowed(state) {
        return None;
    }
    let [left, top, w, h] = help_viewport_native(state)?;
    let size = (h * 0.036).clamp(24., 34.).round();
    let x = (left + w - size - 10.).round();
    let y = (top + 10.).round();
    Some([x, y, size, size])
}

fn cursor_native_px(state: &AppState) -> [f32; 2] {
    let (cx, cy) = state.match_state.input.cursor_px();
    let (cx, cy) = (cx as f32, cy as f32);
    if let Some(raster) = super::window_ui::dialog_raster(state) {
        raster.point([cx, cy])
    } else {
        let gpu = &state.renderer.gpu;
        let rw = state.render_width().max(1) as f32;
        let rh = state.render_height().max(1) as f32;
        [
            cx * (gpu.config.width as f32 / rw),
            cy * (gpu.config.height as f32 / rh),
        ]
    }
}

pub(crate) fn handle_mouse(
    state: &mut AppState,
    button: winit::event::MouseButton,
    pressed: bool,
) -> bool {
    if button != winit::event::MouseButton::Left {
        return false;
    }
    let Some([bx, by, bw, bh]) = help_button_rect(state) else {
        return false;
    };
    let [mx, my] = cursor_native_px(state);
    let hit_btn = mx >= bx && mx <= bx + bw && my >= by && my <= by + bh;
    if hit_btn {
        if pressed {
            state.match_state.input.camera_3d.unit_help_open =
                !state.match_state.input.camera_3d.unit_help_open;
            state.platform.window.request_redraw();
        }
        return true;
    }
    false
}

pub(crate) fn draw(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) {
    let Some([bx, by, bw, bh]) = help_button_rect(state) else {
        return;
    };
    let Some([left, top, w, h]) = help_viewport_native(state) else {
        return;
    };
    let Some(overlay) = state
        .match_state
        .match_presentation
        .selection_overlay
        .as_ref()
    else {
        return;
    };
    let cam = &state.match_state.input.camera_3d;
    let is_open = cam.unit_help_open;
    let is_actor_mode = cam.enabled && cam.fps_active && cam.fps_unit_id.is_some();
    let [mx, my] = cursor_native_px(state);
    let hovered = mx >= bx && mx <= bx + bw && my >= by && my <= by + bh;

    let gpu = &state.renderer.gpu;
    let font = &state.renderer.bit_font;
    let previous = font.set_raster(TextRaster::NATIVE);
    let accent = [1.0, 0.57, 0.29];
    let plain = [0.93, 0.97, 1.0];
    let muted = [0.57, 0.80, 0.90];
    let mut shapes = Vec::with_capacity(if is_open { 40 } else { 6 });
    let mut letters = Vec::with_capacity(if is_open { 420 } else { 4 });

    let mut rect = |px: f32, py: f32, rw: f32, rh: f32, tint: [f32; 3], alpha: f32| {
        shapes.push(SpriteInstance {
            position: [px.round(), py.round()],
            size: [rw.round(), rh.round()],
            uv_size: [1., 1.],
            tint,
            alpha,
            ..Default::default()
        });
    };
    // Always draw compact clickable `[ ? ]` toggle pill at top-right of tactical viewport.
    let btn_bg = if is_open {
        [0.14, 0.24, 0.30]
    } else if hovered {
        [0.11, 0.19, 0.24]
    } else {
        [0.04, 0.08, 0.11]
    };
    let btn_edge = if is_open || hovered {
        accent
    } else {
        [0.34, 0.49, 0.56]
    };
    rect(bx - 1., by - 1., bw + 2., bh + 2., btn_edge, 0.90);
    rect(bx, by, bw, bh, btn_bg, 0.88);
    let q_scale = (bh * 0.62 / font.glyph_height().max(1.))
        .min((bw - 4.) / font.text_width("?").max(1) as f32);
    let q_w = font.text_width("?") as f32 * q_scale;
    let q_h = font.glyph_height() * q_scale;
    letters.extend(font.build_text(
        "?",
        (bx + (bw - q_w) * 0.5).round(),
        (by + (bh - q_h) * 0.5).round(),
        q_scale,
        0.,
        if is_open || hovered { accent } else { plain },
        [0., 0.],
    ));

    let mut label = |s: &str, px: f32, mid: f32, max_w: f32, line_h: f32, sz: f32, tint| {
        let scale = (line_h * sz / font.glyph_height().max(1.))
            .min(max_w.max(8.) / font.text_width(s).max(1) as f32);
        letters.extend(font.build_text(
            s,
            px.round(),
            (mid - font.glyph_height() * scale * 0.5).round(),
            scale,
            0.,
            tint,
            [0., 0.],
        ));
    };

    if is_open && is_actor_mode {
        if let Some(id) = cam.fps_unit_id
            && let Some(rt) = state.match_state.sim_runtime.presentation()
            && let Some(actor) = state
                .match_state
                .sim_runtime
                .frame()
                .and_then(|f| f.object(id))
            && let Some(obj) = rt
                .resources
                .rules
                .object(rt.simulation.interner().resolve(actor.type_ref()))
        {
            let kind = rt.simulation.interner().resolve(actor.type_ref());
            let name = obj
                .ui_name
                .as_deref()
                .map(|key| state.csf_label(key, kind))
                .unwrap_or_else(|| kind.to_owned());
            let code = kind.to_ascii_uppercase();
            let rows = abilities(
                &code,
                cam.fps_embarked_kind,
                cam.fps_unit_is_deployed,
                cam.fps_unit_is_transport,
                cam.fps_unit_manual_vtol_capable,
                actor.fps_has_combat_weapon(),
            );
            let width = (w * 0.47).min(560.).floor();
            let x = (bx + bw - width).max(left + 8.).round();
            let y = (by + bh + 6.).round();
            let line = (h * 0.038).clamp(22., 40.).round();
            let height = line * (rows.len() as f32 + 2.5);
            let unit = (line / 32.).max(0.75);
            let pad = (12. * unit).round();
            let hot = (64. * unit).round();
            rect(x, y, width, height, [0.035, 0.075, 0.10], 0.94);
            rect(x, y, width, 3., accent, 1.);
            label(
                &name,
                x + pad,
                y + 0.68 * line,
                width - 2. * pad - hot,
                line,
                0.66,
                plain,
            );
            label(
                "? 关闭",
                x + width - hot,
                y + 0.68 * line,
                hot - pad,
                line,
                0.53,
                accent,
            );
            rect(
                x + pad,
                y + 1.2 * line,
                width - 2. * pad,
                1.,
                [0.25, 0.36, 0.39],
                1.,
            );
            for (i, (key, description)) in rows.iter().enumerate() {
                let mid = y + (1.8 + i as f32) * line;
                rect(
                    x + pad,
                    mid - line * 0.36,
                    hot - pad * 0.5,
                    line * 0.72,
                    [0.15, 0.22, 0.26],
                    1.,
                );
                label(key, x + 1.45 * pad, mid, hot - 1.4 * pad, line, 0.50, accent);
                label(
                    description,
                    x + hot + 1.5 * pad,
                    mid,
                    width - hot - 2.5 * pad,
                    line,
                    0.53,
                    plain,
                );
            }
            label(
                "V 接管 / 脱离     E 换人     F4 人称     ~ 锁视角",
                x + pad,
                y + height - line * 0.57,
                width - 2. * pad,
                line,
                0.46,
                muted,
            );
        }
    } else if is_open {
        // Non-unit / global mode: embedded RedShift-5D 3D & direct-control hotkey reference.
        let width = (w * 0.56).clamp(360., 640.).min(w - 16.).floor();
        let x = (bx + bw - width).max(left + 8.).round();
        let y = (by + bh + 6.).round();
        let max_panel_h = (top + h - y - 10.).max(180.);
        let total_rows = GLOBAL_MANUAL_ITEMS.len() as f32 + 2.4;
        let line = (max_panel_h / total_rows).clamp(18., 30.).floor();
        let height = (line * total_rows).min(max_panel_h).round();
        let unit = (line / 26.).max(0.72);
        let pad = (12. * unit).round();
        let key_col = (98. * unit).round();

        rect(x - 1., y - 1., width + 2., height + 2., [0.22, 0.36, 0.42], 0.92);
        rect(x, y, width, height, [0.032, 0.068, 0.095], 0.95);
        rect(x, y, width, 3., accent, 1.);
        label(
            "RedShift-5D 全局快捷键（3D / 直控 / 光影）",
            x + pad,
            y + 0.72 * line,
            width - 2. * pad - 68. * unit,
            line,
            0.66,
            plain,
        );
        label(
            "? / Esc 关闭",
            x + width - 78. * unit,
            y + 0.72 * line,
            72. * unit,
            line,
            0.48,
            accent,
        );
        rect(
            x + pad,
            y + 1.28 * line,
            width - 2. * pad,
            1.,
            [0.25, 0.38, 0.42],
            1.,
        );

        for (i, item) in GLOBAL_MANUAL_ITEMS.iter().enumerate() {
            let mid = y + (1.82 + i as f32) * line;
            match item {
                ManualItem::Section(title) => {
                    rect(
                        x + pad,
                        mid - line * 0.36,
                        width - 2. * pad,
                        line * 0.74,
                        [0.08, 0.16, 0.21],
                        0.95,
                    );
                    label(title, x + pad + 6., mid, width - 2. * pad - 12., line, 0.56, muted);
                }
                ManualItem::Key(key, desc) => {
                    rect(
                        x + pad,
                        mid - line * 0.34,
                        key_col - pad * 0.4,
                        line * 0.68,
                        [0.14, 0.21, 0.26],
                        1.,
                    );
                    label(key, x + pad + 6., mid, key_col - pad * 0.4 - 10., line, 0.50, accent);
                    label(
                        desc,
                        x + pad + key_col + 6.,
                        mid,
                        width - 2. * pad - key_col - 10.,
                        line,
                        0.54,
                        plain,
                    );
                }
            }
        }
    }

    font.set_raster(previous);
    let pool = &mut state.renderer.instance_pool;
    pool.upload(gpu, "rs5d_unit_help_shapes", &shapes);
    pool.upload(gpu, "rs5d_unit_help_text", &letters);
    let clip = ScissorRect {
        x: 0,
        y: 0,
        w: gpu.config.width,
        h: gpu.config.height,
    };
    let mut pass = state.renderer.window_ui.begin_pass(state, encoder, view);
    for (key, texture) in [
        ("rs5d_unit_help_shapes", overlay.white_texture()),
        ("rs5d_unit_help_text", font.atlas()),
    ] {
        if let Some((buffer, count)) = state.renderer.instance_pool.get(key) {
            pass.draw(texture, buffer, count, clip);
        }
    }
}

#[cfg(all(test, tests_app_presentation))]
mod tests {
    use super::*;
    #[test]
    fn cards_follow_loadout_and_context() {
        let card = |id, deploy| abilities(id, None, deploy, false, false, true);
        assert_ne!(card("SCHP", false), card("SCHP", true));
        assert!(card("BSUB", false).iter().all(|(k, _)| *k != "R"));
        assert!(card("CCOMAND", false)[0].1.contains("C4"));
        assert_eq!(
            abilities(
                "GI",
                Some(FpsEmbarkedKind::Bunker),
                false,
                false,
                false,
                true
            )[0]
            .0,
            "F"
        );
    }
}
