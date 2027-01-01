//! Modern two-pane in-game Minecraft shaderpack, universal lighting (MC + SDR),
//! time-of-day, weather, and 3D style settings panel (`F8` to toggle, `Shift+F8`
//! to quick-cycle packs, `Esc` to close).
//!
//! Architecture:
//! - Single source of truth (`UiCard` + `build_current_cards`) consumed uniformly
//!   by rendering, click handling, slider dragging, mouse-wheel scrolling, and
//!   footer hover tooltips — zero index-drift bugs.
//! - Multi-level navigation encoded in `camera_3d.mc_shader_iris_screen: Option<String>`:
//!   - `None`: Home (quick sliders + 5 category cards)
//!   - `Some("__LIGHTING__")` / `"__SKY__"` / `"__WATER__"` / `"__POST__"`: Chinese category subpages
//!   - `Some("__IRIS_ROOT__")` / `"__IRIS_ROOT__/<Subscreen>/..."`: Authentic Iris `shaders.properties`
//!     menu tree with live-wired controls + honest `[未接入]` disabled placeholders (zero placebo controls).
//! - Universal lighting sliders work in BOTH F8 shaderpack mode and Vanilla/SDR mode
//!   (low-end GPU friendly) and persist automatically to `graphics_user.json`.

use crate::app::AppState;
use crate::render::batch::SpriteInstance;
use crate::render::bit_font::TextRaster;
use crate::render::iris_pack::IrisMenuEntry;
use crate::render::mc_shaderpack::{
    McEnvironmentState, McShaderpackConfig, McTimePhase, McWeatherKind, UserLightingConfig,
};
use crate::render::shell_text::ScissorRect;
use winit::event::MouseButton;

/// Sentinel drag row IDs stored inside `mc_shader_drag_row`.
const DRAG_TIME_SLIDER: usize = 10_001;
const DRAG_WEATHER_SLIDER: usize = 10_002;
const DRAG_CARD_BASE: usize = 20_000;

/// Built-in Chinese category screen keys.
const SCREEN_LIGHTING: &str = "__LIGHTING__";
const SCREEN_SKY: &str = "__SKY__";
const SCREEN_WATER: &str = "__WATER__";
const SCREEN_POST: &str = "__POST__";
const SCREEN_IRIS_ROOT: &str = "__IRIS_ROOT__";

const GRID_COLS: usize = 2;
const GRID_ROWS: usize = 5;
const GRID_PAGE_SIZE: usize = GRID_COLS * GRID_ROWS;

#[derive(Clone)]
enum SliderAction {
    // Universal lighting (works in BOTH MC and SDR, persisted to graphics_user.json)
    ShadowStrength,
    AmbientFill,
    SunIntensity,
    CloudShadowFactor,
    FogOfWarLift,
    ShadowDistanceScale,
    SsaoScale,
    Gamma,
    // Logarithmic time cycle speed (dragging auto-enables auto_time_cycle)
    TimeCycleSpeed,
    // Per-pack MC optical / post controls
    ShadowSoftness,
    SunPathRotation,
    CloudDensity,
    CloudHeight,
    CloudSpeed,
    StarBrightness,
    NightBrightness,
    LightShaftStrength,
    FogDensity,
    WaterWaveFreq,
    WaterWaveAmp,
    WaterWaveSpeed,
    WaterReflectBoost,
    WaterCaustics,
    WaterClarity,
    TerrainRelief,
    Exposure,
    Contrast,
    Saturation,
    Vibrance,
    BloomStrength,
    BloomThreshold,
    SharpenStrength,
    VignetteStrength,
    MotionBlurStrength,
    DofStrength,
    // Native Iris pack option slider
    IrisOption(String),
}

#[derive(Clone)]
enum ToggleAction {
    FxaaEnabled,
    ClassicWater,
    Fog3D,
    DamagePopups,
    IrisOption(String),
}

#[derive(Clone)]
enum StepperAction {
    TonemapMode,
    IrisOption(String),
}

#[derive(Clone)]
enum ButtonAction {
    ResetNeutralBaseline,
}

#[derive(Clone)]
enum UiCardKind {
    Slider {
        norm: f32,
        disp: String,
        action: SliderAction,
    },
    Toggle {
        on: bool,
        action: ToggleAction,
    },
    Stepper {
        disp: String,
        action: StepperAction,
    },
    Nav {
        target_path: String,
        badge: Option<String>,
    },
    Action {
        btn_label: String,
        action: ButtonAction,
    },
}

#[derive(Clone)]
struct UiCard {
    kind: UiCardKind,
    title: String,
    comment: String,
    disabled: bool,
    tag: Option<&'static str>,
}

fn slider_card(
    title: &str,
    comment: impl Into<String>,
    val: f32,
    lo: f32,
    hi: f32,
    disp: String,
    action: SliderAction,
    disabled: bool,
    tag: Option<&'static str>,
) -> UiCard {
    let norm = ((val - lo) / (hi - lo).max(1e-5)).clamp(0.0, 1.0);
    UiCard {
        kind: UiCardKind::Slider { norm, disp, action },
        title: title.to_string(),
        comment: comment.into(),
        disabled,
        tag,
    }
}

fn fmt_pct(v: f32, scale: f32) -> String {
    format!("{}%", (v * scale).round() as i32)
}

fn fmt_x(v: f32) -> String {
    format!("{v:.2}x")
}

fn mc_disabled_comment(base: &str, mc_on: bool) -> String {
    if mc_on {
        base.to_string()
    } else {
        format!("开启 F8 光影包后生效 · {base}")
    }
}

fn screen_breadcrumb(screen: Option<&str>, iris: Option<&crate::render::iris_pack::IrisPack>) -> String {
    match screen {
        None => "主页 · 常用速调与分类".to_string(),
        Some(SCREEN_LIGHTING) => "主页 › 光照与阴影（含无光影 SDR 通用项）".to_string(),
        Some(SCREEN_SKY) => "主页 › 天空与时间".to_string(),
        Some(SCREEN_WATER) => "主页 › 水面与地形".to_string(),
        Some(SCREEN_POST) => "主页 › 镜头与后期".to_string(),
        Some(path) if path == SCREEN_IRIS_ROOT => {
            let name = iris
                .map(|ip| short_pack_name(&ip.name))
                .unwrap_or_else(|| "原包".to_string());
            format!("主页 › {name} 原生菜单")
        }
        Some(path) if path.starts_with(SCREEN_IRIS_ROOT) => {
            let segs: Vec<String> = path
                .split('/')
                .skip(1)
                .map(|seg| {
                    iris.and_then(|ip| {
                        ip.screens
                            .get(seg)
                            .map(|s| s.label.clone())
                            .or_else(|| ip.lang.get(&format!("screen.{seg}")).cloned())
                    })
                    .unwrap_or_else(|| seg.to_string())
                })
                .collect();
            format!("原包菜单 › {}", segs.join(" › "))
        }
        Some(other) => format!("主页 › {other}"),
    }
}

fn pop_screen_path(cur: Option<&str>) -> Option<String> {
    let path = cur?;
    if let Some((parent, _)) = path.rsplit_once('/') {
        Some(parent.to_string())
    } else {
        None
    }
}

/// Build the unified card list for the current F8 navigation path.
/// Every consumer (draw, mouse click, drag, scroll, hover comment) reads ONLY this list.
fn build_current_cards(state: &AppState) -> Vec<UiCard> {
    let Some(world_3d) = state.renderer.world_3d_renderer.as_ref() else {
        return Vec::new();
    };
    let pack = world_3d.active_mc_shaderpack();
    let env = world_3d.mc_env();
    let ul = world_3d.user_lighting();
    let iris = world_3d.active_iris_pack();
    let mc_on = pack.enabled;
    let fog_on = state.match_state.input.camera_3d.fog_enabled;
    let dmg_on = state.match_state.input.camera_3d.damage_popups_enabled;
    let is_network = state.match_state.session_mode().is_network();
    let screen = state
        .match_state
        .input
        .camera_3d
        .mc_shader_iris_screen
        .as_deref();

    match screen {
        None => build_home_cards(pack, env, ul, iris, mc_on, fog_on, dmg_on, is_network),
        Some(SCREEN_LIGHTING) => build_lighting_cards(pack, ul, mc_on),
        Some(SCREEN_SKY) => build_sky_cards(pack, env, mc_on),
        Some(SCREEN_WATER) => build_water_cards(pack, mc_on),
        Some(SCREEN_POST) => build_post_cards(pack, ul, mc_on),
        Some(path) if path == SCREEN_IRIS_ROOT || path.starts_with(&format!("{SCREEN_IRIS_ROOT}/")) => {
            build_iris_tree_cards(path, iris)
        }
        _ => build_home_cards(pack, env, ul, iris, mc_on, fog_on, dmg_on, is_network),
    }
}

fn build_home_cards(
    pack: &McShaderpackConfig,
    env: &McEnvironmentState,
    ul: &UserLightingConfig,
    iris: Option<&crate::render::iris_pack::IrisPack>,
    mc_on: bool,
    fog_on: bool,
    dmg_on: bool,
    is_network: bool,
) -> Vec<UiCard> {
    let mut cards = Vec::with_capacity(11);
    // 6 quick-access sliders at top of Home
    cards.push(slider_card(
        "阴影浓度",
        "通用项：仅调明暗比例，不增加显卡负担（开不开光影均生效，默认柔和通透）",
        ul.shadow_strength,
        0.25,
        0.95,
        fmt_pct(ul.shadow_strength, 100.0),
        SliderAction::ShadowStrength,
        false,
        Some("通用"),
    ));
    cards.push(slider_card(
        "环境补光",
        "通用项：抬升阴影面与天空环境补光，不增加显卡负担（开不开光影均生效）",
        ul.ambient_fill,
        0.40,
        2.00,
        fmt_x(ul.ambient_fill),
        SliderAction::AmbientFill,
        false,
        Some("通用"),
    ));
    cards.push(slider_card(
        "曝光度",
        mc_disabled_comment("整体画面明亮曝光调节", mc_on),
        pack.exposure,
        0.45,
        2.00,
        fmt_x(pack.exposure),
        SliderAction::Exposure,
        !mc_on,
        None,
    ));
    cards.push(slider_card(
        "对比度",
        mc_disabled_comment("明暗层次对比度调节", mc_on),
        pack.contrast,
        0.65,
        1.65,
        fmt_x(pack.contrast),
        SliderAction::Contrast,
        !mc_on,
        None,
    ));
    cards.push(slider_card(
        "饱和度",
        mc_disabled_comment("色彩鲜艳程度（避免过饱和失真）", mc_on),
        pack.saturation,
        0.40,
        1.80,
        fmt_x(pack.saturation),
        SliderAction::Saturation,
        !mc_on,
        None,
    ));
    cards.push(slider_card(
        "Gamma / 亮度",
        mc_disabled_comment("中间调亮度曲线：专门抬亮暗部而不过曝亮部（默认 1.00）", mc_on),
        ul.gamma,
        0.50,
        2.00,
        fmt_x(ul.gamma),
        SliderAction::Gamma,
        !mc_on,
        None,
    ));

    // 5 category navigation cards
    cards.push(UiCard {
        kind: UiCardKind::Nav {
            target_path: SCREEN_LIGHTING.to_string(),
            badge: Some("8 项".to_string()),
        },
        title: "光照与阴影".to_string(),
        comment: "阴影浓度、环境补光、阳光强度、阴影距离、阴影柔和度、AO 接触阴影、云影强度、迷雾亮度（无光影同样可调）".to_string(),
        disabled: false,
        tag: None,
    });
    cards.push(UiCard {
        kind: UiCardKind::Nav {
            target_path: SCREEN_SKY.to_string(),
            badge: Some(McEnvironmentState::format_time_speed(env.time_cycle_speed)),
        },
        title: "天空与时间".to_string(),
        comment: "时间流逝速度、太阳轨迹倾角、云量/云高/云速、星空与夜晚亮度、丁达尔光束、大气雾".to_string(),
        disabled: false,
        tag: None,
    });
    cards.push(UiCard {
        kind: UiCardKind::Nav {
            target_path: SCREEN_WATER.to_string(),
            badge: Some("8 项".to_string()),
        },
        title: "水面与地形".to_string(),
        comment: "波纹密度、浪高、水流速度、水面反射、水下焦散、水体清澈度、地形凹凸、经典水效(DIY)".to_string(),
        disabled: false,
        tag: None,
    });
    cards.push(UiCard {
        kind: UiCardKind::Nav {
            target_path: SCREEN_POST.to_string(),
            badge: Some("14 项".to_string()),
        },
        title: "镜头与后期".to_string(),
        comment: "色调映射(TONEMAP)、泛光强度/阈值、锐化、FXAA 抗锯齿开关、镜头暗角、自然饱和度、动态模糊、景深、重置中性基准".to_string(),
        disabled: false,
        tag: None,
    });
    let iris_badge = iris.map(|ip| {
        let live = ip
            .options
            .keys()
            .filter(|k| McShaderpackConfig::is_iris_option_live(k))
            .count();
        format!("{live} 联动")
    });
    cards.push(UiCard {
        kind: UiCardKind::Nav {
            target_path: SCREEN_IRIS_ROOT.to_string(),
            badge: iris_badge,
        },
        title: "原包原生设置".to_string(),
        comment: if iris.is_some() {
            "按 MC 光影包 shaders.properties 原生树结构与汉化标签浏览，未接入参数灰显标注 [未接入]".to_string()
        } else {
            "在左侧选择一个真实 .zip / 文件夹 Iris 光影包后即可浏览其原生多级菜单".to_string()
        },
        disabled: iris.is_none(),
        tag: None,
    });
    cards.push(UiCard {
        kind: UiCardKind::Toggle {
            on: fog_on,
            action: ToggleAction::Fog3D,
        },
        title: "3D 战争迷雾 (F6)".to_string(),
        comment: if is_network {
            "联机对局中强制开启战争迷雾，不可关闭".to_string()
        } else {
            "单人/观战快速开关 3D 黑雾与战争迷雾（快捷键 F6）".to_string()
        },
        disabled: is_network,
        tag: Some("显示"),
    });
    cards.push(UiCard {
        kind: UiCardKind::Toggle {
            on: dmg_on,
            action: ToggleAction::DamagePopups,
        },
        title: "3D 伤害飘字 (F7)".to_string(),
        comment: "开关 3D 战场敌方受击飘字伤害数值（快捷键 F7）".to_string(),
        disabled: false,
        tag: Some("显示"),
    });
    cards
}

fn build_lighting_cards(
    pack: &McShaderpackConfig,
    ul: &UserLightingConfig,
    mc_on: bool,
) -> Vec<UiCard> {
    vec![
        slider_card(
            "阴影浓度",
            "通用项：控制实体投影减暗深度，仅调比例不增加显卡负担（无光影 SDR 与 MC 光影均生效）",
            ul.shadow_strength,
            0.25,
            0.95,
            fmt_pct(ul.shadow_strength, 100.0),
            SliderAction::ShadowStrength,
            false,
            Some("通用"),
        ),
        slider_card(
            "环境补光",
            "通用项：控制阴影面与天空环境光补亮倍率，不增加显卡负担（无光影 SDR 与 MC 光影均生效）",
            ul.ambient_fill,
            0.40,
            2.00,
            fmt_x(ul.ambient_fill),
            SliderAction::AmbientFill,
            false,
            Some("通用"),
        ),
        slider_card(
            "阳光直射强度",
            "通用项：控制太阳直射光漫反射强度，与环境光分离调节（无光影 SDR 与 MC 光影均生效）",
            ul.sun_intensity,
            0.40,
            2.00,
            fmt_x(ul.sun_intensity),
            SliderAction::SunIntensity,
            false,
            Some("通用"),
        ),
        slider_card(
            "战争迷雾亮度",
            "通用项：调节已探索但无视野区域的迷雾明度，避免非视野区过黑（无光影与光影均生效）",
            ul.fog_of_war_lift,
            0.15,
            0.45,
            fmt_pct(ul.fog_of_war_lift, 100.0),
            SliderAction::FogOfWarLift,
            false,
            Some("通用"),
        ),
        slider_card(
            "阴影覆盖距离",
            "通用项：缩放太阳阴影覆盖半径（调小更精细，调大远处建筑/单位也有阴影）",
            ul.shadow_distance_scale,
            0.50,
            2.00,
            fmt_x(ul.shadow_distance_scale),
            SliderAction::ShadowDistanceScale,
            false,
            Some("通用"),
        ),
        slider_card(
            "阴影柔和度",
            mc_disabled_comment("PCF 软阴影边缘半影宽度（调小更锐利，调大更柔和）", mc_on),
            pack.shadow_softness,
            0.65,
            2.85,
            fmt_x(pack.shadow_softness),
            SliderAction::ShadowSoftness,
            !mc_on,
            None,
        ),
        slider_card(
            "AO 接触阴影",
            mc_disabled_comment("屏幕空间接触环境光遮蔽（SSAO）倍率，0%=关闭可省性能", mc_on),
            ul.ssao_scale,
            0.00,
            1.50,
            fmt_pct(ul.ssao_scale, 100.0),
            SliderAction::SsaoScale,
            !mc_on,
            None,
        ),
        slider_card(
            "云影强度",
            mc_disabled_comment("独立控制飘动云影减暗比例（已与实体阴影解耦，不再把地面压成死黑）", mc_on),
            ul.cloud_shadow_factor,
            0.00,
            0.60,
            fmt_pct(ul.cloud_shadow_factor, 100.0),
            SliderAction::CloudShadowFactor,
            !mc_on,
            None,
        ),
    ]
}

fn build_sky_cards(
    pack: &McShaderpackConfig,
    env: &McEnvironmentState,
    mc_on: bool,
) -> Vec<UiCard> {
    let speed_norm = McEnvironmentState::time_speed_to_norm(env.time_cycle_speed);
    vec![
        UiCard {
            kind: UiCardKind::Slider {
                norm: speed_norm,
                disp: McEnvironmentState::format_time_speed(env.time_cycle_speed),
                action: SliderAction::TimeCycleSpeed,
            },
            title: "时间流逝速度".to_string(),
            comment: McEnvironmentState::format_time_speed_comment(env.time_cycle_speed),
            disabled: false,
            tag: Some("对数"),
        },
        slider_card(
            "太阳轨迹倾角",
            mc_disabled_comment("对应 MC sunPathRotation（±75°），调整日出日落斜角与阴影走向", mc_on),
            pack.sun_path_rotation_deg,
            -75.0,
            75.0,
            format!("{:+.0}°", pack.sun_path_rotation_deg.round()),
            SliderAction::SunPathRotation,
            !mc_on,
            None,
        ),
        slider_card(
            "云量密度",
            mc_disabled_comment("控制 3D 体积云覆盖率（0%=无云，100%=浓云）", mc_on),
            pack.cloud_density,
            0.0,
            1.0,
            fmt_pct(pack.cloud_density, 100.0),
            SliderAction::CloudDensity,
            !mc_on,
            None,
        ),
        slider_card(
            "云层高度",
            mc_disabled_comment("调整体积云层海拔高度（0.15x..2.0x，越低越贴近战场）", mc_on),
            pack.cloud_height,
            0.15,
            2.0,
            fmt_x(pack.cloud_height),
            SliderAction::CloudHeight,
            !mc_on,
            None,
        ),
        slider_card(
            "云层速度",
            mc_disabled_comment("调整云层随风飘移速度（0=静止）", mc_on),
            pack.cloud_speed,
            0.0,
            2.5,
            fmt_x(pack.cloud_speed),
            SliderAction::CloudSpeed,
            !mc_on,
            None,
        ),
        slider_card(
            "星空亮度",
            mc_disabled_comment("调整夜晚星空与银河可见亮度", mc_on),
            pack.star_brightness,
            0.0,
            2.0,
            fmt_pct(pack.star_brightness, 50.0),
            SliderAction::StarBrightness,
            !mc_on,
            None,
        ),
        slider_card(
            "夜晚亮度",
            mc_disabled_comment("调整夜间天空与月光环境照明亮度（避免死黑）", mc_on),
            pack.night_brightness,
            0.4,
            2.0,
            fmt_x(pack.night_brightness),
            SliderAction::NightBrightness,
            !mc_on,
            None,
        ),
        slider_card(
            "丁达尔光束",
            mc_disabled_comment("太阳/月亮方向屏幕空间体积光束强度", mc_on),
            if pack.light_shafts_enabled { pack.light_shaft_strength } else { 0.0 },
            0.0,
            0.55,
            fmt_pct(if pack.light_shafts_enabled { pack.light_shaft_strength } else { 0.0 }, 100.0),
            SliderAction::LightShaftStrength,
            !mc_on,
            None,
        ),
        slider_card(
            "大气雾浓度",
            mc_disabled_comment("远处大气透视雾气浓度", mc_on),
            pack.fog_density,
            0.0,
            0.35,
            fmt_pct(pack.fog_density, 100.0),
            SliderAction::FogDensity,
            !mc_on,
            None,
        ),
    ]
}

fn build_water_cards(pack: &McShaderpackConfig, mc_on: bool) -> Vec<UiCard> {
    vec![
        slider_card(
            "波纹密度",
            mc_disabled_comment("直接修改水面波纹数量/频率", mc_on),
            pack.water_wave_freq,
            0.35,
            2.8,
            fmt_x(pack.water_wave_freq),
            SliderAction::WaterWaveFreq,
            !mc_on,
            None,
        ),
        slider_card(
            "浪高",
            mc_disabled_comment("直接修改水面波浪起伏高度与法线斜率", mc_on),
            pack.water_wave_amp,
            0.2,
            2.4,
            fmt_x(pack.water_wave_amp),
            SliderAction::WaterWaveAmp,
            !mc_on,
            None,
        ),
        slider_card(
            "水流速度",
            mc_disabled_comment("直接修改水面波浪流动速度", mc_on),
            pack.water_wave_speed,
            0.2,
            2.6,
            fmt_x(pack.water_wave_speed),
            SliderAction::WaterWaveSpeed,
            !mc_on,
            None,
        ),
        slider_card(
            "水面反射",
            mc_disabled_comment("调整水面天空/建筑镜面反射强度", mc_on),
            pack.water_reflect_boost,
            0.5,
            2.0,
            fmt_x(pack.water_reflect_boost),
            SliderAction::WaterReflectBoost,
            !mc_on,
            None,
        ),
        slider_card(
            "水下焦散",
            mc_disabled_comment("调整浅水区光斑焦散闪烁强度", mc_on),
            pack.water_caustics,
            0.0,
            2.5,
            fmt_x(pack.water_caustics),
            SliderAction::WaterCaustics,
            !mc_on,
            None,
        ),
        slider_card(
            "水体清澈度",
            mc_disabled_comment("控制水体吸收透明度（低值更深邃浑厚，高值更清澈见底）", mc_on),
            pack.water_clarity,
            0.3,
            2.0,
            fmt_x(pack.water_clarity),
            SliderAction::WaterClarity,
            !mc_on,
            None,
        ),
        slider_card(
            "地形凹凸",
            mc_disabled_comment("草地抬高、沙地凹陷与悬崖岩层立体置换强度", mc_on),
            pack.terrain_relief,
            0.0,
            1.5,
            fmt_x(pack.terrain_relief),
            SliderAction::TerrainRelief,
            !mc_on,
            None,
        ),
        UiCard {
            kind: UiCardKind::Toggle {
                on: pack.classic_water,
                action: ToggleAction::ClassicWater,
            },
            title: "经典水效(DIY)".to_string(),
            comment: mc_disabled_comment("开启后切回内置经典程序化波纹 + 双层浅水焦散 + 海岸白沫水效", mc_on),
            disabled: !mc_on,
            tag: None,
        },
    ]
}

fn build_post_cards(
    pack: &McShaderpackConfig,
    ul: &UserLightingConfig,
    mc_on: bool,
) -> Vec<UiCard> {
    let bloom_v = if pack.bloom_enabled { pack.bloom_strength } else { 0.0 };
    vec![
        UiCard {
            kind: UiCardKind::Stepper {
                disp: pack.tonemap.label().to_string(),
                action: StepperAction::TonemapMode,
            },
            title: "色调映射(TONEMAP)".to_string(),
            comment: mc_disabled_comment("实时切换 HDR 色调映射曲线（BSL / ACES / Uncharted2 / Reinhard）", mc_on),
            disabled: !mc_on,
            tag: None,
        },
        UiCard {
            kind: UiCardKind::Toggle {
                on: ul.fxaa_enabled,
                action: ToggleAction::FxaaEnabled,
            },
            title: "FXAA 抗锯齿".to_string(),
            comment: mc_disabled_comment("独立开关 FXAA 3.11 边缘抗锯齿（关闭后保留 CAS 锐化，体素边缘更锋利）", mc_on),
            disabled: !mc_on,
            tag: None,
        },
        slider_card(
            "曝光度",
            mc_disabled_comment("整体画面明亮曝光调节", mc_on),
            pack.exposure,
            0.45,
            2.0,
            fmt_x(pack.exposure),
            SliderAction::Exposure,
            !mc_on,
            None,
        ),
        slider_card(
            "Gamma / 亮度",
            mc_disabled_comment("中间调亮度曲线：专门抬起暗部而不炸高光（默认 1.00）", mc_on),
            ul.gamma,
            0.50,
            2.00,
            fmt_x(ul.gamma),
            SliderAction::Gamma,
            !mc_on,
            None,
        ),
        slider_card(
            "对比度",
            mc_disabled_comment("明暗层次对比度调节", mc_on),
            pack.contrast,
            0.65,
            1.65,
            fmt_x(pack.contrast),
            SliderAction::Contrast,
            !mc_on,
            None,
        ),
        slider_card(
            "饱和度",
            mc_disabled_comment("整体色彩鲜艳度", mc_on),
            pack.saturation,
            0.4,
            1.8,
            fmt_x(pack.saturation),
            SliderAction::Saturation,
            !mc_on,
            None,
        ),
        slider_card(
            "自然饱和度(Vibrance)",
            mc_disabled_comment("保护已鲜艳的阵营色，仅适度提亮偏灰的自然色（-0.4..+0.65）", mc_on),
            pack.vibrance,
            -0.40,
            0.65,
            format!("{:+.2}", pack.vibrance),
            SliderAction::Vibrance,
            !mc_on,
            None,
        ),
        slider_card(
            "泛光强度",
            mc_disabled_comment("HDR 亮部柔和泛光强度（0%=关闭）", mc_on),
            bloom_v,
            0.0,
            0.65,
            fmt_pct(bloom_v, 100.0),
            SliderAction::BloomStrength,
            !mc_on,
            None,
        ),
        slider_card(
            "泛光阈值",
            mc_disabled_comment("触发泛光的 HDR 亮度门槛（调高后仅让高能爆炸/电弧/光源发光）", mc_on),
            pack.bloom_threshold,
            0.25,
            2.20,
            fmt_x(pack.bloom_threshold),
            SliderAction::BloomThreshold,
            !mc_on,
            None,
        ),
        slider_card(
            "锐化清晰(CAS)",
            mc_disabled_comment("AMD FidelityFX CAS 抗振铃细节锐化（不受 FXAA 开关影响）", mc_on),
            pack.sharpen_strength,
            0.0,
            0.65,
            fmt_pct(pack.sharpen_strength, 100.0),
            SliderAction::SharpenStrength,
            !mc_on,
            None,
        ),
        slider_card(
            "镜头暗角(Vignette)",
            mc_disabled_comment("屏幕边缘电影感柔和压暗强度（0%=关闭）", mc_on),
            pack.vignette_strength,
            0.0,
            0.60,
            fmt_pct(pack.vignette_strength, 100.0),
            SliderAction::VignetteStrength,
            !mc_on,
            None,
        ),
        slider_card(
            "第一人称动态模糊",
            mc_disabled_comment("仅第一人称生效：转向与移动相机速度模糊（武器前景不糊）", mc_on),
            pack.motion_blur_strength,
            0.0,
            1.0,
            fmt_pct(pack.motion_blur_strength, 100.0),
            SliderAction::MotionBlurStrength,
            !mc_on,
            None,
        ),
        slider_card(
            "第一人称景深",
            mc_disabled_comment("仅第一人称生效：准星自动对焦，自然虚化远景与极近前景", mc_on),
            pack.dof_strength,
            0.0,
            1.0,
            fmt_pct(pack.dof_strength, 100.0),
            SliderAction::DofStrength,
            !mc_on,
            None,
        ),
        UiCard {
            kind: UiCardKind::Action {
                btn_label: "套用中性基准".to_string(),
                action: ButtonAction::ResetNeutralBaseline,
            },
            title: "重置为统一中性基准".to_string(),
            comment: mc_disabled_comment(
                "默认加载尊重光影包作者原值；点此可将当前包对齐到统一中性基准以便横向对比不同光影包",
                mc_on,
            ),
            disabled: !mc_on,
            tag: None,
        },
    ]
}

fn build_iris_tree_cards(
    path: &str,
    iris: Option<&crate::render::iris_pack::IrisPack>,
) -> Vec<UiCard> {
    let Some(ip) = iris else {
        return Vec::new();
    };
    let screen_name = if path == SCREEN_IRIS_ROOT {
        None
    } else {
        path.rsplit('/').next()
    };
    let entries = ip.visible_entries(screen_name);
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            IrisMenuEntry::Subscreen { name, label } => {
                let target_path = format!("{path}/{name}");
                let sub_count = ip.visible_entries(Some(&name)).len();
                out.push(UiCard {
                    kind: UiCardKind::Nav {
                        target_path,
                        badge: Some(format!("{sub_count} 项")),
                    },
                    title: label,
                    comment: format!("进入原包子菜单 [{name}]（共 {sub_count} 项）"),
                    disabled: false,
                    tag: None,
                });
            }
            IrisMenuEntry::Option(key) => {
                let Some(opt) = ip.options.get(&key) else {
                    continue;
                };
                let live = McShaderpackConfig::is_iris_option_live(&key);
                let comment = if live {
                    opt.comment
                        .clone()
                        .unwrap_or_else(|| format!("原包已接入参数：{key}"))
                } else {
                    format!("该原包参数（{key}）暂未接入引擎渲染，后续版本适配（保留原位便于对照 MC 菜单）")
                };
                let kind = if opt.is_toggle {
                    UiCardKind::Toggle {
                        on: opt.current_value == "true" || opt.current_value == "1",
                        action: ToggleAction::IrisOption(key),
                    }
                } else if opt.is_slider && opt.allowed_values.len() > 1 {
                    UiCardKind::Slider {
                        norm: opt.norm_pos(),
                        disp: opt.display_value(&ip.lang),
                        action: SliderAction::IrisOption(key),
                    }
                } else {
                    UiCardKind::Stepper {
                        disp: opt.display_value(&ip.lang),
                        action: StepperAction::IrisOption(key),
                    }
                };
                out.push(UiCard {
                    kind,
                    title: opt.label.clone(),
                    comment,
                    disabled: !live,
                    tag: if live { None } else { Some("未接入") },
                });
            }
        }
    }
    out
}

fn apply_slider_norm(state: &mut AppState, action: &SliderAction, norm: f32) {
    let n = norm.clamp(0.0, 1.0);
    let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() else {
        return;
    };
    let lerp = |lo: f32, hi: f32| lo + (hi - lo) * n;
    match action {
        SliderAction::ShadowStrength => {
            world_3d.user_lighting_mut().shadow_strength = lerp(0.25, 0.95);
            world_3d.save_user_lighting();
        }
        SliderAction::AmbientFill => {
            world_3d.user_lighting_mut().ambient_fill = lerp(0.40, 2.00);
            world_3d.save_user_lighting();
        }
        SliderAction::SunIntensity => {
            world_3d.user_lighting_mut().sun_intensity = lerp(0.40, 2.00);
            world_3d.save_user_lighting();
        }
        SliderAction::CloudShadowFactor => {
            world_3d.user_lighting_mut().cloud_shadow_factor = lerp(0.00, 0.60);
            world_3d.save_user_lighting();
        }
        SliderAction::FogOfWarLift => {
            world_3d.user_lighting_mut().fog_of_war_lift = lerp(0.15, 0.45);
            world_3d.save_user_lighting();
        }
        SliderAction::ShadowDistanceScale => {
            world_3d.user_lighting_mut().shadow_distance_scale = lerp(0.50, 2.00);
            world_3d.save_user_lighting();
        }
        SliderAction::SsaoScale => {
            world_3d.user_lighting_mut().ssao_scale = lerp(0.00, 1.50);
            world_3d.save_user_lighting();
        }
        SliderAction::Gamma => {
            world_3d.user_lighting_mut().gamma = lerp(0.50, 2.00);
            world_3d.save_user_lighting();
        }
        SliderAction::TimeCycleSpeed => {
            let speed = McEnvironmentState::norm_to_time_speed(n);
            let env = world_3d.mc_env_mut();
            env.time_cycle_speed = speed;
            // Auto-enable time cycling when dragging speed slider so the user sees immediate movement!
            env.auto_time_cycle = true;
            env.sanitize();
            world_3d.save_user_lighting();
        }
        SliderAction::ShadowSoftness => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.shadow_softness = lerp(0.65, 2.85);
            p.sanitize();
        }
        SliderAction::SunPathRotation => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.sun_path_rotation_deg = lerp(-75.0, 75.0);
            p.sanitize();
        }
        SliderAction::CloudDensity => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.cloud_density = lerp(0.0, 1.0);
            p.sanitize();
        }
        SliderAction::CloudHeight => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.cloud_height = lerp(0.15, 2.0);
            p.sanitize();
        }
        SliderAction::CloudSpeed => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.cloud_speed = lerp(0.0, 2.5);
            p.sanitize();
        }
        SliderAction::StarBrightness => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.star_brightness = lerp(0.0, 2.0);
            p.sanitize();
        }
        SliderAction::NightBrightness => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.night_brightness = lerp(0.4, 2.0);
            p.sanitize();
        }
        SliderAction::LightShaftStrength => {
            let v = lerp(0.0, 0.55);
            let p = world_3d.active_mc_shaderpack_mut();
            p.light_shafts_enabled = v > 0.01;
            p.light_shaft_strength = v;
            p.sanitize();
        }
        SliderAction::FogDensity => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.fog_density = lerp(0.0, 0.35);
            p.sanitize();
        }
        SliderAction::WaterWaveFreq => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_wave_freq = lerp(0.35, 2.8);
            p.sanitize();
        }
        SliderAction::WaterWaveAmp => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_wave_amp = lerp(0.2, 2.4);
            p.sanitize();
        }
        SliderAction::WaterWaveSpeed => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_wave_speed = lerp(0.2, 2.6);
            p.sanitize();
        }
        SliderAction::WaterReflectBoost => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_reflect_boost = lerp(0.5, 2.0);
            p.sanitize();
        }
        SliderAction::WaterCaustics => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_caustics = lerp(0.0, 2.5);
            p.sanitize();
        }
        SliderAction::WaterClarity => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.water_clarity = lerp(0.3, 2.0);
            p.sanitize();
        }
        SliderAction::TerrainRelief => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.terrain_relief = lerp(0.0, 1.5);
            p.sanitize();
        }
        SliderAction::Exposure => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.exposure = lerp(0.45, 2.0);
            p.sanitize();
        }
        SliderAction::Contrast => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.contrast = lerp(0.65, 1.65);
            p.sanitize();
        }
        SliderAction::Saturation => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.saturation = lerp(0.4, 1.8);
            p.sanitize();
        }
        SliderAction::Vibrance => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.vibrance = lerp(-0.40, 0.65);
            p.sanitize();
        }
        SliderAction::BloomStrength => {
            let v = lerp(0.0, 0.65);
            let p = world_3d.active_mc_shaderpack_mut();
            p.bloom_enabled = v > 0.01;
            p.bloom_strength = v;
            p.sanitize();
        }
        SliderAction::BloomThreshold => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.bloom_threshold = lerp(0.25, 2.20);
            p.sanitize();
        }
        SliderAction::SharpenStrength => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.sharpen_strength = lerp(0.0, 0.65);
            p.sanitize();
        }
        SliderAction::VignetteStrength => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.vignette_strength = lerp(0.0, 0.60);
            p.sanitize();
        }
        SliderAction::MotionBlurStrength => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.motion_blur_strength = lerp(0.0, 1.0);
            p.sanitize();
        }
        SliderAction::DofStrength => {
            let p = world_3d.active_mc_shaderpack_mut();
            p.dof_strength = lerp(0.0, 1.0);
            p.sanitize();
        }
        SliderAction::IrisOption(opt_name) => {
            if let Some(ip) = world_3d.active_iris_pack_mut()
                && let Some(opt) = ip.options.get_mut(opt_name)
            {
                opt.set_by_norm(n);
            }
            world_3d.sync_active_iris();
            world_3d.bump_iris_revision();
        }
    }
}

fn apply_toggle_click(state: &mut AppState, action: &ToggleAction) {
    match action {
        ToggleAction::Fog3D => {
            crate::app::input::camera_3d::toggle_3d_fog(state);
            return;
        }
        ToggleAction::DamagePopups => {
            crate::app::input::camera_3d::toggle_damage_popups(state);
            return;
        }
        _ => {}
    }
    let mut notice: Option<String> = None;
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        match action {
            ToggleAction::FxaaEnabled => {
                let on = !world_3d.user_lighting().fxaa_enabled;
                world_3d.user_lighting_mut().fxaa_enabled = on;
                world_3d.save_user_lighting();
            }
            ToggleAction::ClassicWater => {
                let p = world_3d.active_mc_shaderpack_mut();
                p.classic_water = !p.classic_water;
                p.sanitize();
            }
            ToggleAction::IrisOption(opt_name) => {
                if let Some(ip) = world_3d.active_iris_pack_mut() {
                    let lang = ip.lang.clone();
                    if let Some(opt) = ip.options.get_mut(opt_name) {
                        opt.cycle_next();
                        notice = Some(format!(
                            "✓ 已联动生效: {} = {}",
                            opt.label,
                            opt.display_value(&lang)
                        ));
                    }
                }
                world_3d.sync_active_iris();
                world_3d.bump_iris_revision();
            }
            ToggleAction::Fog3D | ToggleAction::DamagePopups => {}
        }
    }
    if let Some(msg) = notice {
        crate::app::input::messages::post_selection_navigation_text(state, &msg);
    }
}

fn apply_stepper_click(state: &mut AppState, action: &StepperAction, go_prev: bool) {
    let mut notice: Option<String> = None;
    if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
        match action {
            StepperAction::TonemapMode => {
                let p = world_3d.active_mc_shaderpack_mut();
                p.tonemap = if go_prev {
                    p.tonemap.prev()
                } else {
                    p.tonemap.next()
                };
                p.sanitize();
            }
            StepperAction::IrisOption(opt_name) => {
                if let Some(ip) = world_3d.active_iris_pack_mut() {
                    let lang = ip.lang.clone();
                    if let Some(opt) = ip.options.get_mut(opt_name) {
                        if go_prev {
                            opt.cycle_prev();
                        } else {
                            opt.cycle_next();
                        }
                        notice = Some(format!(
                            "✓ 已联动生效: {} = {}",
                            opt.label,
                            opt.display_value(&lang)
                        ));
                    }
                }
                world_3d.sync_active_iris();
                world_3d.bump_iris_revision();
            }
        }
    }
    if let Some(msg) = notice {
        crate::app::input::messages::post_selection_navigation_text(state, &msg);
    }
}

fn apply_button_action(state: &mut AppState, action: &ButtonAction) {
    match action {
        ButtonAction::ResetNeutralBaseline => {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.reset_active_mc_shaderpack_to_neutral();
                world_3d.bump_iris_revision();
            }
            crate::app::input::messages::post_selection_navigation_text(
                state,
                "已套用统一中性基准（便于横向对比各光影包）",
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn inset(self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - d * 2.0).max(0.0),
            h: (self.h - d * 2.0).max(0.0),
        }
    }
}

struct Layout {
    unit: f32,
    pad: f32,
    line: f32,
    panel: Rect,
    btn_reload: Rect,
    btn_reset: Rect,
    btn_close: Rect,
    sidebar: Rect,
    pack_cards: Vec<(usize, Rect)>,
    btn_style3d: Rect,
    // Environment bars (top of right pane)
    btn_time_auto: Rect,
    phase_btns: Vec<(McTimePhase, Rect)>,
    time_slider: Rect,
    weather_btns: Vec<(McWeatherKind, Rect)>,
    weather_slider: Rect,
    // Subheader (breadcrumb / back + directly clickable profile pills)
    btn_back: Rect,
    profile_btns: Vec<(String, Rect)>,
    // Main 2-column grid area
    grid_area: Rect,
    cards: Vec<(usize, Rect, Rect)>, // (visible_slot_idx, card_rect, control_rect)
    scrollbar_track: Rect,
    footer: Rect,
}

fn compute_layout(
    state: &AppState,
    pack_count: usize,
    profile_names: &[String],
) -> Option<Layout> {
    let gpu = &state.renderer.gpu;
    let w = gpu.config.width as f32;
    let h = gpu.config.height as f32;
    if w < 320.0 || h < 240.0 {
        return None;
    }
    let unit = (h / 720.0).clamp(0.75, 1.45);
    let pad = (16.0 * unit).round();
    let line = (28.0 * unit).round();

    let pw = (980.0 * unit).min(w - 28.0).round();
    let ph = (560.0 * unit).min(h - 28.0).round();
    let px = ((w - pw) * 0.5).round();
    let py = ((h - ph) * 0.5).round();
    let panel = Rect {
        x: px,
        y: py,
        w: pw,
        h: ph,
    };

    // Header buttons
    let btn_h = (28.0 * unit).round();
    let btn_w = (68.0 * unit).round();
    let gap = (8.0 * unit).round();
    let header_y = py + (12.0 * unit).round();
    let btn_close = Rect {
        x: px + pw - pad - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reset = Rect {
        x: btn_close.x - gap - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };
    let btn_reload = Rect {
        x: btn_reset.x - gap - btn_w,
        y: header_y,
        w: btn_w,
        h: btn_h,
    };

    let body_top = py + (52.0 * unit).round();
    let footer_h = (36.0 * unit).round();
    let footer = Rect {
        x: px + pad,
        y: py + ph - footer_h - (6.0 * unit).round(),
        w: pw - pad * 2.0,
        h: footer_h,
    };
    let body_h = (footer.y - body_top - (10.0 * unit).round()).max(120.0);

    // Left sidebar: vertical shaderpack list
    let sb_w = (232.0 * unit).round();
    let sidebar = Rect {
        x: px + pad,
        y: body_top,
        w: sb_w,
        h: body_h,
    };
    let btn_style3d = Rect {
        x: sidebar.x + (8.0 * unit).round(),
        y: sidebar.y + sidebar.h - (42.0 * unit).round(),
        w: sidebar.w - (16.0 * unit).round(),
        h: (34.0 * unit).round(),
    };
    let list_top = sidebar.y + (34.0 * unit).round();
    let list_bottom = btn_style3d.y - (10.0 * unit).round();
    let card_h = (38.0 * unit).round();
    let card_gap = (6.0 * unit).round();
    let mut pack_cards = Vec::with_capacity(pack_count);
    let mut cy = list_top;
    for idx in 0..pack_count {
        if cy + card_h > list_bottom + 2.0 {
            break;
        }
        pack_cards.push((
            idx,
            Rect {
                x: sidebar.x + (8.0 * unit).round(),
                y: cy,
                w: sidebar.w - (16.0 * unit).round(),
                h: card_h,
            },
        ));
        cy += card_h + card_gap;
    }

    // Right main pane
    let main_x = sidebar.x + sidebar.w + (14.0 * unit).round();
    let main_w = px + pw - pad - main_x;

    // Environment card (Time + Weather)
    let env_h = (76.0 * unit).round();
    let env_y = body_top;
    let row_h = (26.0 * unit).round();
    let t_y = env_y + (8.0 * unit).round();
    let w_y = t_y + row_h + (8.0 * unit).round();

    let lbl_w = (40.0 * unit).round();
    let auto_w = (108.0 * unit).round();
    let btn_time_auto = Rect {
        x: main_x + lbl_w + (6.0 * unit).round(),
        y: t_y,
        w: auto_w,
        h: row_h,
    };
    let phases = [
        McTimePhase::Dawn,
        McTimePhase::Day,
        McTimePhase::Dusk,
        McTimePhase::Night,
    ];
    let pbtn_w = (48.0 * unit).round();
    let mut px_cur = btn_time_auto.x + btn_time_auto.w + (6.0 * unit).round();
    let mut phase_btns = Vec::with_capacity(phases.len());
    for ph_kind in phases {
        phase_btns.push((
            ph_kind,
            Rect {
                x: px_cur,
                y: t_y,
                w: pbtn_w,
                h: row_h,
            },
        ));
        px_cur += pbtn_w + (4.0 * unit).round();
    }
    let time_slider = Rect {
        x: px_cur + (8.0 * unit).round(),
        y: t_y + (8.0 * unit).round(),
        w: (main_x + main_w - (px_cur + (16.0 * unit).round()) - (46.0 * unit).round()).max(68.0),
        h: (12.0 * unit).round(),
    };

    let weathers = [
        McWeatherKind::Clear,
        McWeatherKind::Rain,
        McWeatherKind::Storm,
    ];
    let wbtn_w = (82.0 * unit).round();
    let mut wx_cur = main_x + lbl_w + (6.0 * unit).round();
    let mut weather_btns = Vec::with_capacity(weathers.len());
    for wk in weathers {
        weather_btns.push((
            wk,
            Rect {
                x: wx_cur,
                y: w_y,
                w: wbtn_w,
                h: row_h,
            },
        ));
        wx_cur += wbtn_w + (4.0 * unit).round();
    }
    let weather_slider = Rect {
        x: wx_cur + (8.0 * unit).round(),
        y: w_y + (7.0 * unit).round(),
        w: (main_x + main_w - (wx_cur + (16.0 * unit).round()) - (46.0 * unit).round()).max(80.0),
        h: (12.0 * unit).round(),
    };

    // Subheader bar: back button + breadcrumb + direct profile pills
    let sub_y = env_y + env_h + (10.0 * unit).round();
    let sub_h = (32.0 * unit).round();
    let btn_back = Rect {
        x: main_x,
        y: sub_y,
        w: (96.0 * unit).round(),
        h: sub_h,
    };
    let mut profile_btns = Vec::new();
    let mut rx = main_x + main_w;
    for name in profile_names.iter().rev().take(6) {
        let bw = ((name.chars().count().max(3) as f32 * 8.2 + 18.0) * unit)
            .round()
            .min(92.0 * unit);
        rx -= bw;
        profile_btns.push((
            name.clone(),
            Rect {
                x: rx,
                y: sub_y + (2.0 * unit).round(),
                w: bw,
                h: sub_h - (4.0 * unit).round(),
            },
        ));
        rx -= (4.0 * unit).round();
    }
    profile_btns.reverse();

    // 2-column modern card grid
    let grid_top = sub_y + sub_h + (10.0 * unit).round();
    let grid_h = (footer.y - (10.0 * unit).round() - grid_top).max(120.0);
    let sb_track_w = (6.0 * unit).round();
    let grid_w = main_w - sb_track_w - (8.0 * unit).round();
    let grid_area = Rect {
        x: main_x,
        y: grid_top,
        w: grid_w,
        h: grid_h,
    };
    let scrollbar_track = Rect {
        x: main_x + grid_w + (6.0 * unit).round(),
        y: grid_top + (2.0 * unit).round(),
        w: sb_track_w,
        h: grid_h - (4.0 * unit).round(),
    };

    let col_gap = (10.0 * unit).round();
    let row_gap = (8.0 * unit).round();
    let cell_w = ((grid_w - col_gap) * 0.5).floor();
    let cell_h = ((grid_h - row_gap * (GRID_ROWS as f32 - 1.0)) / GRID_ROWS as f32).floor();
    let mut cards = Vec::with_capacity(GRID_PAGE_SIZE);
    for slot in 0..GRID_PAGE_SIZE {
        let r = slot / GRID_COLS;
        let c = slot % GRID_COLS;
        let x = main_x + c as f32 * (cell_w + col_gap);
        let y = grid_top + r as f32 * (cell_h + row_gap);
        let card = Rect {
            x,
            y,
            w: cell_w,
            h: cell_h,
        };
        let ctrl_w = (138.0 * unit).round().min(cell_w * 0.48);
        let ctrl = Rect {
            x: x + cell_w - ctrl_w - (10.0 * unit).round(),
            y: y + ((cell_h - (24.0 * unit).round()) * 0.5).round(),
            w: ctrl_w,
            h: (24.0 * unit).round(),
        };
        cards.push((slot, card, ctrl));
    }

    Some(Layout {
        unit,
        pad,
        line,
        panel,
        btn_reload,
        btn_reset,
        btn_close,
        sidebar,
        pack_cards,
        btn_style3d,
        btn_time_auto,
        phase_btns,
        time_slider,
        weather_btns,
        weather_slider,
        btn_back,
        profile_btns,
        grid_area,
        cards,
        scrollbar_track,
        footer,
    })
}

pub(crate) fn is_open(state: &AppState) -> bool {
    let cam = &state.match_state.input.camera_3d;
    cam.mc_shader_ui_open
        && cam.enabled
        && matches!(
            state.match_state.match_presentation.in_game_menu,
            crate::ui::pause_menu::InGameMenuState::Closed
        )
}

fn cursor_native_px(state: &AppState) -> [f32; 2] {
    let raster = super::window_ui::dialog_raster(state).unwrap_or(TextRaster::NATIVE);
    raster.point([
        state.match_state.input.cursor_x,
        state.match_state.input.cursor_y,
    ])
}

fn active_profiles(state: &AppState) -> Vec<String> {
    state
        .renderer
        .world_3d_renderer
        .as_ref()
        .and_then(|w| w.active_iris_pack())
        .map(|ip| ip.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default()
}

/// Handle mouse wheel scrolling inside the unified 2-column card grid.
pub(crate) fn handle_wheel(state: &mut AppState, lines: f32) -> bool {
    if !is_open(state) {
        return false;
    }
    let total = build_current_cards(state).len();
    let max_scroll = total.saturating_sub(GRID_PAGE_SIZE);
    let max_scroll = ((max_scroll + GRID_COLS - 1) / GRID_COLS) * GRID_COLS;
    let scroll = &mut state.match_state.input.camera_3d.mc_shader_iris_scroll;
    if lines > 0.0 {
        *scroll = scroll.saturating_sub(GRID_COLS);
    } else if lines < 0.0 {
        *scroll = (*scroll + GRID_COLS).min(max_scroll);
    }
    state.platform.window.request_redraw();
    true
}

/// Handle pointer button events while the shader settings page is open.
pub(crate) fn handle_mouse(state: &mut AppState, button: MouseButton, pressed: bool) -> bool {
    if !is_open(state) {
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        return false;
    }
    if button != MouseButton::Left {
        return true;
    }
    if !pressed {
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        return true;
    }
    let pack_count = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .map_or(0, |r| r.mc_shaderpacks().len());
    let prof_names = active_profiles(state);
    let Some(layout) = compute_layout(state, pack_count, &prof_names) else {
        return false;
    };
    let [mx, my] = cursor_native_px(state);

    if layout.btn_close.contains(mx, my) {
        state.match_state.input.camera_3d.mc_shader_ui_open = false;
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        crate::app::input::cursor::reassert_cursor_confinement(state);
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_reload.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.reload_mc_shaderpacks();
            world_3d.bump_iris_revision();
        }
        state.match_state.input.camera_3d.mc_shader_iris_screen = None;
        state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        crate::app::input::messages::post_selection_navigation_text(state, "已重载 shaderpacks/");
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_reset.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.reset_active_mc_shaderpack();
            world_3d.reset_mc_env();
            world_3d.reset_user_lighting();
            world_3d.bump_iris_revision();
        }
        crate::app::input::messages::post_selection_navigation_text(
            state,
            "已重置光影、通用光照、时间与天气",
        );
        state.platform.window.request_redraw();
        return true;
    }
    if layout.btn_style3d.contains(mx, my) {
        crate::app::input::camera_3d::cycle_render_style_3d(state);
        state.platform.window.request_redraw();
        return true;
    }

    // Sidebar pack cards
    for (idx, r) in &layout.pack_cards {
        if r.contains(mx, my) {
            // Reset iris subscreen path when switching packs; keep custom Chinese pages intact
            if state
                .match_state
                .input
                .camera_3d
                .mc_shader_iris_screen
                .as_deref()
                .is_some_and(|s| s.starts_with(SCREEN_IRIS_ROOT))
            {
                state.match_state.input.camera_3d.mc_shader_iris_screen = None;
                state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
            }
            state.match_state.input.camera_3d.mc_shader_drag_row = None;
            let msg = state.renderer.world_3d_renderer.as_mut().map(|w| {
                w.bump_iris_revision();
                let p = w.select_mc_shaderpack(*idx);
                if !p.enabled {
                    "光影: 关闭（原版 · 通用光照仍可调）".to_string()
                } else if !p.parse_warnings.is_empty() {
                    format!(
                        "光影: {} [警告: {}]",
                        short_pack_name(&p.display_name),
                        p.parse_warnings.join(" / ")
                    )
                } else {
                    format!("光影: {}", short_pack_name(&p.display_name))
                }
            });
            if let Some(m) = msg {
                crate::app::input::messages::post_selection_navigation_text(state, &m);
            }
            state.platform.window.request_redraw();
            return true;
        }
    }

    // Time system controls
    if layout.btn_time_auto.contains(mx, my) {
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.auto_time_cycle = !env.auto_time_cycle;
            env.sanitize();
            world_3d.save_user_lighting();
        }
        state.platform.window.request_redraw();
        return true;
    }
    for (phase, r) in &layout.phase_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().set_phase(*phase);
                world_3d.save_user_lighting();
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    if layout.time_slider.inset(-6.0).contains(mx, my) {
        let norm = ((mx - layout.time_slider.x) / layout.time_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.time_of_day_hours = (norm * 24.0).rem_euclid(24.0);
            env.auto_time_cycle = false;
            env.sanitize();
            world_3d.save_user_lighting();
        }
        state.match_state.input.camera_3d.mc_shader_drag_row = Some(DRAG_TIME_SLIDER);
        state.platform.window.request_redraw();
        return true;
    }

    // Weather system controls
    for (wk, r) in &layout.weather_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                world_3d.mc_env_mut().weather = *wk;
                world_3d.active_mc_shaderpack_mut().weather = *wk;
                if *wk != McWeatherKind::Clear && world_3d.mc_env().weather_intensity < 0.25 {
                    world_3d.mc_env_mut().weather_intensity = 0.65;
                    world_3d.active_mc_shaderpack_mut().weather_intensity = 0.65;
                }
            }
            state.platform.window.request_redraw();
            return true;
        }
    }
    if layout.weather_slider.inset(-6.0).contains(mx, my) {
        let norm =
            ((mx - layout.weather_slider.x) / layout.weather_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.mc_env_mut().weather_intensity = norm;
            world_3d.active_mc_shaderpack_mut().weather_intensity = norm;
            world_3d.mc_env_mut().sanitize();
        }
        state.match_state.input.camera_3d.mc_shader_drag_row = Some(DRAG_WEATHER_SLIDER);
        state.platform.window.request_redraw();
        return true;
    }

    // Back navigation button (multi-level path pop)
    if state.match_state.input.camera_3d.mc_shader_iris_screen.is_some()
        && layout.btn_back.contains(mx, my)
    {
        let next_path = pop_screen_path(
            state
                .match_state
                .input
                .camera_3d
                .mc_shader_iris_screen
                .as_deref(),
        );
        state.match_state.input.camera_3d.mc_shader_iris_screen = next_path;
        state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
        state.match_state.input.camera_3d.mc_shader_drag_row = None;
        state.platform.window.request_redraw();
        return true;
    }

    // Directly clickable profile pills
    for (name, r) in &layout.profile_btns {
        if r.contains(mx, my) {
            if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
                if let Some(ip) = world_3d.active_iris_pack_mut() {
                    ip.apply_profile(name);
                }
                world_3d.sync_active_iris();
                world_3d.bump_iris_revision();
            }
            crate::app::input::messages::post_selection_navigation_text(
                state,
                &format!("已实时切换预设: {name}"),
            );
            state.platform.window.request_redraw();
            return true;
        }
    }

    // Unified 2-column card interaction (consumes `build_current_cards` directly)
    let cards = build_current_cards(state);
    let scroll = state.match_state.input.camera_3d.mc_shader_iris_scroll;
    for (slot, card_r, ctrl_r) in &layout.cards {
        if !card_r.contains(mx, my) {
            continue;
        }
        let Some(card) = cards.get(scroll + slot) else {
            continue;
        };
        if card.disabled {
            return true;
        }
        match &card.kind {
            UiCardKind::Nav { target_path, .. } => {
                state.match_state.input.camera_3d.mc_shader_iris_screen = Some(target_path.clone());
                state.match_state.input.camera_3d.mc_shader_iris_scroll = 0;
                state.match_state.input.camera_3d.mc_shader_drag_row = None;
            }
            UiCardKind::Slider { action, .. } => {
                let bar_w = (ctrl_r.w - 48.0 * layout.unit).max(24.0);
                let norm = ((mx - ctrl_r.x) / bar_w).clamp(0.0, 1.0);
                apply_slider_norm(state, action, norm);
                state.match_state.input.camera_3d.mc_shader_drag_row =
                    Some(DRAG_CARD_BASE + *slot);
            }
            UiCardKind::Toggle { action, .. } => {
                apply_toggle_click(state, action);
            }
            UiCardKind::Stepper { action, .. } => {
                let go_prev = mx < ctrl_r.x + ctrl_r.w * 0.5 && ctrl_r.contains(mx, my);
                apply_stepper_click(state, action, go_prev);
            }
            UiCardKind::Action { action, .. } => {
                apply_button_action(state, action);
            }
        }
        state.platform.window.request_redraw();
        return true;
    }

    layout.panel.contains(mx, my)
}

/// Handle cursor dragging for time, weather intensity, and any unified slider card.
pub(crate) fn handle_cursor_moved(state: &mut AppState) -> bool {
    if !is_open(state) {
        return false;
    }
    let Some(drag_id) = state.match_state.input.camera_3d.mc_shader_drag_row else {
        return true;
    };
    let pack_count = state
        .renderer
        .world_3d_renderer
        .as_ref()
        .map_or(0, |r| r.mc_shaderpacks().len());
    let prof_names = active_profiles(state);
    let Some(layout) = compute_layout(state, pack_count, &prof_names) else {
        return true;
    };
    let [mx, _] = cursor_native_px(state);

    if drag_id == DRAG_TIME_SLIDER {
        let norm = ((mx - layout.time_slider.x) / layout.time_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            let env = world_3d.mc_env_mut();
            env.time_of_day_hours = (norm * 24.0).rem_euclid(24.0);
            env.auto_time_cycle = false;
            env.sanitize();
            world_3d.save_user_lighting();
        }
    } else if drag_id == DRAG_WEATHER_SLIDER {
        let norm =
            ((mx - layout.weather_slider.x) / layout.weather_slider.w.max(1.0)).clamp(0.0, 1.0);
        if let Some(world_3d) = state.renderer.world_3d_renderer.as_mut() {
            world_3d.mc_env_mut().weather_intensity = norm;
            world_3d.active_mc_shaderpack_mut().weather_intensity = norm;
            world_3d.mc_env_mut().sanitize();
        }
    } else if drag_id >= DRAG_CARD_BASE {
        let slot = drag_id - DRAG_CARD_BASE;
        if let Some((_, _, ctrl_r)) = layout.cards.get(slot) {
            let bar_w = (ctrl_r.w - 48.0 * layout.unit).max(24.0);
            let norm = ((mx - ctrl_r.x) / bar_w).clamp(0.0, 1.0);
            let cards = build_current_cards(state);
            let idx = state.match_state.input.camera_3d.mc_shader_iris_scroll + slot;
            if let Some(card) = cards.get(idx)
                && !card.disabled
                && let UiCardKind::Slider { action, .. } = &card.kind
            {
                apply_slider_norm(state, action, norm);
            }
        }
    }
    state.platform.window.request_redraw();
    true
}

/// Draw the modern two-pane shader & universal lighting settings overlay.
pub(crate) fn draw(
    state: &mut AppState,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) {
    if !is_open(state) {
        return;
    }
    let cards = build_current_cards(state);
    let Some(world_3d) = state.renderer.world_3d_renderer.as_ref() else {
        return;
    };
    let packs = world_3d.mc_shaderpacks().to_vec();
    let active_idx = world_3d.active_mc_shaderpack_index();
    let env = world_3d.mc_env().clone();
    let active_pack = world_3d.active_mc_shaderpack().clone();
    let iris_active = world_3d.active_iris_pack().cloned();
    let pack_zh_flags: Vec<bool> = packs
        .iter()
        .map(|p| world_3d.iris_pack_for(&p.id).is_some_and(|ip| ip.has_zh_cn()))
        .collect();
    let zh_count = pack_zh_flags.iter().filter(|&&b| b).count();
    let prof_names: Vec<String> = iris_active
        .as_ref()
        .map(|ip| ip.profiles.iter().map(|p| p.name.clone()).collect())
        .unwrap_or_default();
    let runtime_summary = world_3d
        .iris_runtime()
        .map(|rt| (rt.has_live_final(), rt.status_summary(), rt.statuses().to_vec()));
    let style_label = state.persistence.options_profile.render_style_3d.label();
    let cur_screen = state.match_state.input.camera_3d.mc_shader_iris_screen.clone();
    let max_scroll = {
        let m = cards.len().saturating_sub(GRID_PAGE_SIZE);
        ((m + GRID_COLS - 1) / GRID_COLS) * GRID_COLS
    };
    let scroll = state
        .match_state
        .input
        .camera_3d
        .mc_shader_iris_scroll
        .min(max_scroll);

    let Some(layout) = compute_layout(state, packs.len(), &prof_names) else {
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
    let [mx, my] = cursor_native_px(state);
    let gpu = &state.renderer.gpu;
    let font = &state.renderer.bit_font;
    let previous = font.set_raster(TextRaster::NATIVE);

    // Palette
    let bg_main = [0.045, 0.062, 0.090];
    let bg_card = [0.075, 0.104, 0.145];
    let bg_card_hover = [0.105, 0.150, 0.210];
    let bg_card_disabled = [0.052, 0.066, 0.088];
    let bg_nav = [0.080, 0.125, 0.180];
    let border_dim = [0.16, 0.23, 0.31];
    let border_disabled = [0.11, 0.15, 0.20];
    let accent = [0.30, 0.82, 1.0];
    let emerald = [0.22, 0.84, 0.56];
    let amber = [1.0, 0.74, 0.28];
    let plain = [0.94, 0.96, 0.99];
    let muted = [0.58, 0.69, 0.80];
    let disabled_txt = [0.42, 0.48, 0.56];

    let unit = layout.unit;
    let line = layout.line;
    let mut shapes = Vec::with_capacity(280);
    let mut letters = Vec::with_capacity(1600);

    let push_rect = |out: &mut Vec<SpriteInstance>, r: Rect, tint: [f32; 3], alpha: f32| {
        out.push(SpriteInstance {
            position: [r.x.round(), r.y.round()],
            size: [r.w.round().max(1.0), r.h.round().max(1.0)],
            uv_size: [1.0, 1.0],
            tint,
            alpha,
            ..Default::default()
        });
    };
    let push_outlined = |out: &mut Vec<SpriteInstance>, r: Rect, fill: [f32; 3], alpha: f32, edge: [f32; 3]| {
        push_rect(out, r, edge, 0.55);
        push_rect(out, r.inset(1.0), fill, alpha);
    };
    let mut text = |s: &str, px: f32, mid: f32, max_w: f32, sz: f32, tint: [f32; 3]| {
        let scale = (line * sz / font.glyph_height().max(1.0))
            .min(max_w.max(8.0) / font.text_width(s).max(1) as f32);
        letters.extend(font.build_text(
            s,
            px.round(),
            (mid - font.glyph_height() * scale * 0.5).round(),
            scale,
            0.0,
            tint,
            [0.0, 0.0],
        ));
    };

    // Outer glass shell + top accent bar
    push_outlined(&mut shapes, layout.panel, bg_main, 0.93, [0.22, 0.34, 0.46]);
    push_rect(
        &mut shapes,
        Rect {
            x: layout.panel.x,
            y: layout.panel.y,
            w: layout.panel.w,
            h: 3.0,
        },
        accent,
        1.0,
    );

    // Header bar
    let header_mid = layout.btn_close.y + layout.btn_close.h * 0.5;
    text(
        "光影与光照设置中心",
        layout.panel.x + layout.pad,
        header_mid,
        240.0 * unit,
        0.64,
        plain,
    );
    text(
        "F8 开关 · Shift+F5/F8 切包 · F6 黑雾 · F7 飘字 · 修改实时生效",
        layout.panel.x + layout.pad + 196.0 * unit,
        header_mid,
        layout.btn_reload.x - layout.panel.x - 216.0 * unit,
        0.44,
        muted,
    );
    for (r, lbl, tint) in [
        (layout.btn_reload, "重载", accent),
        (layout.btn_reset, "重置", amber),
        (layout.btn_close, "关闭", [1.0, 0.46, 0.42]),
    ] {
        push_outlined(
            &mut shapes,
            r,
            if r.contains(mx, my) { bg_card_hover } else { bg_card },
            0.96,
            border_dim,
        );
        let tw = font.text_width(lbl) as f32 * (line * 0.46 / font.glyph_height().max(1.0));
        text(lbl, r.x + (r.w - tw) * 0.5, r.y + r.h * 0.5, r.w - 8.0, 0.46, tint);
    }

    // Left Sidebar: real shaderpack cards
    push_outlined(&mut shapes, layout.sidebar, [0.036, 0.050, 0.074], 0.96, border_dim);
    text(
        &format!("光影包  ({zh_count} 汉化 / {} 个)", packs.len().saturating_sub(1)),
        layout.sidebar.x + 12.0 * unit,
        layout.sidebar.y + 18.0 * unit,
        layout.sidebar.w - 20.0 * unit,
        0.44,
        muted,
    );
    for (idx, r) in &layout.pack_cards {
        let p = &packs[*idx];
        let sel = *idx == active_idx;
        let hover = r.contains(mx, my);
        let fill = if sel {
            [0.09, 0.19, 0.28]
        } else if hover {
            bg_card_hover
        } else {
            bg_card
        };
        push_outlined(&mut shapes, *r, fill, 0.95, if sel { accent } else { border_dim });
        if sel {
            push_rect(
                &mut shapes,
                Rect {
                    x: r.x,
                    y: r.y + 3.0,
                    w: 3.0,
                    h: r.h - 6.0,
                },
                accent,
                1.0,
            );
        }
        let sname = if !p.enabled {
            "关闭（原版 / SDR）".to_string()
        } else {
            short_pack_name(&p.display_name)
        };
        let is_zh = pack_zh_flags[*idx];
        let has_warn = p.enabled && !p.parse_warnings.is_empty();
        let text_max = if is_zh || has_warn { r.w - 58.0 * unit } else { r.w - 18.0 * unit };
        text(
            &sname,
            r.x + 10.0 * unit,
            r.y + r.h * 0.5,
            text_max,
            0.46,
            if sel { plain } else { [0.80, 0.86, 0.92] },
        );
        if has_warn {
            let badge = Rect {
                x: r.x + r.w - 40.0 * unit,
                y: r.y + (r.h - 17.0 * unit) * 0.5,
                w: 32.0 * unit,
                h: 17.0 * unit,
            };
            push_rect(&mut shapes, badge, [0.38, 0.22, 0.06], 0.95);
            text("警告", badge.x + 4.0 * unit, badge.y + badge.h * 0.5, badge.w - 6.0, 0.37, amber);
        } else if is_zh {
            let badge = Rect {
                x: r.x + r.w - 40.0 * unit,
                y: r.y + (r.h - 17.0 * unit) * 0.5,
                w: 32.0 * unit,
                h: 17.0 * unit,
            };
            push_rect(&mut shapes, badge, [0.10, 0.34, 0.24], 0.95);
            text("汉化", badge.x + 4.0 * unit, badge.y + badge.h * 0.5, badge.w - 6.0, 0.37, emerald);
        }
    }
    push_outlined(
        &mut shapes,
        layout.btn_style3d,
        if layout.btn_style3d.contains(mx, my) {
            bg_card_hover
        } else {
            bg_card
        },
        0.96,
        border_dim,
    );
    text(
        &format!("风格: {style_label}"),
        layout.btn_style3d.x + 10.0 * unit,
        layout.btn_style3d.y + layout.btn_style3d.h * 0.5,
        layout.btn_style3d.w - 18.0 * unit,
        0.43,
        accent,
    );

    // Environment card (Time + Weather)
    let env_rect = Rect {
        x: layout.grid_area.x,
        y: layout.sidebar.y,
        w: layout.panel.x + layout.panel.w - layout.pad - layout.grid_area.x,
        h: (76.0 * unit).round(),
    };
    push_outlined(&mut shapes, env_rect, [0.055, 0.080, 0.118], 0.94, border_dim);

    // Row 1: Time + Auto/Fixed with compact cycle speed badge
    let t_mid = layout.btn_time_auto.y + layout.btn_time_auto.h * 0.5;
    text("时间", env_rect.x + 10.0 * unit, t_mid, 34.0 * unit, 0.45, muted);
    push_outlined(
        &mut shapes,
        layout.btn_time_auto,
        if env.auto_time_cycle {
            [0.10, 0.30, 0.24]
        } else if layout.btn_time_auto.contains(mx, my) {
            bg_card_hover
        } else {
            bg_card
        },
        0.96,
        if env.auto_time_cycle { emerald } else { border_dim },
    );
    let spd_short = McEnvironmentState::format_time_speed(env.time_cycle_speed);
    text(
        &format!(
            "{} {spd_short}",
            if env.auto_time_cycle { "自动" } else { "固定" }
        ),
        layout.btn_time_auto.x + 6.0 * unit,
        t_mid,
        layout.btn_time_auto.w - 10.0 * unit,
        0.38,
        if env.auto_time_cycle { emerald } else { plain },
    );
    for (ph_kind, r) in &layout.phase_btns {
        let sel = !env.auto_time_cycle && env.phase() == *ph_kind;
        push_outlined(
            &mut shapes,
            *r,
            if sel {
                [0.14, 0.28, 0.40]
            } else if r.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            if sel { accent } else { border_dim },
        );
        text(
            ph_kind.label(),
            r.x + 8.0 * unit,
            r.y + r.h * 0.5,
            r.w - 10.0 * unit,
            0.41,
            if sel { accent } else { plain },
        );
    }
    let t_norm = (env.time_of_day_hours / 24.0).clamp(0.0, 1.0);
    push_rect(&mut shapes, layout.time_slider, [0.14, 0.20, 0.27], 1.0);
    push_rect(
        &mut shapes,
        Rect {
            w: layout.time_slider.w * t_norm,
            ..layout.time_slider
        },
        match env.phase() {
            McTimePhase::Dawn | McTimePhase::Dusk => amber,
            McTimePhase::Night => [0.46, 0.56, 0.96],
            McTimePhase::Day => accent,
        },
        1.0,
    );
    push_rect(
        &mut shapes,
        Rect {
            x: layout.time_slider.x + layout.time_slider.w * t_norm - 3.0,
            y: layout.time_slider.y - 3.0,
            w: 6.0,
            h: layout.time_slider.h + 6.0,
        },
        plain,
        1.0,
    );
    let hh = env.time_of_day_hours.floor() as u32 % 24;
    let mm = ((env.time_of_day_hours.fract() * 60.0) as u32).min(59);
    text(
        &format!("{hh:02}:{mm:02}"),
        layout.time_slider.x + layout.time_slider.w + 8.0 * unit,
        t_mid,
        44.0 * unit,
        0.42,
        plain,
    );

    // Row 2: Weather
    let w_mid = layout.weather_btns[0].1.y + layout.weather_btns[0].1.h * 0.5;
    text("天气", env_rect.x + 10.0 * unit, w_mid, 34.0 * unit, 0.45, muted);
    for (wk, r) in &layout.weather_btns {
        let sel = env.weather == *wk;
        push_outlined(
            &mut shapes,
            *r,
            if sel {
                [0.14, 0.28, 0.40]
            } else if r.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            if sel { accent } else { border_dim },
        );
        text(
            wk.label(),
            r.x + 8.0 * unit,
            r.y + r.h * 0.5,
            r.w - 10.0 * unit,
            0.42,
            if sel { accent } else { plain },
        );
    }
    let w_norm = env.weather_intensity.clamp(0.0, 1.0);
    push_rect(&mut shapes, layout.weather_slider, [0.14, 0.20, 0.27], 1.0);
    push_rect(
        &mut shapes,
        Rect {
            w: layout.weather_slider.w * w_norm,
            ..layout.weather_slider
        },
        [0.38, 0.72, 0.96],
        1.0,
    );
    push_rect(
        &mut shapes,
        Rect {
            x: layout.weather_slider.x + layout.weather_slider.w * w_norm - 3.0,
            y: layout.weather_slider.y - 3.0,
            w: 6.0,
            h: layout.weather_slider.h + 6.0,
        },
        plain,
        1.0,
    );
    text(
        &format!("{}%", (w_norm * 100.0).round() as u32),
        layout.weather_slider.x + layout.weather_slider.w + 8.0 * unit,
        w_mid,
        44.0 * unit,
        0.42,
        plain,
    );

    // Subheader: Back button (when inside any subpage) + Breadcrumb + Profile pills
    let sub_mid = layout.btn_back.y + layout.btn_back.h * 0.5;
    let in_subscreen = cur_screen.is_some();
    if in_subscreen {
        push_outlined(
            &mut shapes,
            layout.btn_back,
            if layout.btn_back.contains(mx, my) {
                bg_card_hover
            } else {
                bg_card
            },
            0.95,
            accent,
        );
        text(
            "‹ 返回上级",
            layout.btn_back.x + 10.0 * unit,
            sub_mid,
            layout.btn_back.w - 14.0 * unit,
            0.42,
            accent,
        );
    }
    let page_now = scroll / GRID_PAGE_SIZE + 1;
    let page_tot = (cards.len().max(1) + GRID_PAGE_SIZE - 1) / GRID_PAGE_SIZE;
    let crumb = screen_breadcrumb(cur_screen.as_deref(), iris_active.as_ref());
    let hdr_x = if in_subscreen {
        layout.btn_back.x + layout.btn_back.w + 10.0 * unit
    } else {
        layout.btn_back.x
    };
    let profiles_left = layout
        .profile_btns
        .first()
        .map(|(_, r)| r.x - 8.0 * unit)
        .unwrap_or(layout.panel.x + layout.panel.w - layout.pad);
    let hdr_max_w = (profiles_left - hdr_x).max(120.0 * unit);
    let page_suffix = if page_tot > 1 {
        format!(" · {page_now}/{page_tot}页")
    } else {
        String::new()
    };
    text(
        &format!("{crumb}{page_suffix}"),
        hdr_x,
        sub_mid,
        hdr_max_w,
        0.42,
        plain,
    );

    // Direct profile pills (only present for external Iris packs)
    if let Some(ip) = iris_active.as_ref() {
        for (name, r) in &layout.profile_btns {
            let active = ip
                .active_profile
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(name));
            push_outlined(
                &mut shapes,
                *r,
                if active {
                    [0.14, 0.34, 0.44]
                } else if r.contains(mx, my) {
                    bg_card_hover
                } else {
                    bg_card
                },
                0.96,
                if active { accent } else { border_dim },
            );
            let lbl = ip
                .profiles
                .iter()
                .find(|p| p.name == *name)
                .map(|p| p.label.as_str())
                .unwrap_or(name.as_str());
            text(
                lbl,
                r.x + 8.0 * unit,
                r.y + r.h * 0.5,
                r.w - 12.0 * unit,
                0.40,
                if active { accent } else { muted },
            );
        }
    }

    // Unified 2-column card grid (works in BOTH MC and SDR modes!)
    let mut hover_comment: Option<String> = None;
    if layout.btn_time_auto.contains(mx, my) {
        hover_comment = Some(McEnvironmentState::format_time_speed_comment(
            env.time_cycle_speed,
        ));
    }
    for (slot, card_r, ctrl_r) in &layout.cards {
        let Some(card) = cards.get(scroll + slot) else {
            continue;
        };
        let hover = card_r.contains(mx, my);
        if hover {
            hover_comment = Some(card.comment.clone());
        }
        let mid = card_r.y + card_r.h * 0.5;
        let is_nav = matches!(card.kind, UiCardKind::Nav { .. });
        let fill = if card.disabled {
            bg_card_disabled
        } else if hover {
            bg_card_hover
        } else if is_nav {
            bg_nav
        } else {
            bg_card
        };
        let edge = if card.disabled {
            border_disabled
        } else if hover {
            accent
        } else if is_nav {
            [0.20, 0.36, 0.48]
        } else {
            border_dim
        };
        push_outlined(&mut shapes, *card_r, fill, 0.95, edge);

        let title_col = if card.disabled { disabled_txt } else { plain };
        let title_max_w = if card.tag.is_some() {
            ctrl_r.x - card_r.x - 56.0 * unit
        } else {
            ctrl_r.x - card_r.x - 16.0 * unit
        };
        text(
            &card.title,
            card_r.x + 12.0 * unit,
            mid,
            title_max_w.max(40.0 * unit),
            0.43,
            title_col,
        );
        if let Some(tag) = card.tag {
            let tag_w = (36.0 * unit).round();
            let tag_h = (16.0 * unit).round();
            let tag_r = Rect {
                x: ctrl_r.x - tag_w - 6.0 * unit,
                y: mid - tag_h * 0.5,
                w: tag_w,
                h: tag_h,
            };
            let (tag_bg, tag_fg) = if card.disabled {
                ([0.12, 0.14, 0.18], disabled_txt)
            } else {
                ([0.10, 0.28, 0.24], emerald)
            };
            push_rect(&mut shapes, tag_r, tag_bg, 0.92);
            text(
                tag,
                tag_r.x + 4.0 * unit,
                mid,
                tag_r.w - 6.0 * unit,
                0.34,
                tag_fg,
            );
        }

        match &card.kind {
            UiCardKind::Nav { badge, .. } => {
                if let Some(b) = badge {
                    text(
                        b,
                        ctrl_r.x + 8.0 * unit,
                        mid,
                        ctrl_r.w - 28.0 * unit,
                        0.39,
                        if card.disabled { disabled_txt } else { muted },
                    );
                }
                text(
                    "›",
                    card_r.x + card_r.w - 18.0 * unit,
                    mid,
                    14.0 * unit,
                    0.56,
                    if card.disabled { disabled_txt } else { accent },
                );
            }
            UiCardKind::Slider { norm, disp, .. } => {
                let bar = Rect {
                    x: ctrl_r.x,
                    y: mid - 5.0 * unit,
                    w: (ctrl_r.w - 48.0 * unit).max(24.0),
                    h: 10.0 * unit,
                };
                push_rect(&mut shapes, bar, [0.13, 0.18, 0.24], 1.0);
                push_rect(
                    &mut shapes,
                    Rect {
                        w: bar.w * norm.clamp(0.0, 1.0),
                        ..bar
                    },
                    if card.disabled { [0.24, 0.30, 0.36] } else { accent },
                    1.0,
                );
                if !card.disabled {
                    push_rect(
                        &mut shapes,
                        Rect {
                            x: bar.x + bar.w * norm.clamp(0.0, 1.0) - 3.0,
                            y: bar.y - 3.0,
                            w: 6.0,
                            h: bar.h + 6.0,
                        },
                        plain,
                        1.0,
                    );
                }
                text(
                    disp,
                    bar.x + bar.w + 6.0 * unit,
                    mid,
                    44.0 * unit,
                    0.39,
                    if card.disabled { disabled_txt } else { amber },
                );
            }
            UiCardKind::Toggle { on, .. } => {
                let sw_w = 48.0 * unit;
                let sw_h = 22.0 * unit;
                let sw = Rect {
                    x: card_r.x + card_r.w - sw_w - 12.0 * unit,
                    y: mid - sw_h * 0.5,
                    w: sw_w,
                    h: sw_h,
                };
                let sw_col = if card.disabled {
                    [0.14, 0.18, 0.22]
                } else if *on {
                    emerald
                } else {
                    [0.22, 0.28, 0.35]
                };
                push_rect(&mut shapes, sw, sw_col, 0.96);
                let knob_x = if *on {
                    sw.x + sw.w - 19.0 * unit
                } else {
                    sw.x + 3.0 * unit
                };
                push_rect(
                    &mut shapes,
                    Rect {
                        x: knob_x,
                        y: sw.y + 3.0 * unit,
                        w: 16.0 * unit,
                        h: sw.h - 6.0 * unit,
                    },
                    if card.disabled { disabled_txt } else { plain },
                    1.0,
                );
                text(
                    if *on { "开" } else { "关" },
                    sw.x - 24.0 * unit,
                    mid,
                    20.0 * unit,
                    0.40,
                    if card.disabled {
                        disabled_txt
                    } else if *on {
                        emerald
                    } else {
                        muted
                    },
                );
            }
            UiCardKind::Stepper { disp, .. } => {
                push_outlined(
                    &mut shapes,
                    *ctrl_r,
                    if card.disabled { bg_card_disabled } else { [0.09, 0.14, 0.20] },
                    0.96,
                    if card.disabled { border_disabled } else { border_dim },
                );
                text(
                    &format!("‹  {disp}  ›"),
                    ctrl_r.x + 8.0 * unit,
                    mid,
                    ctrl_r.w - 14.0 * unit,
                    0.40,
                    if card.disabled { disabled_txt } else { amber },
                );
            }
            UiCardKind::Action { btn_label, .. } => {
                push_outlined(
                    &mut shapes,
                    *ctrl_r,
                    if card.disabled {
                        bg_card_disabled
                    } else if hover {
                        [0.18, 0.28, 0.38]
                    } else {
                        [0.11, 0.18, 0.26]
                    },
                    0.96,
                    if card.disabled { border_disabled } else { amber },
                );
                text(
                    btn_label,
                    ctrl_r.x + 10.0 * unit,
                    mid,
                    ctrl_r.w - 16.0 * unit,
                    0.40,
                    if card.disabled { disabled_txt } else { amber },
                );
            }
        }
    }

    // Scrollbar thumb when list exceeds 1 page
    if cards.len() > GRID_PAGE_SIZE {
        push_rect(&mut shapes, layout.scrollbar_track, [0.10, 0.15, 0.22], 0.85);
        let max_s = (cards.len() - GRID_PAGE_SIZE).max(1) as f32;
        let frac = (GRID_PAGE_SIZE as f32 / cards.len() as f32).clamp(0.14, 1.0);
        let thumb_h = layout.scrollbar_track.h * frac;
        let thumb_y = layout.scrollbar_track.y
            + (layout.scrollbar_track.h - thumb_h) * (scroll as f32 / max_s).clamp(0.0, 1.0);
        push_rect(
            &mut shapes,
            Rect {
                y: thumb_y,
                h: thumb_h,
                ..layout.scrollbar_track
            },
            accent,
            0.9,
        );
    }

    // Footer: hover option comment OR honest parse warnings + real GLSL status
    let has_parse_warn = active_pack.enabled && !active_pack.parse_warnings.is_empty();
    push_outlined(
        &mut shapes,
        layout.footer,
        if has_parse_warn { [0.16, 0.10, 0.04] } else { [0.036, 0.052, 0.078] },
        0.96,
        if has_parse_warn { amber } else { border_dim },
    );
    let f_mid = layout.footer.y + layout.footer.h * 0.5;
    if let Some(comment) = hover_comment {
        text(
            &format!("说明：{comment}"),
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.42,
            plain,
        );
    } else if !active_pack.enabled {
        text(
            "当前为无光影模式（原版 SDR）：标有「通用」的光照滑条可直接调节且自动保存，不增加显卡负担；左侧可启用真实 .zip 光影包。",
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.40,
            emerald,
        );
    } else if has_parse_warn {
        let warn_str = active_pack.parse_warnings.join(" · ");
        text(
            &format!("警告：部分项未识别（已用中性基线，不回退BSL）：{warn_str}"),
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.40,
            amber,
        );
    } else if let Some((ok_live, summary, statuses)) = runtime_summary {
        let badge_col = if ok_live { emerald } else { amber };
        let feats = if active_pack.parsed_features.is_empty() {
            String::new()
        } else {
            format!(
                "源码解析: {}   |   ",
                active_pack
                    .parsed_features
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · ")
            )
        };
        let detail = statuses
            .iter()
            .map(|s| format!("{} [{}]", s.pass_name, if s.ok { "OK" } else { "ERR" }))
            .collect::<Vec<_>>()
            .join(" ");
        text(
            &format!("{feats}{summary} ({detail})"),
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.39,
            badge_col,
        );
    } else {
        text(
            "放入真实 Iris/OptiFine 光影包 (.zip) 到 shaderpacks/ 后点击「重载」即可读取原包多级菜单与汉化。",
            layout.footer.x + 12.0 * unit,
            f_mid,
            layout.footer.w - 24.0 * unit,
            0.41,
            muted,
        );
    }

    font.set_raster(previous);
    let pool = &mut state.renderer.instance_pool;
    pool.upload(gpu, "rs5d_mc_shader_ui_shapes", &shapes);
    pool.upload(gpu, "rs5d_mc_shader_ui_text", &letters);
    let clip = ScissorRect {
        x: 0,
        y: 0,
        w: gpu.config.width,
        h: gpu.config.height,
    };
    let mut pass = state.renderer.window_ui.begin_pass(state, encoder, view);
    for (key, texture) in [
        ("rs5d_mc_shader_ui_shapes", overlay.white_texture()),
        ("rs5d_mc_shader_ui_text", font.atlas()),
    ] {
        if let Some((buffer, count)) = state.renderer.instance_pool.get(key) {
            pass.draw(texture, buffer, count, clip);
        }
    }
}

fn short_pack_name(display: &str) -> String {
    display
        .trim_end_matches(" (已导入)")
        .replace('_', " ")
        .replace("Shader ", "")
}
