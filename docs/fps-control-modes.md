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
