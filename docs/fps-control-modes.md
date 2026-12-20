# FPS control modes

Open **Esc → Game Controls** during an offline skirmish to change mode.
Use `V` to take control or release your unit to ghost view in solo and
network games. A pilot in ghost view can press `V` again to take a unit.
`E` or a middle click switches units without releasing first. Use `F3` for
the tactical map and `F5` to switch first/third person. The physical key
above Tab (`~`, no Shift needed) locks the tactical 3D camera or frees
the FPS pointer. Left click fires. Space and C only change ghost height
while in role view. The 2D event and cheer keys are unchanged.
Press `?` (the slash key, with or without Shift) to open or close the current
unit's ability card. It does not pause the match. Switching units or opening
the tactical map closes it. Chat retains the key while editing a message.

The Boomer automatically uses torpedoes against water targets and cruise
missiles against land targets. R does not switch its weapons. A Chrono
Commando can plant a timed charge on a valid enemy building at close range
with F or the fire button. The Siege Chopper must have a valid landing
site to deploy. A deployed construction yard returns to RTS control.
The Slave Miner keeps its pilot through deployment and packing up.

In first or third person, hold W to steer a tracked or wheeled vehicle
toward the reticle. For a sharp turn the hull slows and pivots before
accelerating. Hold S to reverse along the hull. Looking behind you while
reversing guides the rear of the vehicle. A and D override mouse steering
to pivot in place or turn while driving in either direction. At rest the
mouse aims the turret independently. These controls also apply to LAN pilots.

When driving a transport, aim at a nearby ally and press `F` to board them.
An out-of-range target or a full hold leaves everyone aboard. Use `G` or `R`
to unload. Press `G` to exit as a passenger. For transport helicopters,
`F` lands before boarding. With passengers aboard, aim at empty ground
and press `F` to take off.

| Mode | RTS control | Attached unit | AI orders |
| --- | --- | --- | --- |
| Manual (老蒋模式) | Player | Player | Normal tactical orders |
| Cooperative (协作模式) | AI or player | Player | Aggressive attack, guard, defend, rally to the player's unit |
| Observer (懒狗模式) | AI | AI | Attack the clicked enemy, guard, defend, rally to a clicked map cell |

In Cooperative, the **Take RTS Control** button gives the player the base and tactical
orders. **Give RTS to AI** hands those duties back to the AI. Active production
and accepted unit orders continue through the handoff. The unit the player directly
controls keeps its separate control assignment.

While the AI owns RTS, the order buttons appear beside the bottom-left
FPS minimap. Use `~` to free the pointer and click a button. Green marks
the current order, and amber marks an order that still needs a target.

The local input mode routes controls and resolves cursor targets. The simulation
owns delegated RTS orders and runs them through the existing house production,
placement, and unit command handlers. Following a unit is a camera operation.
The delegation state is local to the match and starts in Manual after loading a save.
The current replay format records the match up to its first RTS handoff to AI.

## Multiplayer crews

Run the same build on every client. Each House in a network Battle has one
RTS operator and up to four FPS pilots. Use the team controls for alliances.
Allies can keep separate bases.

* To play RTS, keep your operator row. Click **+ 加入 FPS** under another
  operator to join that base as a pilot.
* For two pilots against a Brutal computer, have the host choose **电脑运营，全员 FPS**
  on their own name. The second player joins under that same computer operator.
  Add the Brutal computer in the opposing group. Both pilots can keep Random starts.
* The FPS rows inherit the operator's nation, start, color and alliance.
  To leave a group, choose **退出小队，独立运营 RTS** from the name menu when
  the map has a start available. A player who joins an existing computer
  takes its base and initial difficulty under the crew AI. Any FPS member of
  a crew without a human operator can select Easy, Normal or Hard on its RTS
  row. The host validates team membership before publishing the choice.
  Independent opponents keep their difficulty.
- Modern multiplayer battles start at a target of 90 simulation frames per
  second. The host can also select 120 or 144. Effective speed depends on
  every peer and the network. Switch and respawn countdowns follow the
  synchronized clock. Use matching clients and relay protocol versions.
* The host can change six settings in the bottom panel before starting.
  The room command `/fps 125 20 5 10 150 200` sets the defaults in order of
  damage percent, damage reduction percent, switch delay in seconds,
  respawn delay in seconds, fire rate percent and range percent.

Pilots start in ghost view. Move with WASD, change height with Space and C,
turn with the mouse and zoom with the wheel. The bottom-left portrait shows
the exact unit that E will request. Left click in ghost view never claims
a unit or queues a shot. M toggles the radar and card.
The first accepted claim wins. A gold marker identifies an occupied hero.

F3 toggles the 2D tactical map. Use the arrows to pan and the wheel to zoom.
Opening the map stops direct movement and fire and selects your current hero.
Use normal RTS selection, move, attack, force fire, attack-move and Stop
on your own mobile units. The hero uses RTS targeting until direct control
resumes. Changing views preserves the remaining weapon reload time.
Other pilots keep exclusive control of their heroes. E takes the unit under
the cursor or the single selected unit when pointing at clear ground. It
returns to 3D subject to the same ownership, cooldown and visibility rules.
F3 returns to direct control and cancels your hero's remaining route.
F5 changes the attached camera, G deploys or packs up, and V releases
the unit. Releasing does not clear the switch cooldown. If the operator
leaves while pilots remain, AI takes over.

LAN Battles with pilots send inputs every simulation frame, with an initial
three-frame lead that can adapt to network conditions. RTS-only LAN games,
online relay timing and authored cooperative campaigns retain their clocks.

### Testing LAN on one Windows PC

Launch the same vera20k.exe again for each additional player, up to eight
windows. The first client keeps the original LAN ports. Additional clients
use loopback and start windowed with separate preferences and names such
as LocalP2. Host the room in the first window and join from Network in the
others. No second game installation is needed.

### Articulated infantry assets

The optional CAST255 set uses the existing `assets_3d/INFANTRY_POSES`
directory. Keep `CAST255.json` and its `CAST255_*.vxl` and `CAST255_*.hva`
pairs together. Both viewpoints use the same shot order. For the lunar
infantryman's two pistols include `assets_3d/viewmodels/LUNR.glb` as well.

Each VXL retains the Motion export's named limbs and its RGB palette at
byte 34. Its HVA contains each clip's consecutive frames in limb order.
Exporters rotate the source forward axis from −Y to +X and apply a single
scale for all poses of a character, preserving bone translations, falls
and platform height. The manifest maps each game ID to its assembled
Ready height, clips `[first_frame, frame_count, loop]` and muzzle sockets
`[limb_index, local_xyz]`. Loops have a duplicate endpoint and run at
30 frames per second. The unit's action stage drives shots and transitions.

TRST maps to TERROR and YURIX maps to YURIPR. All three engineers use
YENGINEER art and animations while retaining their own game rules.
