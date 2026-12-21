package dev.horizonlab.bench.mixin;

import dev.horizonlab.bench.VanillaBench;

import net.minecraft.client.Minecraft;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(Minecraft.class)
public abstract class FrameHookMixin {
    @Inject(method = "runTick", at = @At("HEAD"))
    private void horizonBenchFrame(boolean advanceGameTime, CallbackInfo callback) {
        VanillaBench.frame((Minecraft) (Object) this);
    }

    @Inject(method = "renderFrame", at = @At(value = "INVOKE",
        target = "Lcom/mojang/renderpearl/api/device/GpuSurface;present()V"))
    private void horizonBenchPresent(boolean advanceGameTime, CallbackInfo callback) {
        VanillaBench.present((Minecraft) (Object) this);
    }
}
