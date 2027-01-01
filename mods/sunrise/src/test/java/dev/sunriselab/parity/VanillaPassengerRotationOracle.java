package dev.sunriselab.parity;

import com.google.gson.*;
import com.mojang.authlib.GameProfile;
import io.netty.buffer.Unpooled;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.Predicate;
import net.minecraft.client.GameNarrator;
import net.minecraft.client.KeyMapping;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.Hud;
import net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.multiplayer.ClientPacketListener;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.core.BlockPos;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.PacketProcessor;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.game.ClientboundSetPassengersPacket;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.animal.equine.Horse;
import net.minecraft.world.entity.monster.zombie.Zombie;
import net.minecraft.world.entity.vehicle.boat.Boat;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;

/** ClientPacketListener.handleSetEntityPassengersPacket run unchanged on real entities; prints each step's rotations as float bits. */
public final class VanillaPassengerRotationOracle {
    static final Map<Integer, Entity> ENTITIES = new HashMap<>();
    static final List<String> RIDERS = List.of("player", "zombie", "horse", "boat");

    static Field field(Class<?> type, String name) throws Exception {
        for (Class<?> c = type; ; c = c.getSuperclass()) {
            try {
                Field f = c.getDeclaredField(name);
                f.setAccessible(true);
                return f;
            } catch (NoSuchFieldException e) {
                if (c == Object.class) throw e;
            }
        }
    }

    static <T> T make(Class<T> type) throws Exception {
        return type.cast(VanillaVehicleContainerOracle.allocate.invoke(VanillaVehicleContainerOracle.unsafe, type));
    }

    static final class Lvl extends ClientLevel {
        int next;
        Lvl() { super(null, null, null, null, 0, 0, null, false, 0L, 0); }
        @Override public boolean isClientSide() { return true; }
        @Override public int getNextEntityId() { return next++; }
        @Override public Entity getEntity(int id) { return ENTITIES.get(id); }
        @Override public RegistryAccess registryAccess() { return ParityData.access; }
        @Override public BlockState getBlockState(BlockPos pos) { return Blocks.AIR.defaultBlockState(); }
        @Override public List<Entity> getEntities(Entity source, AABB bounds, Predicate<? super Entity> filter) {
            return List.of();
        }
    }
    static final class SameThread extends PacketProcessor {
        SameThread() { super(null); }
        @Override public boolean isSameThread() { return true; }
    }
    static final class Narrator extends GameNarrator {
        Narrator() { super(null); }
        @Override public void saySystemNow(Component message) {}
    }
    static final class Me extends LocalPlayer {
        Me(Minecraft game, ClientLevel level, ClientPacketListener connection) { super(game, level, connection, null, null, null, false, null, null); }
    }
    static final class Shift extends KeyMapping {
        Shift() { super("key.sneak", 225, KeyMapping.Category.MOVEMENT); }
        @Override public Component getTranslatedKeyMessage() { return Component.literal("Shift"); }
    }

    static String hex(float f) {
        return String.format("%08x", Float.floatToRawIntBits(f));
    }

    static void pose(Entity e, JsonArray p) throws Exception {
        field(Entity.class, "yRot").setFloat(e, p.get(0).getAsFloat());
        field(Entity.class, "xRot").setFloat(e, p.get(1).getAsFloat());
        e.yRotO = p.get(2).getAsFloat();
        e.xRotO = p.get(3).getAsFloat();
        if (e instanceof LivingEntity living) {
            living.yHeadRot = p.get(4).getAsFloat();
            living.yHeadRotO = p.get(5).getAsFloat();
        }
    }

    static JsonObject snapshot(Map<String, Entity> named) {
        JsonObject out = new JsonObject();
        for (String name : RIDERS) {
            Entity e = named.get(name);
            JsonObject v = new JsonObject();
            v.addProperty("yRot", hex(e.getYRot()));
            v.addProperty("yRotO", hex(e.yRotO));
            if (!name.equals("boat")) {
                v.addProperty("xRot", hex(e.getXRot()));
                v.addProperty("xRotO", hex(e.xRotO));
                v.addProperty("yHeadRot", hex(e.getYHeadRot()));
                if (name.equals("player")) {
                    v.addProperty("modelPitch", hex(e.getXRot()));
                    v.addProperty("modelPitchO", hex(e.xRotO));
                } else {
                    v.addProperty("yHeadRotO", hex(((LivingEntity) e).yHeadRotO));
                }
            }
            out.add(name, v);
        }
        return out;
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        VanillaVehicleContainerOracle.reflect();
        JsonArray out = new JsonArray();
        for (JsonElement element : JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonArray()) {
            JsonObject c = element.getAsJsonObject();
            Lvl level = make(Lvl.class);
            field(Level.class, "registryAccess").set(level, ParityData.access);
            ENTITIES.clear();
            Map<String, Entity> named = new HashMap<>();
            Minecraft game = make(Minecraft.class);
            field(Minecraft.class, "packetProcessor").set(game, make(SameThread.class));
            field(Minecraft.class, "narrator").set(game, make(Narrator.class));
            ClientPacketListener listener = make(ClientPacketListener.class);
            field(ClientPacketListener.class, "localGameProfile").set(listener, new GameProfile(new UUID(0, 1), "Rider"));
            LocalPlayer player = new Me(game, level, listener);
            Zombie zombie = new Zombie(EntityTypes.ZOMBIE, level);
            Horse horse = new Horse(EntityTypes.HORSE, level);
            Boat boat = new Boat(EntityTypes.OAK_BOAT, level, () -> Items.OAK_BOAT);
            named.put("player", player);
            named.put("zombie", zombie);
            named.put("horse", horse);
            named.put("boat", boat);
            int id = 1;
            for (String name : RIDERS) {
                Entity e = named.get(name);
                field(Entity.class, "level").set(e, level);
                e.setId(id);
                ENTITIES.put(id++, e);
            }
            Gui gui = make(Gui.class);
            field(Gui.class, "hud").set(gui, make(Hud.class));
            Options options = make(Options.class);
            field(Options.class, "keyShift").set(options, make(Shift.class));
            field(Minecraft.class, "gui").set(game, gui);
            field(Minecraft.class, "options").set(game, options);
            field(Minecraft.class, "player").set(game, player);
            field(ClientCommonPacketListenerImpl.class, "minecraft").set(listener, game);
            field(ClientPacketListener.class, "level").set(listener, level);

            JsonObject poses = c.getAsJsonObject("pose");
            for (String name : RIDERS) pose(named.get(name), poses.getAsJsonArray(name));
            JsonArray steps = new JsonArray();
            for (JsonElement s : c.getAsJsonArray("steps")) {
                JsonObject step = s.getAsJsonObject();
                if (step.has("turn")) {
                    pose(named.get(step.get("turn").getAsString()), step.getAsJsonArray("pose"));
                } else {
                    Entity vehicle = named.get(step.get("vehicle").getAsString());
                    JsonArray list = step.getAsJsonArray("passengers");
                    int[] ids = new int[list.size()];
                    for (int i = 0; i < ids.length; i++) ids[i] = named.get(list.get(i).getAsString()).getId();
                    FriendlyByteBuf buf = new FriendlyByteBuf(Unpooled.buffer());
                    buf.writeVarInt(vehicle.getId());
                    buf.writeVarIntArray(ids);
                    listener.handleSetEntityPassengersPacket(ClientboundSetPassengersPacket.STREAM_CODEC.decode(buf));
                }
                steps.add(snapshot(named));
            }
            JsonObject row = new JsonObject();
            row.addProperty("name", c.get("name").getAsString());
            row.add("steps", steps);
            out.add(row);
        }
        Files.writeString(Path.of(args[1]), out.toString());
    }
}
