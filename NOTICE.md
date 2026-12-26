# RedShift-5D 1.0.3

Version 1.0.3 fixes first- and third-person deploy validation (preventing false deploy states and leftover blockers), replaces the retail 2D RING move flash with a cyan-green 3D directional marker, deepens 3D fog-of-war darkness, restores discrete pilot options to checkboxes and dropdowns, tones down blinding weapon VFX while restoring aircraft ordnance trails, and surfaces Boomer submarines when launching cruise missiles.

> **EA has not endorsed and does not support this product.**<br>
> This project is not endorsed by or affiliated with EA or its licensors.<br>
> 本项目由社区独立维护，与 EA 及其授权方无隶属关系。EA 未认可或支持本项目。

<a id="rights"></a>
## 权利与反馈 / Rights and reports

红移 5D 是为《红色警戒 2：尤里的复仇》社区维护的非官方、非商业项目。原游戏角色、建筑设计、美术及商标的相关权利归 Electronic Arts 或相应权利人所有。项目仅在有权许可的范围内授权使用自己的贡献。公开下载不代表已获准改编、商用或再分发原游戏或第三方素材。

[代码许可](LICENSE-GPL)和[上游附加条款](LEGAL.md)继续适用。上述项目定位不改变代码许可。使用三维素材前，请核对[模型库条款](https://github.com/xcjk-tofuture/RedShift-5D-Assets/blob/main/LICENSE.md)及各文件的许可。

如发现涉嫌侵权、来源标注错误或遗漏署名，请通过 [GitHub Issues](https://github.com/xcjk-tofuture/RedShift-5D/issues) 联系维护者，附上文件路径或链接及简要说明。我们会尽快核实，确认侵权后及时删除相关内容，并补正错误或遗漏的署名。请勿在公开留言中提交个人隐私信息。

[《命令与征服》系列 MOD 指南](https://www.ea.com/games/command-and-conquer/news/modding-faq) · [EA 内容政策](https://help.ea.com/en/articles/security-and-rules/ea-content-policy/)

RedShift-5D is an unofficial, noncommercial community project for Red Alert 2: Yuri’s Revenge. Electronic Arts and the respective rights holders retain their rights in the original characters, building designs, artwork and trademarks. The project can license only contributions it has the right to license. Public access alone grants no permission to adapt, commercialize or redistribute game or third-party assets.

The [code license](LICENSE-GPL) and [upstream terms](LEGAL.md) remain unchanged. Check the [model terms](https://github.com/xcjk-tofuture/RedShift-5D-Assets/blob/main/LICENSE.md) and individual licenses before using 3D assets.

For copyright or attribution concerns, [contact the maintainers](https://github.com/xcjk-tofuture/RedShift-5D/issues) with the file path or URL and a brief explanation. We will investigate promptly, remove material confirmed to infringe rights and correct missing or inaccurate credits. Please keep private information out of public issues.

[Command & Conquer modding guidelines](https://www.ea.com/games/command-and-conquer/news/modding-faq) · [EA content policy](https://help.ea.com/en/articles/security-and-rules/ea-content-policy/)

## 版本与署名 / Versions and credits

Version 1.0.1 improves forest rendering, campaign synchronization and room return, pilot and observer controls, vehicle steering, refinery deliveries, infantry animation, superweapon indicators and Windows taskbar icons.

Version 1.0.0 integrates the campaign assistance and tactical AI changes developed in the Gemini worktree, including base management, mission protection, garrison orders and corrections to structure weapon origins. The same mission policy applies to Internet and LAN campaign commanders.

Windows release artwork and both taskbar variants use the original RedShift-5D mark. Windows version fields follow the package version.

The December 20 update adds single-side campaign rooms, persistent lobby accounts, revised player seats and independent hull steering. Campaign files are read from each player’s own installation.

Independent modified desktop distribution, 2026-12-20. The upstream project is VERA20K, copyright © 2026 Halvor Nikolai Rusten and the VERA20K contributors. The upstream authors and Electronic Arts do not sponsor, support or endorse this fork. All original attribution, copyright, warranty and license notices are retained. The upstream notice in LEGAL.md is presented as upstream attribution. Its official services and branding are not offered as part of this release.

Changes include direct FPS and third-person control, switching between tactical and unit views, cooperative multiplayer roles, lobby compatibility, water and terrain rendering, unit and combat effects, keyboard safety, automatic Boomer weapon selection, deployment handoff, Chrono Commando sabotage, and independent names, artwork and distribution settings.

The modified code is licensed under the GNU General Public License version 3 with the applicable upstream additional terms. See LICENSE-GPL and LEGAL.md. The new RedShift-5D icon sources are in src/app and supplied under the same code license. This software comes without warranty. Download the matching source separately as RedShift-5D-1.0.3-source.zip from the client download page.

This product includes software developed by the Ares Contributors. See LICENSES/Ares.txt.
This product includes software developed by the Phobos Developers. See https://github.com/Phobos-developers/Phobos.
The Bink decoder and xBR scaler incorporate work from FFmpeg, distributed here under GPLv3 or later. Decoder copyright © 2007–2011 Peter Ross, 2009 Daniel Verkamp and 2009 Konstantin Shishkov. Scaler copyright © 2011–2012 Hyllian/Jararaca and 2014 Arwa Arif.
Noto and Unifont notices are in src/render/fonts in the source archive and LICENSES in the desktop package.

Red Alert and Command & Conquer are trademarks of Electronic Arts. Original game assets, third-party models, and community modifications are separate from this source license.

## 中文修改与署名说明

红移 5D 是基于 VERA20K 的独立桌面修改版。上游版权所有者为 Halvor Nikolai Rusten 和 VERA20K 贡献者，版权年份为 2026 年。本项目与上游开发者及 Electronic Arts 无隶属关系，未获得其赞助或背书。保留上游版权、许可和免责声明。[上游法律声明](LEGAL.md) 作为来源说明保留。

1.0.3 修复第一/第三人称部署条件校验（避免误判已部署和残留空气墙），将原版 2D RING 移动闪圈统一替换为青绿色 3D 方向双圈指引，加重 3D 黑雾与战争迷雾，将驾驶设置里的点选/开关项恢复为勾选框与下拉框，降低过于遮挡视线的射击特效并补全飞机导弹/炸弹尾迹，同时让雷鸣潜艇发射导弹时主动上浮。

1.0.1 改进密林渲染、战役同步与回房、FPS 席位与观战权限、车辆转向、矿车卸矿、步兵动作、超级武器就绪提示和 Windows 任务栏图标。

1.0.0 合并了战役电脑运营和战术指令改进，涵盖基地管理、任务目标保护、驻军指令和建筑开火点。局域网与互联网战役使用相同的任务保护逻辑。此版本还包含第一与第三人称直控、战术视角切换、多人协作席位、持久账号、独立底盘转向、水体与地形表现、战斗特效、雷鸣潜艇自动选弹、部署交接及超时空突击队爆破。Windows 图标使用红移 5D 标志，版本号跟随软件包。

修改版代码按 [GPLv3](LICENSE-GPL) 和适用的[上游附加条款](LEGAL.md) 提供。图标源文件随代码提供，适用同一代码许可。软件不提供担保。可在客户端下载页单独下载对应源码 RedShift-5D-1.0.3-source.zip。

- 本项目包含 Ares 贡献者和 [Phobos 开发者](https://github.com/Phobos-developers/Phobos) 的工作。
- Bink 解码器与 xBR 缩放器采用 FFmpeg 的部分代码，以 GPLv3 或更高版本分发。解码器版权属于 Peter Ross（2007–2011）、Daniel Verkamp（2009）及 Konstantin Shishkov（2009）。缩放器版权属于 Hyllian/Jararaca（2011–2012）及 Arwa Arif（2014）。
- Noto 和 Unifont 字体声明位于源码的 `src/render/fonts` 和 Windows 包的 `LICENSES` 目录。

Red Alert 和 Command & Conquer 为 Electronic Arts 的商标。原版资源、第三方模型及社区模组单独适用各自授权。
