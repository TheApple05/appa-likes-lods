package dev.horizonlab.bench;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.seibel.distanthorizons.api.DhApi;
import com.seibel.distanthorizons.api.methods.events.DhApiEventRegister;
import com.seibel.distanthorizons.api.methods.events.abstractEvents.DhApiBeforeRenderCleanupEvent;
import com.seibel.distanthorizons.api.methods.events.sharedParameterObjects.DhApiEventParam;
import com.seibel.distanthorizons.api.methods.events.sharedParameterObjects.DhApiRenderParam;
import com.seibel.distanthorizons.api.objects.math.DhApiMat4f;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.zip.Deflater;
import java.util.zip.DeflaterOutputStream;
import static org.lwjgl.opengl.GL11.*;
import static org.lwjgl.opengl.GL15.glBindBuffer;
import static org.lwjgl.opengl.GL21.*;

/** Read-only observer for the local DH comparison. Loaded only for diagnostic captures. */
public final class BenchDh extends DhApiBeforeRenderCleanupEvent {
    private static BenchDh hook;
    private static Sample frame;

    private record Sample(String file, int width, int height, JsonObject state, float[] depth) {}
    public static void register() {
        hook = new BenchDh();
        var result = DhApiEventRegister.on(DhApiBeforeRenderCleanupEvent.class, hook);
        System.out.println("BENCH_DH registration " + result.success + " " + result.message);
    }

    private static JsonArray array(DhApiMat4f matrix) {
        var values = new JsonArray();
        for (float value : matrix.getValuesAsArray()) values.add(value);
        return values;
    }

    @Override public void beforeCleanup(DhApiEventParam<DhApiRenderParam> param) {
        String file = VanillaBench.requestedDepth();
        if (file == null && !BenchSparse.active()) return;
        var proxy = DhApi.Delayed.renderProxy;
        var p = param.value;
        var result = proxy.getDhDepthTextureBlazeWrapper();
        Object nativeTexture = result.success && result.payload != null ? result.payload.getWrappedMcObject() : null;
        if (nativeTexture instanceof Object[] objects && objects.length > 0)
            nativeTexture = objects[0];
        if (!(nativeTexture instanceof com.mojang.renderpearl.backend.opengl.GlTexture texture)
                || !glIsTexture(texture.glId())) {
            System.out.println("BENCH_DH no depth " + file + " " + result.message + " " + nativeTexture);
            return;
        }
        if (BenchSparse.active() && p.renderPass.name().equals("OPAQUE_AND_TRANSPARENT")
                && proxy.getDepthRange().name().equals("ZERO_TO_POS_ONE")
                && proxy.getDepthDirection().name().equals("REVERSE_Z"))
            BenchSparse.secondary(texture.glId(),p.dhMvmProjMatrix.getValuesAsArray(),true);
        if (file == null) return;
        int old = glGetInteger(GL_TEXTURE_BINDING_2D);
        int pack = glGetInteger(GL_PIXEL_PACK_BUFFER_BINDING);
        int[] state = { GL_PACK_ROW_LENGTH, GL_PACK_SKIP_ROWS, GL_PACK_SKIP_PIXELS, GL_PACK_ALIGNMENT };
        int[] saved = new int[state.length];
        for (int i = 0; i < state.length; i++) saved[i] = glGetInteger(state[i]);
        try {
            glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
            for (int i = 0; i < state.length; i++) glPixelStorei(state[i], i == 3 ? 4 : 0);
            glBindTexture(GL_TEXTURE_2D, texture.glId());
            int w = glGetTexLevelParameteri(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH);
            int h = glGetTexLevelParameteri(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT);
            if (w != 2560 || h != 1440) {
                System.out.println("BENCH_DH unexpected size " + w + "x" + h);
                return;
            }
            float[] depth = new float[w * h];
            glGetTexImage(GL_TEXTURE_2D, 0, GL_DEPTH_COMPONENT, GL_FLOAT, depth);
            JsonObject meta = new JsonObject();
            meta.addProperty("file", file);
            meta.addProperty("pass", p.renderPass.name());
            meta.addProperty("range", proxy.getDepthRange().name());
            meta.addProperty("direction", proxy.getDepthDirection().name());
            meta.addProperty("near", p.nearClipPlane);
            meta.addProperty("far", p.farClipPlane);
            meta.addProperty("yOffset", p.worldYOffset);
            meta.add("projection", array(p.dhProjectionMatrix));
            meta.add("view", array(p.dhModelViewMatrix));
            meta.add("world", array(p.dhMvmProjMatrix));
            meta.add("mcProjection", array(p.mcProjectionMatrix));
            meta.add("mcView", array(p.mcModelViewMatrix));
            frame = new Sample(file, w, h, meta, depth);
            System.out.println("BENCH_DH depth " + file + " " + p.renderPass);
        } finally {
            glBindTexture(GL_TEXTURE_2D, old);
            for (int i = 0; i < state.length; i++) glPixelStorei(state[i], saved[i]);
            glBindBuffer(GL_PIXEL_PACK_BUFFER, pack);
        }
    }

    public static Runnable take(Path dest) {
        var s = frame;
        frame = null;
        if (s == null || !s.file.equals(dest.getFileName().toString())) {
            System.out.println("BENCH_DH missing " + dest.getFileName());
            return () -> {};
        }
        return () -> {
            Path out = dest.resolveSibling(s.file + ".dh.z");
            Deflater deflater = new Deflater(1);
            try (var stream = new DeflaterOutputStream(Files.newOutputStream(out), deflater)) {
                var row = ByteBuffer.allocate(s.width * 4).order(ByteOrder.LITTLE_ENDIAN);
                for (int y = s.height - 1; y >= 0; y--) {
                    row.asFloatBuffer().put(s.depth, y * s.width, s.width);
                    stream.write(row.array());
                }
                Files.writeString(out.resolveSibling(s.file + ".dh.json"), s.state.toString());
            } catch (IOException e) {
                throw new java.io.UncheckedIOException(e);
            } finally {
                deflater.end();
            }
        };
    }
}
