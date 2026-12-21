package dev.horizonlab.bench.mixin;

import dev.horizonlab.bench.VanillaBench;
import net.minecraft.client.Minecraft;
import net.minecraft.client.renderer.GameRenderer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(GameRenderer.class)
public abstract class WorldCaptureMixin {
    // The 3D HUD clears the main depth buffer, even with no visible GUI.
    @Inject(method = "render3dHud", at = @At("HEAD"))
    private void horizonBenchWorld(CallbackInfo callback) {
        VanillaBench.worldDrawn(Minecraft.getInstance());
    }
}
