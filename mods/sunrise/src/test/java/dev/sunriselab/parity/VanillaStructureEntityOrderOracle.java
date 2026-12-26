package dev.sunriselab.parity;

import com.google.gson.Gson;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Vec3i;
import net.minecraft.gametest.framework.GameTestServer;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.resources.Identifier;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.StructureBlockEntity;
import net.minecraft.world.level.entity.PersistentEntitySectionManager;
import net.minecraft.world.level.entity.Visibility;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructurePlaceSettings;
import net.minecraft.world.level.storage.LevelStorageSource;
import net.minecraft.world.phys.AABB;

public class VanillaStructureEntityOrderOracle {
    private static ArmorStand stand(ServerLevel level, String label, double x, double y, double z) {
        var stand = EntityTypes.ARMOR_STAND.create(level, EntitySpawnReason.COMMAND);
        stand.setPos(x, y, z);
        stand.addTag(label);
        if (!level.addFreshEntity(stand)) throw new AssertionError(label);
        return stand;
    }

    private static Map<String, List<String>> scene(ServerLevel level) throws Exception {
        var field = ServerLevel.class.getDeclaredField("entityManager");
        field.setAccessible(true);
        var manager = (PersistentEntitySectionManager<?>) field.get(level);
        var columns = new ArrayList<ChunkPos>();
        for (int start : new int[]{-1, 3}) {
            for (int x = start; x <= start + 1; x++) {
                for (int z = start; z <= start + 1; z++) {
                    level.getChunk(x, z);
                    columns.add(new ChunkPos(x, z));
                }
            }
        }
        for (var column : columns) manager.updateChunkStatus(column, Visibility.TRACKED);

        var reentered = stand(level, "reentered", -12.5, 2, -12.5);
        stand(level, "resident", -8.5, 2, -12.5);
        stand(level, "low", -12.5, -2, -12.5);
        stand(level, "positive_z", -12.5, 2, 4.5);
        stand(level, "positive_x", 4.5, 2, -12.5);
        reentered.setPos(-12.5, 2, 4.5);
        reentered.setPos(-12.5, 2, -12.5);

        var source = new BlockPos(-16, -4, -16);
        var size = new Vec3i(32, 8, 32);
        var name = Identifier.parse("test:section_order");
        if (!StructureBlockEntity.saveStructure(level, name, source, size, false, "", false, List.of(Blocks.AIR))) {
            throw new AssertionError("structure capture failed");
        }
        var template = level.getStructureTemplateManager().get(name).orElseThrow();
        var captured = template.save(new CompoundTag()).getList("entities").orElseThrow()
            .compoundStream()
            .map(row -> row.getCompound("nbt").orElseThrow().getList("Tags").orElseThrow().getString(0).orElseThrow())
            .toList();

        var at = new BlockPos(48, -4, 48);
        if (!template.placeInWorld(level, at, at, new StructurePlaceSettings().setKnownShape(true),
            RandomSource.create(0), Block.UPDATE_CLIENTS)) {
            throw new AssertionError("structure placement failed");
        }
        var placed = level.getEntitiesOfClass(ArmorStand.class, new AABB(48, -4, 48, 80, 4, 80), e -> true)
            .stream().sorted(Comparator.comparingInt(Entity::getId))
            .map(entity -> entity.entityTags().iterator().next()).toList();
        return Map.of("captured", captured, "placed", placed);
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        try (var access = LevelStorageSource.createDefault(Path.of(args[0])).createAccess("structure-order-oracle")) {
            var server = GameTestServer.create(Thread.currentThread(), access,
                ServerPacksSource.createPackRepository(access), Optional.empty(), false, 0);
            var init = GameTestServer.class.getDeclaredMethod("initServer");
            init.setAccessible(true);
            init.invoke(server);
            Files.writeString(Path.of(args[1]), new Gson().toJson(scene(server.overworld())));
        }
        System.exit(0);
    }
}
