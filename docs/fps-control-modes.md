# FPS control modes

Open **Esc → Game Controls** during an offline skirmish to change mode.
`F3` changes the tactical view, `V` enters or leaves first person, and `E` attaches
to a unit. In first person, `Tab` releases the pointer so the player can click
the sidebar or map.

After taking over a unit, RTS orders skip it until the player releases it.
Aiming at a unit and pressing `E` changes the attachment. Scrolling in FPS
keeps the current unit.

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

While the AI owns RTS, the four order buttons appear beside the bottom-left
FPS minimap. Use `Tab` to free the pointer and click a button. Green marks
the current order, and amber marks an order that still needs a target.

The local input mode routes controls and resolves cursor targets. The simulation
owns delegated RTS orders and runs them through the existing house production,
placement, and unit command handlers. Following a unit is a camera operation.
The delegation state is local to the match and starts in Manual after loading a save.
The current replay format records the match up to its first RTS handoff to AI.

## Multiplayer crews

Use the same build on all clients. In a standard network Battle room, pick
the same explicit start for players who should share one base. Separate
starts keep separate Houses, including when both Houses join the same team.
Use the existing team controls for alliances.

The host clicks a seated player's name to choose the RTS operator or
**AI 运营，全员 FPS**. The lowest seated row runs the base by default.
A human operator can play alone or with up to four FPS pilots. An AI-operated
House can have one to four pilots. For a computer with no pilots, add an
ordinary AI opponent. Spectators never fill an operating seat.

Click the host's name to edit hero settings before starting. The host can
also type `/fps 125 20 5 10 150 200` in the room. The six numbers set damage
percent, damage reduction percent, time between switches in seconds, death
delay in seconds, firing rate percent and range percent. These are the defaults.
All clients use the room values until the match ends.

Pilots start in ghost view. Aim at a mobile unit of your own House and press
`E`. The first accepted claim wins. `C` releases the unit and `F5` changes
camera. The gold marker identifies a controlled hero. Releasing does not clear
the switch timer. Death starts a new delay before the next claim. If the
operator disconnects while pilots remain, the AI takes over the base.

Standalone campaign, skirmish and dedicated cooperative campaign rooms retain
their own seat and control rules.

### Testing LAN on one Windows PC

Start the same vera20k.exe again for each additional player, up to eight
windows. The first client keeps the original LAN ports. Additional clients
use loopback, start windowed, and get separate preferences and names such
as LocalP2. Host the room in the first window and join from **Network** in
the others. Pick the same start for an RTS player and their FPS teammates.
Opening the executable twice does not require a second game installation.
