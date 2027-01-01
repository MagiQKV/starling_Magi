package dev.sunriselab.parity;

import com.mojang.blaze3d.vertex.PoseStack;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import net.minecraft.client.model.geom.ModelPart;
import org.joml.Vector3f;

/**
 * The normal a polygon gets from `ModelPart.compile` (#6414): a fresh `PoseStack`, an optional
 * root `PoseStack.scale`, then each part's `ModelPart.translateAndRotate`, and finally
 * `PoseStack.Pose.transformNormal` of the polygon's normal. Prints the result's raw float bits.
 *
 * <p>Input, one case a line: `root(3 floats or -) ; part(6 floats: xRot yRot zRot xScale yScale
 * zScale) ; ... | normal(3 floats)`.
 */
public final class VanillaModelPartNormalOracle {
    public static void main(String[] args) throws Exception {
        StringBuilder out = new StringBuilder();
        int index = 0;
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            String[] halves = line.split("\\|");
            String[] stack = halves[0].split(";");
            PoseStack poseStack = new PoseStack();
            String root = stack[0].trim();
            if (!root.equals("-")) {
                float[] s = floats(root);
                poseStack.scale(s[0], s[1], s[2]);
            }
            for (int i = 1; i < stack.length; i++) {
                float[] p = floats(stack[i].trim());
                ModelPart part = new ModelPart(List.of(), Map.of());
                part.xRot = p[0];
                part.yRot = p[1];
                part.zRot = p[2];
                part.xScale = p[3];
                part.yScale = p[4];
                part.zScale = p[5];
                part.translateAndRotate(poseStack);
            }
            float[] n = floats(halves[1].trim());
            Vector3f v = poseStack.last().transformNormal(n[0], n[1], n[2], new Vector3f());
            out.append(index++)
                .append(' ').append(Integer.toHexString(Float.floatToRawIntBits(v.x)))
                .append(' ').append(Integer.toHexString(Float.floatToRawIntBits(v.y)))
                .append(' ').append(Integer.toHexString(Float.floatToRawIntBits(v.z)))
                .append('\n');
        }
        Files.writeString(Path.of(args[1]), out);
    }

    private static float[] floats(String text) {
        String[] parts = text.trim().split("\\s+");
        float[] values = new float[parts.length];
        for (int i = 0; i < parts.length; i++) {
            values[i] = Float.parseFloat(parts[i]);
        }
        return values;
    }
}
