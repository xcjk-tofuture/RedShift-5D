# RedShift-5D

**0.9.0 Beta · Windows x64 · 2026-12-20**

从二维战术地图切入三维战场。指挥官经营基地，队友直接接管战场上的单位。一个阵营由一名真人或电脑负责运营，可再加入最多四名 FPS 玩家。不同阵营仍可结盟。

RedShift-5D is an independent, modified fork of [VERA20K](https://github.com/YuriPlanet/vera20k). It is not an official release and is not affiliated with or endorsed by the upstream developers or Electronic Arts. See [notices and changes](NOTICE.md), the [upstream legal notice](LEGAL.md) and [GPLv3](LICENSE-GPL).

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

多人游戏可使用局域网，也可进入互联网访客大厅。测试版以 HTTPS 连接 47.108.255.31，实时中继使用 UDP 5000。运行前设置 VERA20K_LOBBY_URL 可指定独立的 HTTPS 大厅。进入同一房间需要相同的构建标识以及一致的规则、地图。远端联机服务独立运行，源码不含任何部署私钥。

## 从源码构建

在源码根目录使用稳定版 Rust。Windows GNU 构建需要 MinGW-w64 和 windres 加入 PATH。此版本在 Windows 64 位使用以下命令构建。首次构建需要下载 Cargo.lock 指定的依赖。

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --locked --profile fast --bin RedShift-5D
.\target\fast\RedShift-5D.exe --version
```

构建标识包含源文件和启用的功能。测试包使用默认功能与 fast 配置。开发版组合键用于离线诊断。源码归档内的 src、gui 和 services 为对应源代码，android 仅保留工作空间解析需要的 Rust 库部分。部分内部 crate、INI 项、环境变量及网络协议字段保留兼容名称。

## Source and licensing

Use your own licensed game installation. The desktop build requires the stable Rust toolchain. The command above builds the Windows client directly from the source archive, without a Git checkout. Set ra2_dir in config.toml to your game directory. The companion source archive is RedShift-5D-0.9.0-beta-source.zip. This distribution is provided without warranty.
