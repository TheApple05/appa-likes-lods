package dev.horizonlab.bench;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.mojang.blaze3d.systems.RenderSystem;
import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.ArrayList;
import java.util.List;
import net.fabricmc.api.ClientModInitializer;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.screens.ConnectScreen;
import net.minecraft.client.gui.screens.TitleScreen;
import net.minecraft.client.multiplayer.ServerData;
import net.minecraft.client.multiplayer.resolver.ServerAddress;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.LevelSettings;
import net.minecraft.world.level.WorldDataConfiguration;
import net.minecraft.world.level.levelgen.WorldOptions;
import net.minecraft.world.level.levelgen.presets.WorldPresets;
import net.minecraft.world.phys.Vec3;

/**
 * Dev-only benchmark driver for the vanilla client (tools/perf_bench.py): the
 * same steps horizon-ctl drives in Horizon. From the title screen it creates a
 * fresh creative world with the script's seed, waits until the spawn area is
 * loaded, then for each scene teleports, waits for the chunks, settles and
 * flies the player along a straight line at constant speed, facing along it,
 * recording every frame time. Events go to the output file as JSON lines as
 * they happen; the game quits after the last scene.
 *
 * Script (system property horizon.bench.script): {"world", "seed", "settle",
 * "seconds", "timeout", "scenes": [{"name", "from": [x,y,z], "to": [x,y,z],
 * "pitch", "settle"?, "setup"?: [command...], "cleanup"?: [command...]}]}: a scene's own settle replaces
 * the script's, its setup commands (tools/stress_scenes.py) run once its chunks are loaded and its cleanup
 * commands after its flight. "server" ("host:port") joins that server instead of creating a world (the
 * player needs op there for /tp and /time). Output: horizon.bench.out.
 */
public final class VanillaBench implements ClientModInitializer {
    private static VanillaBench bench;

    private enum Phase { TITLE, WORLD, TELEPORT, LOAD, SETTLE, FLY, REDSTONE, DONE }

    private final JsonObject script;
    private final Path out;
    private final List<JsonObject> scenes = new ArrayList<>();
    private Phase phase = Phase.TITLE;
    private int scene = -1;
    private long phaseStart;
    private long lastFrame;
    private long readyCheck;
    private long lastTrace;
    private int capture;
    private boolean playable;
    private boolean beganScene;
    private long sceneStart;
    private String pendingCapture;
    private float[] pendingDepth;
    private java.util.concurrent.CompletableFuture<Void> writing;
    private static final boolean TRACE = System.getProperty("horizon.bench.trace") != null;
    private int lastLoaded = -1;
    private long lastChange;
    private final List<Float> frames = new ArrayList<>();
    /** Client tick durations (Minecraft.tick) while flying, in milliseconds. */
    private final List<Float> ticks = new ArrayList<>();
    private long tickStart;
    /** tools/redstone_diff.py: the machine being stepped, and its index in the script's "redstone" list. */
    private RedstoneDiff diff;
    private int machine;

    /** Fabric's entrypoint instance; the benchmark itself is the static one. */
    public VanillaBench() {
        this.script = null;
        this.out = null;
    }

    private VanillaBench(JsonObject script, Path out) {
        this.script = script;
        this.out = out;
        for (var element : script.getAsJsonArray("scenes")) scenes.add(element.getAsJsonObject());
    }

    @Override public void onInitializeClient() {
        String scriptPath = System.getProperty("horizon.bench.script");
        String outPath = System.getProperty("horizon.bench.out");
        if (scriptPath == null || outPath == null) return;
        try {
            JsonObject json = JsonParser.parseString(Files.readString(Path.of(scriptPath))).getAsJsonObject();
            bench = new VanillaBench(json, Path.of(outPath));
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        bench.event("init");
    }

    /** Called around every client tick (Minecraft.tick). */
    public static void tick(boolean start) {
        if (bench == null) return;
        long now = System.nanoTime();
        if (start) {
            bench.tickStart = now;
        } else if (bench.phase == Phase.FLY && bench.tickStart != 0) {
            bench.ticks.add((now - bench.tickStart) / 1e6f);
        }
    }

    /** Called at the start of every frame (Minecraft.runTick). */
    public static void frame(Minecraft mc) {
        if (bench != null) bench.step(mc);
    }

    private void step(Minecraft mc) {
        long now = System.nanoTime();
        float frameMs = lastFrame == 0 ? 0 : (now - lastFrame) / 1e6f;
        lastFrame = now;
        double elapsed = (now - phaseStart) / 1e9;
        if (script.has("lod") && mc.player != null && mc.level != null && mc.gui.screen() == null
                && mc.gui.overlay() == null) {
            if (!mc.gui.hud.isHidden()) mc.gui.hud.toggle();
            if (!playable) {
                playable = true;
                event("playable");
                if (script.has("onJoin")) {
                    for (var line : script.getAsJsonArray("onJoin")) {
                        mc.player.connection.sendCommand(line.getAsString());
                    }
                    event("commands");
                }
            }
            if (phase == Phase.SETTLE || phase == Phase.LOAD) {
                JsonObject s = scenes.get(scene);
                if (!beganScene && mc.player.position().distanceToSqr(vec(s.getAsJsonArray("from"))) < 4.0) {
                    beganScene = true;
                    sceneStart = now;
                    event("position", named(s));
                }
                JsonArray captures = script.getAsJsonArray("captures");
                if (beganScene && capture < captures.size()
                        && (now - sceneStart) / 1e9 >= captures.get(capture).getAsDouble()) {
                    String file = "scene-" + scene + "-" + (capture++) + ".png";
                    JsonObject e = named(s);
                    e.addProperty("file", file);
                    e.addProperty("seconds", (now - sceneStart) / 1e9);
                    event("capture", e);
                    pendingCapture = file;
                }
            }
        }
        if (phase != Phase.TITLE && phase != Phase.DONE && elapsed > script.get("timeout").getAsDouble()
                && phase != Phase.FLY && phase != Phase.SETTLE) {
            JsonObject e = new JsonObject();
            e.addProperty("phase", phase.name());
            event("timeout", e);
            finish(mc);
            return;
        }
        switch (phase) {
            case TITLE -> {
                if (mc.gui.screen() instanceof TitleScreen && mc.gui.overlay() == null) {
                    event("title", renderer(mc));
                    if (script.has("server")) {
                        String address = script.get("server").getAsString();
                        enter(Phase.WORLD, now);
                        ConnectScreen.startConnecting(mc.gui.screen(), mc, ServerAddress.parseString(address),
                            new ServerData("Bench", address, ServerData.Type.OTHER), false, null);
                        return;
                    }
                    if (script.has("reopen") && script.get("reopen").getAsBoolean()) {
                        enter(Phase.WORLD, now);
                        mc.createWorldOpenFlows().openWorld(script.get("world").getAsString(), () -> finish(mc));
                        return;
                    }
                    LevelSettings settings = new LevelSettings(script.get("world").getAsString(), GameType.CREATIVE,
                        LevelSettings.DifficultySettings.DEFAULT, true, WorldDataConfiguration.DEFAULT);
                    WorldOptions options = new WorldOptions(script.get("seed").getAsLong(), true, false);
                    enter(Phase.WORLD, now);
                    mc.createWorldOpenFlows().createFreshLevel(script.get("world").getAsString(), settings, options,
                        WorldPresets::createNormalWorldDimensions, mc.gui.screen());
                }
            }
            case WORLD -> {
                if (ready(mc, null, now)) {
                    JsonObject e = new JsonObject();
                    e.addProperty("ready_epoch_ms", epochMs(lastChange));
                    e.addProperty("chunks", lastLoaded);
                    event("world", e);
                    mc.player.connection.sendCommand("weather clear");
                    if (script.has("lod")) {
                        mc.player.connection.sendCommand("gamerule minecraft:advance_time false");
                        mc.player.connection.sendCommand("gamerule minecraft:advance_weather false");
                    }
                    next(mc, now);
                }
            }
            case TELEPORT -> {
                JsonObject s = scenes.get(scene);
                Vec3 from = vec(s.getAsJsonArray("from"));
                float pitch = s.get("pitch").getAsFloat();
                LocalPlayer player = mc.player;
                player.connection.sendCommand("time set 6000");
                player.connection.sendCommand(String.format(java.util.Locale.ROOT, "tp @s %.3f %.3f %.3f %.3f %.3f",
                    from.x, from.y, from.z, yaw(s), pitch));
                event("teleport", named(s));
                enter(Phase.LOAD, now);
            }
            case LOAD -> {
                JsonObject s = scenes.get(scene);
                Vec3 from = vec(s.getAsJsonArray("from"));
                // Once the teleport has arrived, hold the player there, flying.
                if (mc.player != null && mc.player.position().distanceToSqr(from) < 1024.0) place(mc, s, 0);
                if (TRACE && now - lastTrace >= 50_000_000L && mc.level != null) {
                    // PERF_BENCH_TRACE: when the columns arrive, to compare with Horizon's trace.
                    lastTrace = now;
                    JsonObject e = named(s);
                    e.addProperty("ms", (now - phaseStart) / 1e6);
                    e.addProperty("chunks", mc.level.getChunkSource().getLoadedChunksCount());
                    e.addProperty("compiled", mc.levelRenderer.hasRenderedAllSections());
                    if (mc.player != null) e.addProperty("around", around(mc));
                    event("progress", e);
                }
                if (ready(mc, from, now)) {
                    JsonObject e = named(s);
                    e.addProperty("load_ms", (lastChange - phaseStart) / 1e6);
                    e.addProperty("chunks", lastLoaded);
                    event("loaded", e);
                    if (s.has("setup")) {
                        for (var line : s.getAsJsonArray("setup")) mc.player.connection.sendCommand(line.getAsString());
                    }
                    if (script.has("redstone")) {
                        machine = 0;
                        enter(Phase.REDSTONE, now);
                        return;
                    }
                    enter(Phase.SETTLE, now);
                }
            }
            case SETTLE -> {
                JsonObject s = scenes.get(scene);
                place(mc, s, 0);
                double settle = (s.has("settle") ? s : script).get("settle").getAsDouble();
                if (elapsed >= settle) {
                    if (script.has("captureSettled") && script.get("captureSettled").getAsBoolean()) {
                        pendingCapture = "settled-" + scene + ".png";
                        event("settled", named(s));
                    }
                    frames.clear();
                    ticks.clear();
                    event("fly", named(scenes.get(scene)));
                    enter(Phase.FLY, now);
                }
            }
            case FLY -> {
                frames.add(frameMs);
                double t = Math.min(1.0, elapsed / script.get("seconds").getAsDouble());
                place(mc, scenes.get(scene), t);
                if (t >= 1.0) {
                    JsonObject e = named(scenes.get(scene));
                    JsonArray times = new JsonArray();
                    frames.forEach(times::add);
                    e.add("frame_ms", times);
                    JsonArray tickTimes = new JsonArray();
                    ticks.forEach(tickTimes::add);
                    e.add("tick_ms", tickTimes);
                    JsonObject entities = new JsonObject();
                    entities.addProperty("all", mc.level.getEntityCount());
                    e.add("entities", entities);
                    e.addProperty("chunks", mc.level.getChunkSource().getLoadedChunksCount());
                    event("flown", e);
                    if (scenes.get(scene).has("cleanup")) {
                        for (var line : scenes.get(scene).getAsJsonArray("cleanup")) {
                            mc.player.connection.sendCommand(line.getAsString());
                        }
                    }
                    next(mc, now);
                }
            }
            case REDSTONE -> {
                if (diff != null && diff.stuck() != null) {
                    JsonObject e = new JsonObject();
                    e.addProperty("phase", "REDSTONE, " + diff.stuck());
                    event("timeout", e);
                    finish(mc);
                    return;
                }
                if (diff == null || !diff.clicking()) place(mc, scenes.get(scene), 0);
                var machines = script.getAsJsonArray("redstone");
                if (diff == null) {
                    diff = new RedstoneDiff(machines.get(machine).getAsJsonObject());
                    RedstoneDiff.begin(diff);
                }
                if (diff.drive(mc)) {
                    event("redstone", diff.result());
                    RedstoneDiff.end();
                    diff = null;
                    if (++machine >= machines.size()) finish(mc);
                }
            }
            case DONE -> { }
        }
    }

    /** Save depth before the hand clears it. Keep colour for the final
     * composite because a far renderer can draw after the 3D HUD hook. */
    public static void worldDrawn(Minecraft mc) {
        if (bench == null || bench.pendingCapture == null) return;
        if (bench.script.has("depth") && bench.script.get("depth").getAsBoolean()) {
            var target = mc.gameRenderer.mainRenderTarget();
            if (target.hasDepth()) {
                bench.pendingDepth = new float[target.width * target.height];
                readTarget(mc, null, bench.pendingDepth);
            }
        }
    }

    private static void readTarget(Minecraft mc, int[] pixels, float[] depth) {
        var target = mc.gameRenderer.mainRenderTarget();
        var texture = target.getColorTexture();
        if (!(texture instanceof com.mojang.renderpearl.backend.opengl.GlTexture gl))
            throw new IllegalStateException("Benchmark capture requires OpenGL: " + texture.getClass());
        int bound = org.lwjgl.opengl.GL11.glGetInteger(org.lwjgl.opengl.GL11.GL_TEXTURE_BINDING_2D);
        int pack = org.lwjgl.opengl.GL11.glGetInteger(org.lwjgl.opengl.GL21.GL_PIXEL_PACK_BUFFER_BINDING);
        org.lwjgl.opengl.GL15.glBindBuffer(org.lwjgl.opengl.GL21.GL_PIXEL_PACK_BUFFER, 0);
        int[] settings = {org.lwjgl.opengl.GL11.GL_PACK_ROW_LENGTH, org.lwjgl.opengl.GL11.GL_PACK_SKIP_ROWS,
            org.lwjgl.opengl.GL11.GL_PACK_SKIP_PIXELS, org.lwjgl.opengl.GL11.GL_PACK_ALIGNMENT};
        int[] previous = java.util.Arrays.stream(settings).map(org.lwjgl.opengl.GL11::glGetInteger).toArray();
        try {
            for (int setting : settings)
                org.lwjgl.opengl.GL11.glPixelStorei(setting, setting == org.lwjgl.opengl.GL11.GL_PACK_ALIGNMENT ? 4 : 0);
            if (pixels != null) {
                org.lwjgl.opengl.GL11.glBindTexture(org.lwjgl.opengl.GL11.GL_TEXTURE_2D, gl.glId());
                org.lwjgl.opengl.GL11.glGetTexImage(org.lwjgl.opengl.GL11.GL_TEXTURE_2D, 0, org.lwjgl.opengl.GL12.GL_BGRA,
                    org.lwjgl.opengl.GL12.GL_UNSIGNED_INT_8_8_8_8_REV, pixels);
            }
            if (depth != null) {
                var d = (com.mojang.renderpearl.backend.opengl.GlTexture) target.getDepthTexture();
                org.lwjgl.opengl.GL11.glBindTexture(org.lwjgl.opengl.GL11.GL_TEXTURE_2D, d.glId());
                org.lwjgl.opengl.GL11.glGetTexImage(org.lwjgl.opengl.GL11.GL_TEXTURE_2D, 0,
                    org.lwjgl.opengl.GL11.GL_DEPTH_COMPONENT, org.lwjgl.opengl.GL11.GL_FLOAT, depth);
            }
        } finally {
            for (int i = 0; i < settings.length; ++i)
                org.lwjgl.opengl.GL11.glPixelStorei(settings[i], previous[i]);
            org.lwjgl.opengl.GL15.glBindBuffer(org.lwjgl.opengl.GL21.GL_PIXEL_PACK_BUFFER, pack);
            org.lwjgl.opengl.GL11.glBindTexture(org.lwjgl.opengl.GL11.GL_TEXTURE_2D, bound);
        }
    }

    /** The hidden SDL backbuffer can be clipped. Read the composed render target. */
    public static void present(Minecraft mc) {
        if (bench == null || bench.pendingCapture == null) return;
        Path path = mc.gameDirectory.toPath().resolve("screenshots").resolve(bench.pendingCapture);
        bench.pendingCapture = null;
        if (bench.writing != null) bench.writing.join();
        var target = mc.gameRenderer.mainRenderTarget();
        int w = target.width, h = target.height;
        int[] pixels = new int[w * h];
        float[] depth = bench.pendingDepth;
        bench.pendingDepth = null;
        if (depth != null && depth.length != pixels.length)
            throw new IllegalStateException("Benchmark target resized during capture");
        var camera = mc.gameRenderer.mainCamera();
        JsonObject view = new JsonObject();
        view.addProperty("file", path.getFileName().toString());
        view.addProperty("x", camera.position().x);
        view.addProperty("y", camera.position().y);
        view.addProperty("z", camera.position().z);
        view.addProperty("yaw", camera.yRot());
        view.addProperty("pitch", camera.xRot());
        view.addProperty("fov", camera.getFov());
        view.addProperty("near", net.minecraft.client.Camera.PROJECTION_Z_NEAR);
        var matrix = camera.getViewRotationProjectionMatrix(new org.joml.Matrix4f());
        var transform = new JsonArray();
        for (float value : matrix.get(new float[16])) transform.add(value);
        view.add("viewProjection", transform);
        view.addProperty("depth", depth != null);
        bench.event("camera", view);
        readTarget(mc, pixels, null);
        bench.writing = java.util.concurrent.CompletableFuture.runAsync(() -> {
            try (var image = new com.mojang.blaze3d.platform.NativeImage(w, h, false)) {
                for (int y = 0; y < h; ++y)
                    for (int x = 0; x < w; ++x)
                        image.setPixel(x, h - y - 1, pixels[y * w + x] | 0xff000000);
                Files.createDirectories(path.getParent());
                image.writeToFile(path);
                if (depth != null) {
                    try (var out = new java.util.zip.DeflaterOutputStream(Files.newOutputStream(
                            path.resolveSibling(path.getFileName() + ".depth.z")), new java.util.zip.Deflater(1))) {
                        var row = java.nio.ByteBuffer.allocate(w * Float.BYTES).order(java.nio.ByteOrder.LITTLE_ENDIAN);
                        for (int y = h - 1; y >= 0; --y) {
                            row.asFloatBuffer().put(depth, y * w, w);
                            out.write(row.array());
                        }
                    }
                }
            } catch (IOException e) {
                throw new UncheckedIOException(e);
            }
        });
    }

    private void next(Minecraft mc, long now) {
        scene++;
        capture = 0;
        beganScene = false;
        if (scene >= scenes.size()) {
            finish(mc);
        } else {
            enter(Phase.TELEPORT, now);
        }
    }

    private void finish(Minecraft mc) {
        if (writing != null) writing.join();
        phase = Phase.DONE;
        event("done");
        mc.stop();
    }

    private void enter(Phase next, long now) {
        phase = next;
        phaseStart = now;
        lastLoaded = -1;
        lastChange = now;
    }

    /**
     * The player has spawned (near {@code at}, when given), no screen is open,
     * every chunk around is there, no section waits to be compiled, and the
     * client's loaded chunk count has not changed for a second; lastChange is
     * when that state was reached.
     */
    private boolean ready(Minecraft mc, Vec3 at, long now) {
        if (now - readyCheck < 10_000_000L) return false;
        readyCheck = now;
        if (mc.level == null || mc.player == null || mc.gui.screen() != null || mc.gui.overlay() != null
                || (at != null && mc.player.position().distanceToSqr(at) > 4.0)) {
            lastChange = now;
            lastLoaded = -1;
            return false;
        }
        int loaded = mc.level.getChunkSource().getLoadedChunksCount();
        if (loaded != lastLoaded || !mc.levelRenderer.hasRenderedAllSections() || !chunksAround(mc)) {
            lastLoaded = loaded;
            lastChange = now;
            return false;
        }
        return now - lastChange >= 1_000_000_000L;
    }

    /**
     * Every chunk within the render distance minus one of the player is on the
     * client (the server sends a little more; the last ring arrives with it).
     */
    private static boolean chunksAround(Minecraft mc) {
        int r = Math.max(1, mc.options.getEffectiveRenderDistance() - 1);
        var center = mc.player.chunkPosition();
        var chunks = mc.level.getChunkSource();
        for (int dx = -r; dx <= r; dx++) {
            for (int dz = -r; dz <= r; dz++) {
                if (dx * dx + dz * dz <= r * r && !chunks.hasChunk(center.x() + dx, center.z() + dz)) return false;
            }
        }
        return true;
    }

    /** The chunks chunksAround waits for that are on the client, and how many it waits for. */
    private static String around(Minecraft mc) {
        int r = Math.max(1, mc.options.getEffectiveRenderDistance() - 1), have = 0, all = 0;
        var center = mc.player.chunkPosition();
        var chunks = mc.level.getChunkSource();
        for (int dx = -r; dx <= r; dx++) {
            for (int dz = -r; dz <= r; dz++) {
                if (dx * dx + dz * dz > r * r) continue;
                all++;
                if (chunks.hasChunk(center.x() + dx, center.z() + dz)) have++;
            }
        }
        return have + "/" + all;
    }

    /** Puts the player on the scene's line at fraction t, facing along it, as Horizon's flight. */
    private static void place(Minecraft mc, JsonObject s, double t) {
        LocalPlayer player = mc.player;
        if (player == null) return;
        Vec3 a = vec(s.getAsJsonArray("from")), b = vec(s.getAsJsonArray("to"));
        Vec3 at = a.add(b.subtract(a).scale(t));
        player.setPos(at.x, at.y, at.z);
        player.setYRot(yaw(s));
        player.setXRot(s.get("pitch").getAsFloat());
        player.setOldPosAndRot();
        player.setDeltaMovement(Vec3.ZERO);
        player.fallDistance = 0;
        if (!player.getAbilities().flying) {
            player.getAbilities().flying = true;
            player.onUpdateAbilities();
        }
    }

    /** Minecraft yaw facing from "from" to "to": 0 faces +Z, 90 faces -X. */
    private static float yaw(JsonObject s) {
        Vec3 a = vec(s.getAsJsonArray("from")), b = vec(s.getAsJsonArray("to"));
        return s.has("yaw") ? s.get("yaw").getAsFloat() :
            (float) Math.toDegrees(Math.atan2(-(b.x - a.x), b.z - a.z));
    }

    private static Vec3 vec(JsonArray a) {
        return new Vec3(a.get(0).getAsDouble(), a.get(1).getAsDouble(), a.get(2).getAsDouble());
    }

    private static JsonObject named(JsonObject s) {
        JsonObject e = new JsonObject();
        e.addProperty("scene", s.get("name").getAsString());
        return e;
    }

    private static JsonObject renderer(Minecraft mc) {
        JsonObject e = new JsonObject();
        var info = RenderSystem.getDevice().getDeviceInfo();
        e.addProperty("gpu", info.name());
        e.addProperty("vendor", info.vendorName());
        e.addProperty("backend", info.backendName());
        e.addProperty("driver", info.driverInfo());
        JsonArray size = new JsonArray();
        size.add(mc.getWindow().getWidth());
        size.add(mc.getWindow().getHeight());
        e.add("size", size);
        e.addProperty("render_distance", mc.options.renderDistance().get());
        e.addProperty("simulation_distance", mc.options.simulationDistance().get());
        return e;
    }

    private static long epochMs(long nanos) {
        return System.currentTimeMillis() - (System.nanoTime() - nanos) / 1_000_000L;
    }

    private void event(String name) {
        event(name, new JsonObject());
    }

    private void event(String name, JsonObject e) {
        e.addProperty("event", name);
        e.addProperty("epoch_ms", System.currentTimeMillis());
        try {
            Files.writeString(out, e + "\n", StandardCharsets.UTF_8, StandardOpenOption.CREATE, StandardOpenOption.APPEND);
        } catch (IOException error) {
            throw new UncheckedIOException(error);
        }
    }
}
