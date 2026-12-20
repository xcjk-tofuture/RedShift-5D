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
        "BFRT" => &[("F", "装载步兵，乘员从射击孔开火"), ("G / R", "整车卸客")],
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

pub(crate) fn draw(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) {
    let cam = &state.match_state.input.camera_3d;
    if !cam.unit_help_open
        || !cam.enabled
        || !cam.fps_active
        || state.match_state.paused()
        || !matches!(
            state.match_state.match_presentation.in_game_menu,
            crate::ui::pause_menu::InGameMenuState::Closed
        )
    {
        return;
    }
    let Some(id) = cam.fps_unit_id else {
        return;
    };
    let Some(rt) = state.match_state.sim_runtime.presentation() else {
        return;
    };
    let Some(actor) = state
        .match_state
        .sim_runtime
        .frame()
        .and_then(|f| f.object(id))
    else {
        return;
    };
    let kind = rt.simulation.interner().resolve(actor.type_ref());
    let Some(obj) = rt.resources.rules.object(kind) else {
        return;
    };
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
    let Some(overlay) = state
        .match_state
        .match_presentation
        .selection_overlay
        .as_ref()
    else {
        return;
    };
    let gpu = &state.renderer.gpu;
    let (vx, vy, vw, vh) = crate::app::input::camera::tactical_viewport_px(state);
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    let [left, top] = raster.point([vx as f32, vy as f32]);
    let w = (vw as f32 * raster.scale).min(gpu.config.width as f32 - left);
    let h = (vh as f32 * raster.scale).min(gpu.config.height as f32 - top);
    if w < 180. || h < 150. {
        return;
    }
    let font = &state.renderer.bit_font;
    let previous = font.set_raster(TextRaster::NATIVE);
    // Keep the teammate list at left and the aiming point clear.
    let width = (w * 0.47).min(560.).floor();
    let x = (left + w * 0.982 - width).round();
    let y = (top + h * 0.105).round();
    let line = (h * 0.038).clamp(22., 43.).round();
    let height = line * (rows.len() as f32 + 2.5);
    let unit = (line / 32.).max(0.75);
    let accent = [1.0, 0.57, 0.29];
    let plain = [0.93, 0.97, 1.0];
    let pad = (12. * unit).round();
    let hot = (64. * unit).round();
    let mut shapes = Vec::with_capacity(7);
    let mut letters = Vec::with_capacity(120);
    let mut rect = |px: f32, py: f32, rw: f32, rh: f32, tint, alpha| {
        shapes.push(SpriteInstance {
            position: [px.round(), py.round()],
            size: [rw.round(), rh.round()],
            uv_size: [1., 1.],
            tint,
            alpha,
            ..Default::default()
        });
    };
    let mut label = |s: &str, px: f32, mid: f32, max_w: f32, sz: f32, tint| {
        let scale =
            (line * sz / font.glyph_height().max(1.)).min(max_w / font.text_width(s).max(1) as f32);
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
    rect(x, y, width, height, [0.035, 0.075, 0.10], 0.94);
    rect(x, y, width, 3., accent, 1.);
    label(
        &name,
        x + pad,
        y + 0.68 * line,
        width - 2. * pad - hot,
        0.66,
        plain,
    );
    label(
        "? 关闭",
        x + width - hot,
        y + 0.68 * line,
        hot - pad,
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
        label(key, x + 1.45 * pad, mid, hot - 1.4 * pad, 0.50, accent);
        label(
            description,
            x + hot + 1.5 * pad,
            mid,
            width - hot - 2.5 * pad,
            0.53,
            plain,
        );
    }
    label(
        "V 接管 / 脱离     E 换人     F5 人称     ~ 锁视角",
        x + pad,
        y + height - line * 0.57,
        width - 2. * pad,
        0.46,
        [0.57, 0.8, 0.9],
    );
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
