<p align="center"><img src="src/app/redshift.png" width="92" alt="RedShift-5D"></p>

<h1 align="center">RedShift-5D · 红移 5D</h1>

> **EA has not endorsed and does not support this product.**<br>
> This project is not endorsed by or affiliated with EA or its licensors.<br>
> [Game and model rights, credits and removal requests](NOTICE.md#rights)

<p align="center"><strong>Command an army from the tactical map. Step into the fight as one of its soldiers.</strong></p>
<p align="center">Windows x64　·　1.1.3　·　Single-player / LAN / Internet　·　Rust</p>
<p align="center"><a href="README.md">简体中文</a>　·　<strong>English</strong>　·　<a href="#start">Quick start</a>　·　<a href="#coop">Multiplayer</a>　·　<a href="#architecture">Architecture</a>　·　<a href="https://github.com/xcjk-tofuture/RedShift-5D-Assets">Models ↗</a></p>

---

**RedShift-5D** is an independent fork of [VERA20K](https://github.com/YuriPlanet/vera20k) that combines real-time strategy with first- and third-person control in *Red Alert 2: Yuri’s Revenge*. Each view presents the same battle. A tank you move stays where you left it, damage persists, and production keeps running while you switch perspectives.

For example, take control of a tank while a teammate manages the base. Drive around cover in third person, switch to first person to aim, then press **F3** to check where reinforcements are coming from. A third player can cover you on foot while the commander builds more units.

> **Bring your own game installation.** This repository contains desktop client and multiplayer service source code. Original game data, static models, animation packs and first-person equipment are separate. This fork is independently maintained and is unaffiliated with the upstream developers and Electronic Arts.

## Choose a mode

| Mode | Who runs the base | What you can do |
| --- | --- | --- |
| Solo skirmish | You or the computer | Switch between strategic orders and direct control to try different tactics and unit abilities |
| Solo campaign | Player or assisted command | Play locally installed missions and switch views while the mission runs |
| Standard multiplayer | One human or computer commander per faction | Compete or form alliances, with up to four additional FPS players per faction |
| Cooperative campaign | One shared command seat | Play on the same side with up to five people. The host chooses the mission, difficulty and control bonuses |

## What’s New in 1.1.3

- **Multi-core 3D rendering & stutter elimination**: Reworked sprite-atlas growth and parallelized 3D rendering passes to keep large 8–30 faction battles smooth.
- **3D camera & shaderpack ergonomics**: Added **F4** Perspective/Isometric toggle, **LMB+RMB drag-orbit-and-relock** while camera-locked, ultra-high-altitude 3D zoom with adjustable cloud decks, fixed map-border jagged edges, and kept heavy shaders off by default on first F3/F8 entry for lower-end GPUs.
- **VFX & HUD polish**: Restored Weather Storm overcast atmosphere, calibrated small/large mushroom cloud scales, unified unit status & health bars with a cleaner repair wrench icon, reorganized F3–F8 shortcuts, and added an in-game global **`?`** hotkey reference.
- **Experimental save-game migration**: Added one-click experimental upgrading of legacy save files to the current version in the load-game screen.

## TODO

- [x] Add activation effects and ready-state animations to superweapon buildings (all six superweapons implemented; ongoing polish).
- [ ] Implement the **VXLX dual-track HD voxel format** (backward-compatible standard track + 512/1024 brick-streamed LODs) and replace early models.
- [ ] Overhaul **3D explosion & firelight VFX** driven by retail animation timing profiles (eliminating 2D/3D overlap, multi-cluster blackbody fireballs, heat haze, and scorch decals).
- [ ] Make the AI assistant respond and coordinate more like a human teammate. Training is ongoing.
- [ ] Explore collaborations with other large mods and expand `RealEarthMaps` real-world map support.

<a id="start"></a>
## Quick start

### If you have a Windows test build

1. The all-in-one package (`RedShift-5D-1.1.3-win64-full.zip`) bundles the client, 3D assets and starter shaderpacks; for the client-only package (`RedShift-5D-1.1.3-win64-player.zip`), extract it to its own folder and keep `languages`, `config.toml` and the license files alongside the executable.
2. Edit `config.toml`. Point `ra2_dir` at the directory containing `ra2.mix` and `ra2md.mix`. If you have a 3D pack, set `assets_3d_dir` to the **parent** of `assets_3d` and `assets_3d_parts`. Relative paths resolve from the configuration file.
3. Run `RedShift-5D.exe` and start a skirmish. Try **F3** to change views, **V** to take direct control, and **F8** to configure 3D shaderpacks (Beta).

```toml
[paths]
ra2_dir = "D:/Games/RA2"
assets_3d_dir = "D:/Games/RedShift-5D-Assets"

[ini]
profile = "yr"
```

You can omit `assets_3d_dir` if you have no external models. New Windows settings go to `%LOCALAPPDATA%\RedShift-5D`. The client can read legacy VERA20K settings and saves. Save to a new slot to keep the original legacy file intact.

**Downloaded the source?** GitHub’s Download ZIP contains source files. Follow the [build instructions](#build) to produce an executable.

### Controls

| Context | Key | Action |
| --- | --- | --- |
| View modes | **F3** / **F4** | Switch 2D and 3D views / toggle Perspective vs. Isometric (1st vs. 3rd person while piloting) |
| Shaders & style | **F5** / **F8** | Cycle 3D render style (`Shift+F5` cycle shaderpack) / open 3D shader & display panel (`Shift+F8` cycle pack) |
| Display toggles | **F6** / **F7** | Toggle 3D fog of war (solo/observer) / toggle 3D damage popups (also inside F8 panel) |
| Unit control | **V** / **E** or middle mouse | Take or release control / switch unit (including 3rd-person control of armed defense structures) |
| Pilot settings | **ESC** | Choose among 5 vehicle control modes, camera sensitivity and saved profiles |
| 3D camera | **~** above Tab | Toggle camera lock and cursor release (hold LMB+RMB drag while locked to orbit and relock) |
| Ghost view | **Space** / **C** | Rise / descend |
| Driving | **W S** / **A D** | Hold W to turn and drive toward the reticle, S to reverse along the hull / steer manually |
| Combat | **Left mouse** | Fire. Fixed guns turn the hull toward the target. Manual steering takes priority |
| Unit actions | **F** / **G** / **R** | Interact, deploy or use a context-specific action |
| In-game help | **?** / **/** or top-right **[ ? ]** | Global 3D/FPS controls manual when not piloting; current unit ability card while piloting |

The Boomer picks torpedoes or cruise missiles by target. The Chrono Commando can plant C4 at an enemy building. Deploying an MCV hands control back to the commander. Press **?** for details while piloting a unit.

<a id="coop"></a>
## Play with friends

Choose LAN or Internet under Multiplayer. Internet play supports guests and registered accounts. The host selects a mode from the drop-down when creating a room.

- **Mid-join & live role swap** let new players join matches already in progress via state snapshots, switch between RTS / AI / FPS seats mid-match, migrate hosts, and track combat on dual RTS/FPS scoreboards with a live kill feed.
- **FPS seats** can use **F3** to move and attack from the tactical map. Production, repairs, sales and superweapons stay with the commander. Returning to an Internet campaign room after scoring requires the updated lobby service.
- **Two players** can split command and unit control. Take the RTS seat and have your teammate choose Join FPS beneath it. Both players can also take FPS seats and let the computer command.
- **Team battles** have one command seat per faction. FPS seats inherit that faction’s country. Players can move directly between teams. Alliances apply to factions.
- **Cooperative campaigns** use the mission picker on the right. Check the thumbnail and objectives before readying up. The lobby lists the chosen mission. Up to four players can all take FPS seats. A full five-player group needs one human commander. Campaign spectators are disabled. Internet games need at least two players.
- **Before launch**, the host can adjust speed, AI difficulty, damage, damage reduction, rate of fire, range, switching cooldown and respawn delay. Ready up to start. Press **Esc** or **Space** during a campaign movie to vote to skip it. A strict majority skips it for everyone.

Players need matching client builds, rules, maps and mission data. A matching version number alone does not establish compatibility. Use the same test package and compare the complete `network_build` from `RedShift-5D.exe --version`.

<details>
<summary>Accounts, lobby and self-hosting</summary>

Account names use 1–24 ASCII letters, digits, underscores or hyphens and are case-insensitive. Passwords use 8–64 printable ASCII characters. Email recovery is unavailable. Remembering a login stores a token for up to 30 days. Use guest mode on shared machines.

The test lobby uses HTTPS at `47.108.255.31` and UDP port 5000 for relay traffic. Set `VERA20K_LOBBY_URL` before launch to use your own HTTPS lobby. Self-hosting requires Node.js 24, persistent SQLite storage, an HTTPS reverse proxy and a UDP relay. Read the [lobby protocol](docs/lobby-protocol.md), [service templates](services/lobby/) and [relay guide](services/relay/README.md). Provide your own credentials and back up the account database.

</details>

## 3D assets

[RedShift-5D Assets](https://github.com/xcjk-tofuture/RedShift-5D-Assets) contains static buildings, trees, minerals and characters. Open `index.html` after extraction and select English. Search by name, ID or path to compare dimensions, component grids, snow variants and checksums. The viewer uses compressed previews. Open the original files to judge full detail.

Animations and first-person gear ship separately. Keep your existing asset path if you have a complete pack. Read the [model usage and credit terms](https://github.com/xcjk-tofuture/RedShift-5D-Assets/blob/main/LICENSE.md) before reusing assets.

<a id="architecture"></a>
## Architecture

[![RedShift-5D architecture showing commands, asset loading, simulation snapshots and rendering outputs](docs/architecture.png)](docs/architecture.png)

Orange arrows carry input and orders. Blue arrows carry rules and assets. Green arrows trace world state into rendering and audio through a read-only snapshot. Click the diagram for the original image.

| Source entry points | Responsibilities |
| --- | --- |
| [Input](src/app/input/) · [UI](src/ui/) | View switching, possession, lobby seats and shortcuts |
| [World simulation](src/sim/world/) · [AI command](src/sim/world/player_rts.rs) | Unit behavior, production, combat and campaign decisions |
| [Match runtime](src/app/match_runtime/) · [Presentation](src/app/presentation/) | Supply simulation frame data to the interface and scene |
| [3D renderer](src/render/world_3d.rs) · [Shaderpacks](src/render/mc_shaderpack.rs) · [3D view](src/app/presentation/render/view_3d.rs) | Load models and shaderpacks, assemble parts, place cameras, volumetric skies/water and combat effects |
| [Assets](src/assets/) · [Rules](src/rules/) · [Maps](src/map/) | Read original data, terrain, object definitions and missions |
| [Networking](src/net/) · [Player control](src/sim/world/network_crew.rs) · [Services](services/) | Negotiate rooms, assign control, synchronize commands and relay traffic |

<a id="build"></a>
## Build from source

The Windows x64 build uses stable Rust and MinGW-w64. Install Git and rustup and put `gcc` and `windres` on PATH. Run the following in PowerShell at the repository root. The first build downloads the locked dependencies.

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --locked --profile fast --bin RedShift-5D
.\target\fast\RedShift-5D.exe --version
if (-not (Test-Path .\target\fast\config.toml)) {
    Copy-Item .\config.toml.example .\target\fast\config.toml
}
```

Edit the paths as shown above and launch from `target\fast`. Keep the default feature set for compatibility with test builds. Read the [networking notes](docs/Networking.md) before changing both client and service behavior. Some crate names, environment variables and protocol fields retain upstream names for compatibility.

## Troubleshooting and feedback

| Symptom | First check |
| --- | --- |
| The menu fails to load | Check that `ra2_dir` points to the game root and both the base game and expansion files are present |
| Units or animations are missing in 3D | Check for an extra folder level and confirm whether you have the static collection or the complete pack |
| A friend’s room is missing | Compare the network entry point and full build identifier |
| Login works but the match times out | Check UDP 5000 connectivity to the relay. HTTPS login tests only the lobby connection |

Include the build identifier, map or mission, host or guest role, camera view, reproduction steps and expected outcome in a report. For synchronization issues, include logs from both players for the same period. Remove tokens, passwords and personal paths. Keep original game files and unauthorized assets out of submissions.

## Credits and licensing

This independent release builds on [VERA20K](https://github.com/YuriPlanet/vera20k) and retains upstream copyright and licensing notices. Read [GPLv3](LICENSE-GPL), the [upstream additional terms](LEGAL.md) and [modifications and third-party notices](NOTICE.md) together. Original games, trademarks and external assets belong to their respective rights holders. Windows test packages include a corresponding source archive.
