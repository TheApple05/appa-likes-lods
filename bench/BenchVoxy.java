package dev.horizonlab.bench;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import me.cortex.voxy.client.core.AbstractRenderPipeline;
import me.cortex.voxy.client.core.rendering.Viewport;
import org.joml.Matrix4fc;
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


/** Read public viewport matrices and the native depth before the game's finite projection clips it. */
public final class BenchVoxy {
    private record Sample(String file, int width, int height, JsonObject state, float[] depth) {}
    private static Sample frame;

    private static JsonArray array(Matrix4fc m) {
        JsonArray values = new JsonArray();
        for(float v : m.get(new float[16])) values.add(v);
        return values;
    }

    public static void sample(AbstractRenderPipeline pipeline, Viewport<?> view) {
        String file = VanillaBench.requestedDepth();
        if (file == null && !BenchSparse.active()) return;
        var texture = pipeline.fb.getDepthTex();
        if (texture == null || !glIsTexture(texture.id)) return;
        if (BenchSparse.active() && pipeline.getClass().getSimpleName().equals("NormalRenderPipeline"))
            BenchSparse.secondary(texture.id,view.MVP.get(new float[16]),false);
        if (file == null) return;
        int old = glGetInteger(GL_TEXTURE_BINDING_2D);
        int pack = glGetInteger(GL_PIXEL_PACK_BUFFER_BINDING);
        int[] state = { GL_PACK_ROW_LENGTH, GL_PACK_SKIP_ROWS, GL_PACK_SKIP_PIXELS, GL_PACK_ALIGNMENT };
        int[] saved = new int[state.length];
        for (int i = 0; i < state.length; i++) saved[i] = glGetInteger(state[i]);
        try {
            glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
            for (int i = 0; i < state.length; i++) glPixelStorei(state[i], i == 3 ? 4 : 0);
            glBindTexture(GL_TEXTURE_2D, texture.id);
            int w = glGetTexLevelParameteri(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH);
            int h = glGetTexLevelParameteri(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT);
            if (w != 2560 || h != 1440) {
                System.out.println("BENCH_VOXY unexpected size " + w + "x" + h);
                return;
            }
            float[] depth = new float[w * h];
            glGetTexImage(GL_TEXTURE_2D, 0, GL_DEPTH_COMPONENT, GL_FLOAT, depth);
            JsonObject meta = new JsonObject();
            meta.addProperty("file", file);

            meta.addProperty("pass", pipeline.getClass().getSimpleName());
            meta.addProperty("x", view.cameraX);
            meta.addProperty("y", view.cameraY);
            meta.addProperty("z", view.cameraZ);
            meta.addProperty("frame", view.frameId);
            meta.addProperty("near", view.nearPlane);
            meta.addProperty("far", Float.toString(view.farPlane));
            meta.addProperty("clipMode", glGetInteger(org.lwjgl.opengl.GL45.GL_CLIP_DEPTH_MODE));
            meta.add("projection",array(view.projection));
            meta.add("vanillaProjection",array(view.vanillaProjection));
            meta.add("view",array(view.modelView));
            meta.add("mvp",array(view.MVP));
            frame=new Sample(file,w,h,meta,depth);
            System.out.println("BENCH_VOXY captured "+file+" "+view.frameId);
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
            System.out.println("BENCH_VOXY missing " + dest.getFileName());
            return () -> {};
        }
        return () -> {
            Path out = dest.resolveSibling(s.file + ".voxy.z");
            Deflater deflater = new Deflater(1);
            try (var stream = new DeflaterOutputStream(Files.newOutputStream(out), deflater)) {
                var row = ByteBuffer.allocate(s.width * 4).order(ByteOrder.LITTLE_ENDIAN);
                for (int y = s.height - 1; y >= 0; y--) {
                    row.asFloatBuffer().put(s.depth, y * s.width, s.width);
                    stream.write(row.array());
                }
                Files.writeString(out.resolveSibling(s.file + ".voxy.json"), s.state.toString());
            } catch (IOException e) {
                throw new java.io.UncheckedIOException(e);
            } finally {
                deflater.end();
            }
        };
    }
}
