# RedShift-5D

**0.9.2 · Windows x64 · 2026-12-20**

从二维战术地图切入三维战场。指挥官经营基地，队友直接接管战场上的单位。一个阵营由一名真人或电脑负责运营，可再加入最多四名 FPS 玩家。不同阵营仍可结盟。

RedShift-5D is an independent, modified fork of [VERA20K](https://github.com/YuriPlanet/vera20k). It is not an official release and is not affiliated with or endorsed by the upstream developers or Electronic Arts. See [notices and changes](NOTICE.md), the [upstream legal notice](LEGAL.md) and [GPLv3](LICENSE-GPL).

## TODO

1. 完善超级武器建筑模型的启动效果和就绪动画。
2. 替换初版中表现较差的阵营建筑和单位模型，补充更多建筑互动动画。
3. 改善射击与近战的命中反馈。
4. 让 AI 辅助系统更贴近真人队友的操作与配合（持续训练中）。
5. 探索与其他大型 MOD 的合作，推进兼容与适配工作。

<details>
<summary>English</summary>

1. Add activation effects and ready-state animations to superweapon buildings.
2. Replace lower-quality early faction buildings and unit models, and animate more building interactions.
3. Improve hit feedback for ranged and melee attacks.
4. Make the AI assistant respond and coordinate more like a human teammate. Training is ongoing.
5. Explore collaborations with other large mods and improve compatibility.

</details>

## 运行

使用自己的《红色警戒 2：尤里的复仇》安装。客户端不含原版游戏、第三方模型、音乐或地图包。将 RedShift-5D.exe 和 config.toml 放在同一目录。配置文件中的相对路径以该文件为基准。默认示例假设安装在原游戏目录的下一级。

```toml
[paths]
ra2_dir = ".."
assets_3d_dir = "."

[ini]
profile = "yr"
```

使用已有模型的玩家将 assets_3d_dir 指向同时包含 assets_3d 与 assets_3d_parts 的目录。分发新版本时请自行确认第三方资源的授权范围。Windows 用户设置写入 %LOCALAPPDATA%\RedShift-5D。旧版配置和存档保留在原处。

## 直控与联机

| 操作 | 按键 |
| --- | --- |
| 接管与脱离 | V |
| 更换单位 | E 或鼠标中键 |
| 开火 | 鼠标左键 |
| 灵魂升降 | 空格、C |
| 三维锁视角或释放指针 | Tab 上方的反引号键 |
| 战术地图、人称切换 | F3、F5 |
| 特殊交互、部署、特殊指令 | F、G、R |
| 打开或收起当前单位的技能说明 | ? 或 / |

血条旁的红色倒三角表示敌方，蓝色与绿色端标分别表示本方和盟友。联机第一人称左侧显示同阵营玩家的相对方向和距离，按地图格数计算。玩家标识按实际可见的身份绘制。

雷鸣潜艇按当前目标自动选择鱼雷或巡航导弹。超时空突击队可在敌方建筑边缘使用 C4。基地车展开后交还 RTS，奴隶矿场形态转换时保留控制权。

履带和轮式车辆用 W/S 沿车身前进或倒车，A/D 转动车身。鼠标控制视角和独立炮塔，转动准星不会改变行驶方向。

## 互联网与局域网

互联网和局域网均在新建游戏的「游戏模式」下拉框中选择「精简模式」或「战役模式」。战役房固定五人上限，关闭观战。房主进入房间后点击右侧的「选择战役」，在系列和关卡列表中查看缩略图与任务目标。确定后全员同步，取消则保留原关卡。

精简房间中，按队伍的「加入 RTS」申请运营席，按某位运营者下方的「加入 FPS」进入该阵营。已入队的玩家可以直接换队，不必先退回观察者。战役房间共用任务指定的一方，提供 1 个 RTS 席和最多 4 个 FPS 席。房主选择当前游戏版本中的战役和关卡。玩家需在本机安装一致的任务数据。公网至少两人开局。最上方的 RTS 运营席可选玩家或简单、中等、冷酷电脑。下方四个 FPS 子席点击即可加入或换位。四人以内可全部选 FPS，电脑自动接管 RTS。五人满房须保留一位真人运营。准备页可调游戏速度、战役难度、伤害、减伤、射速、射程、换人冷却和阵亡冷却。电脑运营默认使用中等难度，可在 RTS 席位下拉菜单中调整。战役专用 AI 尚未接入。

全屏战役影片按 Esc 或空格跳过。联机时每位玩家可投一票，右上角显示已投票数和所需票数。超过半数同意后全员一起跳过。两人需要两票，三人需要两票，四人和五人需要三票。未通过时继续播放，看到结尾后照常进入游戏。

互联网可选访客或注册账号。用户名为 1–24 个英文字母、数字、下划线或短横线，大小写不区分。密码为 8–64 个可打印 ASCII 字符。注册不要求邮箱，目前没有找回密码功能。登录成功后本机会记住账号名。「记住登录」会另存最长 30 天的登录令牌。公共电脑请勿勾选。注册名不能再用于访客登录。

测试版以 HTTPS 连接 47.108.255.31，实时中继使用 UDP 5000。运行前设置 VERA20K_LOBBY_URL 可指定独立的 HTTPS 大厅。进入同一房间需要相同的构建标识以及一致的规则、地图。远端联机服务独立运行，源码不含任何部署私钥。

自建大厅需要 Node.js 24 和可写的 SQLite 数据目录。部署 services/lobby/ 下的四个运行模块及 systemd 和 nginx 模板，将 VERA_ACCOUNT_DB 指向持久目录，备份数据库时保留访问限制。只允许本机反向代理连接后端，代理覆盖 X-Real-IP。更新服务程序时保留数据库。

## 从源码构建

在源码根目录使用稳定版 Rust。Windows GNU 构建需要 MinGW-w64 和 windres 加入 PATH。此版本在 Windows 64 位使用以下命令构建。首次构建需要下载 Cargo.lock 指定的依赖。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --locked --profile fast --bin RedShift-5D
.\target\fast\RedShift-5D.exe --version
```

构建标识包含源文件和启用的功能。测试包使用默认功能与 fast 配置。开发版组合键用于离线诊断。源码归档内的 src、gui 和 services 为对应源代码，android 仅保留工作空间解析需要的 Rust 库部分。部分内部 crate、INI 项、环境变量及网络协议字段保留兼容名称。

## Source and licensing

Use your own licensed game installation. The desktop build requires the stable Rust toolchain. The command above builds the Windows client directly from the source archive, without a Git checkout. Set ra2_dir in config.toml to your game directory. The companion source archive is RedShift-5D-0.9.2-source.zip. This distribution is provided without warranty.
