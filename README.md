<p align="center"><img src="src/app/redshift.png" width="92" alt="RedShift-5D"></p>

<h1 align="center">红移 5D · RedShift-5D</h1>

> **EA has not endorsed and does not support this product.**<br>
> This project is not endorsed by or affiliated with EA or its licensors.<br>
> 本项目由社区独立维护，与 EA 及其授权方无隶属关系。EA 未认可或支持本项目。<br>
> [原作与模型权利、署名及侵权反馈](NOTICE.md#rights)

<p align="center"><strong>在战术地图上指挥一支部队，下一秒就能从其中一名士兵的视角参战。</strong></p>
<p align="center">Windows x64　·　1.1.0　·　单人 / 局域网 / 互联网　·　Rust</p>
<p align="center"><strong>简体中文</strong>　·　<a href="README.en.md">English</a>　·　<a href="#start">快速开始</a>　·　<a href="#coop">联机协作</a>　·　<a href="#architecture">系统架构</a>　·　<a href="https://github.com/xcjk-tofuture/RedShift-5D-Assets">模型库 ↗</a></p>

---

**RedShift-5D** 基于 [VERA20K](https://github.com/YuriPlanet/vera20k) 二次开发，让即时战略指挥和第一、第三人称操控共享同一场《红色警戒 2：尤里的复仇》对局。部队的位置、交火结果和基地的生产进度都会延续到切换后的视角。

比如队友正在经营基地，你可以接管一辆坦克，从第三人称绕开障碍，换到第一人称瞄准。需要判断增援方向时，按 **F3** 回到战术地图。另一名队友可以同时操作步兵，指挥官继续生产和调兵。

> **运行前请准备自己的原版游戏安装。** 本仓库提供桌面客户端和联机服务源码。原版游戏数据、三维模型、人物动作与第一人称装备分开管理。本项目由独立团队维护，与上游开发者及 Electronic Arts 无隶属或背书关系。

## 选择你的玩法

| 模式 | 谁负责运营 | 你可以做什么 |
| --- | --- | --- |
| 单人遭遇战 | 自己或电脑 | 从全局指挥切到一线操控，测试不同单位的战术和技能 |
| 单人战役 | 玩家或辅助托管 | 使用本机安装的战役数据，在任务进行中切换视角 |
| 精简模式联机 | 每个阵营一名玩家或一台电脑 | 多个阵营对战或结盟，每方可再加入最多 4 名 FPS 玩家 |
| 战役模式联机 | 全队共享一个运营席 | 最多 5 人共同完成同一方的任务，房主选关、调难度和直控增益 |

## TODO

1. 完善超级武器建筑模型的启动效果和就绪动画。
2. 替换初版中表现较差的阵营建筑和单位模型，补充更多建筑互动动画。
3. 改善射击与近战的命中反馈。
4. 让 AI 辅助系统更贴近真人队友的操作与配合（持续训练中）。
5. 探索与其他大型 MOD 的合作，推进兼容与适配工作。

<a id="start"></a>
## 快速开始

### 已有 Windows 测试包

1. 完整整合包（`RedShift-5D-1.1.0-win64-full.zip`）已内置客户端、3D 模型与常用光影包，解压至原版游戏目录即可；如使用纯客户端包（`RedShift-5D-1.1.0-win64-player.zip`），请解压到独立目录并保留 `languages`、`config.toml` 和许可文件。
2. 打开 `config.toml`，将 `ra2_dir` 指向包含 `ra2.mix` 和 `ra2md.mix` 的游戏目录。已有完整三维包时，将 `assets_3d_dir` 指向包含 `assets_3d` 和 `assets_3d_parts` 的父目录。相对路径以配置文件为基准。
3. 启动 `RedShift-5D.exe`，先进入一局遭遇战。按 **F3** 检查视角切换，按 **V** 体验单位直控，按 **F8** 可开启或切换 3D 光影包（Beta）。

```toml
[paths]
ra2_dir = "D:/Games/RA2"
assets_3d_dir = "D:/Games/RedShift-5D-Assets"

[ini]
profile = "yr"
```

没有外部模型时可省略 `assets_3d_dir`。默认用户目录为 `%LOCALAPPDATA%\RedShift-5D`。程序兼容读取旧版 VERA20K 配置和存档。旧位置的存档保留原件，另存时请选择新槽位。

**只有源码？** GitHub 的 Download ZIP 是源码归档，需要按[构建步骤](#build)编译。

### 操作速查

| 场景 | 按键 | 功能 |
| --- | --- | --- |
| 查看战场 | **F3** / **F5** | 切换二维与三维 / 切换第一与第三人称 |
| 接管单位 | **V** / **E** 或中键 | 接管或脱离 / 切换单位（含带武器基地防御建筑第三人称直控） |
| 3D 光影（Beta） | **F8** | 导入并切换 Minecraft 真实光影包、画质档位、昼夜与雨雪天气 |
| 驾驶员设置 | **ESC** | 调整 5 种载具操控模式、视角灵敏度与动态模糊/景深相关体验 |
| 三维镜头 | **~**（Tab 上方） | 切换镜头锁定和释放鼠标 |
| 灵魂视角 | **空格** / **C** | 上升 / 下降 |
| 载具直控 | **W S** / **A D** | 按住 W 向准星方向转弯前进，S 沿车身倒车 / 手动左右转向 |
| 攻击 | **左键** | 开火。固定炮车辆会自动转向目标，手动转向优先 |
| 单位技能 | **F** / **G** / **R** | 交互、部署或特殊指令，取决于当前单位 |
| 查看技能 | **?** 或 **/** | 打开或收起当前单位说明 |

雷鸣潜艇按目标自动选择鱼雷或巡航导弹。超时空突击队可在敌方建筑边缘使用 C4。基地车展开后交还运营方。按 **?** 可在操作时查阅更多单位说明。

<a id="coop"></a>
## 和朋友开一局

在「多人游戏」选择「局域网」或「互联网」。互联网支持访客和注册账号。房主创建游戏时从下拉框选择模式。

- **中途加入与局内换位**　支持对局开局后直接中途加入（Mid-Join），通过实时状态快照秒同步战场并接管单位参战；局内可随时在 RTS / AI / FPS 席位之间切换，支持房主离场迁移、真人击杀播报与双视角计分板。
- **FPS 席位**　按 **F3** 打开战术地图，可移动和攻击。生产、维修、出售与超级武器由运营方控制。战役结算后可返回原房间，公网房间需要大厅服务同步更新。
- **两人搭档**　一个人坐 RTS 运营席，另一个人点该席下的「加入 FPS」。也可以两人都选 FPS，将运营交给电脑。
- **组队对战**　先选择运营席，再选择该阵营下的 FPS 子席。FPS 玩家跟随运营方的国家。可以直接换队。联盟关系在阵营之间设置。
- **合作战役**　在房间右侧「选择战役」查看关卡缩略图与任务目标。房间列表同步显示选中的任务。最多 4 人可以全选 FPS，满 5 人时需要一位真人运营。联机战役关闭观战，公网至少两人开局。
- **开局前**　房主可调游戏速度、电脑难度、伤害、减伤、射速、射程以及换人和阵亡冷却。所有人准备后开始。播放战役影片时按 **Esc** 或 **空格** 投票，超过半数同意后全员跳过。

联机需要匹配的客户端构建、规则、地图和任务数据。版本号相同也可能使用不同构建。先让所有玩家运行同一测试包，用 `RedShift-5D.exe --version` 比对完整的 `network_build`。

<details>
<summary>账号、大厅和自建服务</summary>

账号名支持 1–24 个英文字母、数字、下划线或短横线，忽略大小写。密码为 8–64 个可打印 ASCII 字符。目前没有邮箱找回功能。记住登录会保存最多 30 天的令牌，共用机器建议使用访客模式。

测试大厅通过 HTTPS 连接 `47.108.255.31`，对局中继使用 UDP 5000。启动前可通过 `VERA20K_LOBBY_URL` 指定独立的 HTTPS 大厅。自建服务需要 Node.js 24、可持久化的 SQLite 数据目录、HTTPS 反向代理和 UDP 中继。参考 [大厅协议](docs/lobby-protocol.md)、[大厅及部署模板](services/lobby/) 与 [中继说明](services/relay/README.md)。请自行配置凭据并备份账号数据库。

</details>

## 三维资源

[RedShift-5D Assets](https://github.com/xcjk-tofuture/RedShift-5D-Assets) 单独维护建筑、树木、矿物和人物静态模型。下载后打开 `index.html`，可按名称、单位 ID 或路径检索，查看原始尺寸、部件、雪地变体和校验值。网页展示压缩预览，最终精度以原文件为准。

完整动画和第一人称装备单独分发。已有完整包的玩家请保留原来的资源路径。使用模型前请阅读[模型使用与署名条款](https://github.com/xcjk-tofuture/RedShift-5D-Assets/blob/main/LICENSE.md)。

<a id="architecture"></a>
## 系统架构

[![红移 5D 系统架构图，展示指令、规则资源和只读帧快照如何连接模拟与表现层](docs/architecture.png)](docs/architecture.png)

橙色箭头表示玩家指令，蓝色表示资源与规则，绿色表示世界状态到画面和音频的输出。点击图片可查看原图。

| 从哪里读代码 | 对应职责 |
| --- | --- |
| [输入](src/app/input/) · [交互界面](src/ui/) | 处理镜头切换、接管、房间席位和快捷指令 |
| [世界模拟](src/sim/world/) · [电脑运营](src/sim/world/player_rts.rs) | 推进单位行为、资源生产、战斗与任务决策 |
| [对局运行时](src/app/match_runtime/) · [表现层](src/app/presentation/) | 从模拟状态取得帧数据，交给界面和场景渲染 |
| [三维渲染](src/render/world_3d.rs) · [光影管线](src/render/mc_shaderpack.rs) · [三维视图](src/app/presentation/render/view_3d.rs) | 解析模型与光影包、组装部件、计算视角、体积云水体与战场特效 |
| [资源](src/assets/) · [规则](src/rules/) · [地图](src/map/) | 读取原版文件、地形、对象定义和任务数据 |
| [网络](src/net/) · [联机直控](src/sim/world/network_crew.rs) · [服务端](services/) | 房间协商、控制权、指令同步和中继 |

<a id="build"></a>
## 从源码构建

Windows x64 使用稳定版 Rust 和 MinGW-w64。先安装 Git、rustup，并将 `gcc` 和 `windres` 加入 PATH。在已有仓库根目录运行下面的 PowerShell 命令。首次构建需要联网下载锁定版本的依赖。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --locked --profile fast --bin RedShift-5D
.\target\fast\RedShift-5D.exe --version
if (-not (Test-Path .\target\fast\config.toml)) {
    Copy-Item .\config.toml.example .\target\fast\config.toml
}
```

按上面的路径示例修改配置，再进入 `target\fast` 运行程序。从源码构建时请保持默认功能集，同步修改客户端和服务端前先阅读[网络说明](docs/Networking.md)。内部部分 crate、协议字段和环境变量保留上游名称以兼容现有数据。

## 常见问题与反馈

| 现象 | 首先检查 |
| --- | --- |
| 无法加载菜单 | 确认 `ra2_dir` 指向游戏根目录，检查原版与资料片文件是否齐全 |
| 二维正常，三维缺少单位或动作 | 检查资源路径是否多套一层目录，以及使用的是静态库还是完整包 |
| 看不到同伴的房间 | 确认双方进入相同的联网入口并比对完整构建标识 |
| 能进大厅，开局超时 | 检查游戏中继的 UDP 5000 连通性。能访问 HTTPS 大厅只验证了登录链路 |

提交问题时请附上构建标识、地图或关卡、房主或客机身份、视角、复现步骤和预期结果。同步问题请尽量提供双方同一时段的日志，先移除令牌、密码和个人路径。请勿提交原版游戏文件或未获授权的资源。

## 来源与许可

代码基于 [VERA20K](https://github.com/YuriPlanet/vera20k)，保留上游版权及许可声明。请一并阅读 [GPLv3](LICENSE-GPL)、[上游附加条款](LEGAL.md) 和 [修改与第三方声明](NOTICE.md)。原版游戏、商标和外部资源的权利分别归其权利人所有。Windows 测试包附带对应源码归档。
