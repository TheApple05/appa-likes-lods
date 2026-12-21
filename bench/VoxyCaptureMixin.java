package dev.horizonlab.bench.mixin;

import dev.horizonlab.bench.BenchVoxy;
import me.cortex.voxy.client.core.AbstractRenderPipeline;
import me.cortex.voxy.client.core.rendering.Viewport;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/** Read-only benchmark tap. Leave all renderer options and draw calls alone. */
@Mixin(value = AbstractRenderPipeline.class, remap = false)
abstract class VoxyCaptureMixin {
    @Inject(method="runPipeline", at=@At("RETURN"), remap=false, require=1)
    private void onDraw(Viewport<?> view, int a, int b, int c, int d, CallbackInfo ci) {
        BenchVoxy.sample((AbstractRenderPipeline)(Object)this, view);
    }
}
