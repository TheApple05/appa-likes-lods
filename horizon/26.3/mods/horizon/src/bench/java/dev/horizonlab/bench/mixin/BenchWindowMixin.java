package dev.horizonlab.bench.mixin;

import com.mojang.blaze3d.platform.Window;
import org.lwjgl.sdl.SDLVideo;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.ModifyArg;

/** Keep automated comparisons off the user's desktop while using a real graphics context. */
@Mixin(Window.class)
public abstract class BenchWindowMixin {
    @ModifyArg(method = "createWindow", at = @At(value = "INVOKE",
        target = "Lcom/mojang/renderpearl/api/device/GpuBackend;createWindow(Ljava/lang/String;IIJ)J"), index = 3)
    private long benchWindowFlags(long flags) {
        return Boolean.getBoolean("horizon.bench.hidden")
            ? flags | SDLVideo.SDL_WINDOW_HIDDEN | SDLVideo.SDL_WINDOW_NOT_FOCUSABLE : flags;
    }
}
