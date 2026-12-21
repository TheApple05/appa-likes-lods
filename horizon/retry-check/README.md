# Far terrain after a delayed server reply

On [stock Horizon](https://github.com/horizon-rust/horizon/commit/7bb1dbb16cee81d9f44b45553ab378e258aa8e16), the single-player view stayed at six chunks until LODs were toggled. [The fix](../source-retry.patch) restored a 32-chunk terrain range on its own. The captures were taken 15 seconds after the server resumed, before any settings change.

| Stock · `7bb1dbb16cee` | Patched · `9cf07d074af3` |
| --- | --- |
| [![Stock view with near terrain only](stock.png)](stock.png) | [![Patched view with distant snow peaks](candidate.png)](candidate.png) |
| [Stock status](stock.json) | [Patched status](candidate.json) |

| Observation | Stock | Patched |
| --- | ---: | ---: |
| Requested LOD distance | 32 | 32 |
| Near chunks already loaded | 213 | 213 |
| Server timeout warnings | 1 | 0 |
| First status request during the pause | 9,765 ms | 16 ms |
| Terrain range after 15 seconds | 6 | 32 |
| Active far tiles after 15 seconds | 0 | 1,577 |
| Resident far quads after 15 seconds | 0 | 3,800,096 |

## Method

Both uninstrumented 26.4.1 clients were built with the locked fast profile for Windows x64. They ran offscreen on the same RTX 3090 with Vulkan at 1280 × 720. Each used a fresh copy of the same Overworld test save, seed 1234, without generated LOD caches. Render distance was 6, simulation distance 5, Far Detail Full and the frame limit 60. The player was in spectator mode at (560, 280, 860).

1. Start with LODs off. Set `camera pose 560 281.62 860 -90 12 --fov 70` and confirm six chunks with no far tiles.
2. Use `server-hold on` to keep simulation still. The hold continues serving control requests. Separately pause only the test client's integrated `Server thread` for 12 seconds using a Windows debugging call.
3. Send `lod-distance 32` and request `status` while the server is paused. Both clients still reported no terrain source just before resume. The patched client continued rendering while waiting.
4. Resume the thread, send `server-hold off` and wait for `time 6000` to complete as a synchronous server check. Leave the settings unchanged. Capture `status` and the rendered frame at 15 seconds after resume.
5. Only after the capture, toggle LODs off and on again. Both clients then showed integrated terrain, confirming the save could supply a source. Both exited cleanly.

The tested fix is in [Horizon PR #25771](https://github.com/horizon-rust/horizon/pull/25771). This is a controlled reproduction of [Horizon issue #25713](https://github.com/horizon-rust/horizon/issues/25713). The first status timing measures responsiveness during the artificial delay. It does not measure terrain generation speed or completion of every tile.
