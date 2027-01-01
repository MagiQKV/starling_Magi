#!/usr/bin/env python3
import argparse
import hashlib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CLIENT = ROOT / ".local/minecraft/26.3/sources/client/net/minecraft"
DEFAULT_SERVER = ROOT / ".local/minecraft/26.3/sources/server/net/minecraft"
DEFAULT_OUT = ROOT / "crates/sunrise-sim/src/store/classes_generated.rs"
VANILLA_TYPES_RS = ROOT / "crates/sunrise-mod-vocab/src/entity/vanilla_types.rs"

MAX_ALLOWED_INDEX = 71

# Maps every 26.3 EntityDataSerializers constant to (Rust type, EqRule, imported synced::types names).
SERIALIZER_SPEC = {
    "BYTE": ("i8", "Equals", ()),
    "INT": ("i32", "Equals", ()),
    "LONG": ("i64", "Equals", ()),
    "FLOAT": ("f32", "Equals", ()),
    "STRING": ("String", "Equals", ()),
    "COMPONENT": ("SlotComponent", "Equals", ("SlotComponent",)),
    "OPTIONAL_COMPONENT": ("Option<SlotComponent>", "Equals", ("SlotComponent",)),
    "ITEM_STACK": ("SlotItemStack", "Identity", ("SlotItemStack",)),
    "BOOLEAN": ("bool", "Equals", ()),
    "ROTATIONS": ("[f32; 3]", "Equals", ()),
    "BLOCK_POS": ("[i32; 3]", "Equals", ()),
    "OPTIONAL_BLOCK_POS": ("Option<[i32; 3]>", "Equals", ()),
    "DIRECTION": ("SlotDirection", "Equals", ("SlotDirection",)),
    "OPTIONAL_LIVING_ENTITY_REFERENCE": ("Option<u128>", "Equals", ()),
    "BLOCK_STATE": ("SlotBlockState", "Equals", ("SlotBlockState",)),
    "OPTIONAL_BLOCK_STATE": ("Option<SlotBlockState>", "Equals", ("SlotBlockState",)),
    "PARTICLE": ("SlotParticle", "Identity", ("SlotParticle",)),
    "PARTICLES": ("SlotParticles", "Identity", ("SlotParticles",)),
    "VILLAGER_DATA": ("SlotVillagerData", "Equals", ("SlotVillagerData",)),
    "OPTIONAL_UNSIGNED_INT": ("Option<u32>", "Equals", ()),
    "POSE": ("SlotPose", "Equals", ("SlotPose",)),
    "CAT_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "CAT_SOUND_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "COW_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "COW_SOUND_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "WOLF_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "WOLF_SOUND_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "FROG_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "PIG_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "PIG_SOUND_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "CHICKEN_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "CHICKEN_SOUND_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "ZOMBIE_NAUTILUS_VARIANT": ("SlotVariantId", "Equals", ("SlotVariantId",)),
    "OPTIONAL_GLOBAL_POS": ("Option<SlotGlobalPos>", "Equals", ("SlotGlobalPos",)),
    "PAINTING_VARIANT": ("SlotPaintingVariant", "Equals", ("SlotPaintingVariant",)),
    "SNIFFER_STATE": ("SlotSnifferState", "Equals", ("SlotSnifferState",)),
    "ARMADILLO_STATE": ("SlotArmadilloState", "Equals", ("SlotArmadilloState",)),
    "COPPER_GOLEM_STATE": ("SlotCopperGolemState", "Equals", ("SlotCopperGolemState",)),
    "WEATHERING_COPPER_STATE": ("SlotWeatherState", "Equals", ("SlotWeatherState",)),
    "VECTOR3": ("[f32; 3]", "Equals", ()),
    "QUATERNION": ("[f32; 4]", "Equals", ()),
    "RESOLVABLE_PROFILE": ("SlotResolvableProfile", "Equals", ("SlotResolvableProfile",)),
    "HUMANOID_ARM": ("SlotHumanoidArm", "Equals", ("SlotHumanoidArm",)),
    "DYE_COLOR": ("SlotDyeColor", "Equals", ("SlotDyeColor",)),
}

FORCED_ACCESSORS = {
    ("net.minecraft.world.entity.Display", "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID"),
    ("net.minecraft.world.entity.animal.golem.CopperGolem", "DATA_WEATHER_STATE"),
}

BASE_STORAGE_FIELDS = {
    "DATA_SHARED_FLAGS_ID": ("Base", "SharedFlags"),
    "DATA_AIR_SUPPLY_ID": ("Base", "Air"),
    "DATA_CUSTOM_NAME": ("Cold", "CustomName"),
    "DATA_CUSTOM_NAME_VISIBLE": ("Base", "NameVisible"),
    "DATA_SILENT": ("Base", "Silent"),
    "DATA_NO_GRAVITY": ("Base", "NoGravity"),
    "DATA_POSE": ("Base", "Pose"),
    "DATA_TICKS_FROZEN": ("Base", "TicksFrozen"),
}

SLOT_STRUCT_OVERRIDES = {
    "LivingEntity": "LivingSlots",
}

RUST_KEYWORDS = {
    "as", "break", "const", "continue", "crate", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
    "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    "async", "await", "dyn", "abstract", "become", "box", "do", "final",
    "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try",
}

EFFECT_VARIANTS = [
    "RefreshDimensions",
    "LivingSetPosToBed",
    "LivingSyncUseItem",
    "LocalPlayerSyncUseItem",
    "LocalPlayerElytraSound",
    "MannequinUpdateSkin",
    "DisplayUpdateCulling",
    "DisplaySetPosRotInterpLength",
    "DisplayLatchStartTick",
    "DisplayLatchInterpolationDuration",
    "DisplayLatchRenderState",
    "ArmadilloResetStateTicks",
    "CamelSyncDashCooldown",
    "NautilusSyncDashCooldown",
    "FrogPoseAnimations",
    "SteeringOnSynced",
    "SnifferSyncStateAndDimensions",
    "EnderDragonSyncPhase",
    "ArmorStandSyncClientFlags",
    "HangingSetDirection",
    "ItemFrameOnItemChanged",
    "HangingRecalculateBoundingBox",
    "EndermanPlayStareSound",
    "GuardianResetAttackTarget",
    "PhantomUpdateSizeInfo",
    "ShulkerRebuildBoundingBox",
    "BreezePoseAnimations",
    "CubeMobSyncSize",
    "SulfurCubeSyncFuse",
    "WardenPoseAnimations",
    "FishingHookSyncHookedEntity",
    "FishingHookSyncBiting",
    "ArrowSyncInGroundShake",
    "CommandCartSyncLastOutput",
    "CommandCartSyncCommand",
]

LATCH_VARIANTS = [
    "DisplayUpdateStartTick",
    "DisplayUpdateInterpolationDuration",
    "DisplayUpdateRenderState",
]

# Maps every 26.3 onSyncedDataUpdated(EntityDataAccessor) override to (target_slot_name, on_set, on_assign, consumer).
ON_SYNCED_DATA_UPDATED_MAP = {
    "net.minecraft.world.entity.Entity": [
        ("DATA_POSE", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.LivingEntity": [
        ("SLEEPING_POS_ID", [], ["LivingSetPosToBed"], ("Immediate", "LivingSetPosToBed")),
        ("DATA_LIVING_ENTITY_FLAGS", [], ["LivingSyncUseItem"], ("Immediate", "LivingSyncUseItem")),
    ],
    "net.minecraft.client.player.LocalPlayer": [
        ("DATA_LIVING_ENTITY_FLAGS", [], ["LocalPlayerSyncUseItem"], ("Immediate", "LocalPlayerSyncUseItem")),
        ("DATA_SHARED_FLAGS_ID", [], ["LocalPlayerElytraSound"], ("Immediate", "LocalPlayerElytraSound")),
    ],
    "net.minecraft.client.entity.ClientMannequin": [
        ("DATA_PROFILE", [], ["MannequinUpdateSkin"], ("Immediate", "MannequinUpdateSkin")),
    ],
    "net.minecraft.world.entity.AgeableMob": [
        ("DATA_BABY_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.AreaEffectCloud": [
        ("DATA_RADIUS", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.Display": [
        ("DATA_WIDTH_ID", ["DisplayUpdateCulling"], ["DisplayUpdateCulling"], ("Immediate", "DisplayUpdateCulling")),
        ("DATA_HEIGHT_ID", ["DisplayUpdateCulling"], ["DisplayUpdateCulling"], ("Immediate", "DisplayUpdateCulling")),
        ("DATA_POS_ROT_INTERPOLATION_DURATION_ID", [], ["DisplaySetPosRotInterpLength"], ("Immediate", "DisplaySetPosRotInterpLength")),
        ("DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID", ["DisplayLatchStartTick"], ["DisplayLatchStartTick"], ("Latched", "DisplayUpdateStartTick")),
        ("DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID", ["DisplayLatchInterpolationDuration"], ["DisplayLatchInterpolationDuration"], ("Latched", "DisplayUpdateInterpolationDuration")),
        ("DATA_TRANSLATION_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_SCALE_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_LEFT_ROTATION_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_RIGHT_ROTATION_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_BILLBOARD_RENDER_CONSTRAINTS_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_BRIGHTNESS_OVERRIDE_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_SHADOW_RADIUS_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_SHADOW_STRENGTH_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
    ],
    "net.minecraft.world.entity.Display.BlockDisplay": [
        ("DATA_BLOCK_STATE_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
    ],
    "net.minecraft.world.entity.Display.ItemDisplay": [
        ("DATA_ITEM_STACK_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_ITEM_DISPLAY_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
    ],
    "net.minecraft.world.entity.Display.TextDisplay": [
        ("DATA_TEXT_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_LINE_WIDTH_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_BACKGROUND_COLOR_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_TEXT_OPACITY_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
        ("DATA_STYLE_FLAGS_ID", ["DisplayLatchRenderState"], ["DisplayLatchRenderState"], ("Latched", "DisplayUpdateRenderState")),
    ],
    "net.minecraft.world.entity.Interaction": [
        ("DATA_WIDTH_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
        ("DATA_HEIGHT_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.animal.armadillo.Armadillo": [
        ("ARMADILLO_STATE", ["ArmadilloResetStateTicks"], ["ArmadilloResetStateTicks"], ("Immediate", "ArmadilloResetStateTicks")),
    ],
    "net.minecraft.world.entity.animal.camel.Camel": [
        ("DASH", ["CamelSyncDashCooldown"], ["CamelSyncDashCooldown"], ("Immediate", "CamelSyncDashCooldown")),
    ],
    "net.minecraft.world.entity.animal.fish.Pufferfish": [
        ("PUFF_STATE", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.animal.fish.Salmon": [
        ("DATA_TYPE", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.animal.frog.Frog": [
        ("DATA_POSE", ["FrogPoseAnimations"], ["FrogPoseAnimations"], ("Immediate", "FrogPoseAnimations")),
    ],
    "net.minecraft.world.entity.animal.nautilus.AbstractNautilus": [
        ("DASH", ["NautilusSyncDashCooldown"], ["NautilusSyncDashCooldown"], ("Immediate", "NautilusSyncDashCooldown")),
    ],
    "net.minecraft.world.entity.animal.pig.Pig": [
        ("DATA_BOOST_TIME", [], ["SteeringOnSynced"], ("Immediate", "SteeringOnSynced")),
    ],
    "net.minecraft.world.entity.animal.sniffer.Sniffer": [
        ("DATA_STATE", ["SnifferSyncStateAndDimensions"], ["SnifferSyncStateAndDimensions"], ("Immediate", "SnifferSyncStateAndDimensions")),
    ],
    "net.minecraft.world.entity.boss.enderdragon.EnderDragon": [
        ("DATA_PHASE", [], ["EnderDragonSyncPhase"], ("Immediate", "EnderDragonSyncPhase")),
    ],
    "net.minecraft.world.entity.decoration.ArmorStand": [
        ("DATA_CLIENT_FLAGS", ["ArmorStandSyncClientFlags"], ["ArmorStandSyncClientFlags"], ("Immediate", "ArmorStandSyncClientFlags")),
    ],
    "net.minecraft.world.entity.decoration.HangingEntity": [
        ("DATA_DIRECTION", ["HangingSetDirection"], ["HangingSetDirection"], ("Immediate", "HangingSetDirection")),
    ],
    "net.minecraft.world.entity.decoration.ItemFrame": [
        ("DATA_ITEM", ["ItemFrameOnItemChanged"], ["ItemFrameOnItemChanged"], ("Immediate", "ItemFrameOnItemChanged")),
    ],
    "net.minecraft.world.entity.decoration.painting.Painting": [
        ("DATA_PAINTING_VARIANT_ID", ["HangingRecalculateBoundingBox"], ["HangingRecalculateBoundingBox"], ("Immediate", "HangingRecalculateBoundingBox")),
    ],
    "net.minecraft.world.entity.monster.Enderman": [
        ("DATA_CREEPY", [], ["EndermanPlayStareSound"], ("Immediate", "EndermanPlayStareSound")),
    ],
    "net.minecraft.world.entity.monster.Guardian": [
        ("DATA_ID_ATTACK_TARGET", ["GuardianResetAttackTarget"], ["GuardianResetAttackTarget"], ("Immediate", "GuardianResetAttackTarget")),
    ],
    "net.minecraft.world.entity.monster.Phantom": [
        ("ID_SIZE", ["PhantomUpdateSizeInfo"], ["PhantomUpdateSizeInfo"], ("Immediate", "PhantomUpdateSizeInfo")),
    ],
    "net.minecraft.world.entity.monster.Shulker": [
        ("DATA_ATTACH_FACE_ID", ["ShulkerRebuildBoundingBox"], ["ShulkerRebuildBoundingBox"], ("Immediate", "ShulkerRebuildBoundingBox")),
    ],
    "net.minecraft.world.entity.monster.Strider": [
        ("DATA_BOOST_TIME", [], ["SteeringOnSynced"], ("Immediate", "SteeringOnSynced")),
    ],
    "net.minecraft.world.entity.monster.Zoglin": [
        ("DATA_BABY_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.monster.breeze.Breeze": [
        ("DATA_POSE", [], ["BreezePoseAnimations"], ("Immediate", "BreezePoseAnimations")),
    ],
    "net.minecraft.world.entity.monster.cubemob.AbstractCubeMob": [
        ("ID_SIZE", ["CubeMobSyncSize"], ["CubeMobSyncSize"], ("Immediate", "CubeMobSyncSize")),
    ],
    "net.minecraft.world.entity.monster.cubemob.SulfurCube": [
        ("MAX_FUSE", ["SulfurCubeSyncFuse"], ["SulfurCubeSyncFuse"], ("Immediate", "SulfurCubeSyncFuse")),
    ],
    "net.minecraft.world.entity.monster.piglin.Piglin": [
        ("DATA_BABY_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.monster.warden.Warden": [
        ("DATA_POSE", ["WardenPoseAnimations"], ["WardenPoseAnimations"], ("Immediate", "WardenPoseAnimations")),
    ],
    "net.minecraft.world.entity.monster.zombie.Zombie": [
        ("DATA_BABY_ID", ["RefreshDimensions"], ["RefreshDimensions"], ("Immediate", "RefreshDimensions")),
    ],
    "net.minecraft.world.entity.projectile.FishingHook": [
        ("DATA_HOOKED_ENTITY", ["FishingHookSyncHookedEntity"], ["FishingHookSyncHookedEntity"], ("Immediate", "FishingHookSyncHookedEntity")),
        ("DATA_BITING", ["FishingHookSyncBiting"], ["FishingHookSyncBiting"], ("Immediate", "FishingHookSyncBiting")),
    ],
    "net.minecraft.world.entity.projectile.arrow.AbstractArrow": [
        ("IN_GROUND", ["ArrowSyncInGroundShake"], ["ArrowSyncInGroundShake"], ("Immediate", "ArrowSyncInGroundShake")),
    ],
    "net.minecraft.world.entity.vehicle.minecart.MinecartCommandBlock": [
        ("DATA_ID_LAST_OUTPUT", ["CommandCartSyncLastOutput"], ["CommandCartSyncLastOutput"], ("Immediate", "CommandCartSyncLastOutput")),
        ("DATA_ID_COMMAND_NAME", ["CommandCartSyncCommand"], ["CommandCartSyncCommand"], ("Immediate", "CommandCartSyncCommand")),
    ],
}

# Reviewed SHA-256 digests of comment- and whitespace-stripped onSyncedDataUpdated bodies shared identically by server and client.
SHARED_ON_SYNCED_DATA_UPDATED_DIGESTS = {
    ("net.minecraft.world.entity.AgeableMob", "EntityDataAccessor"): "249208304f9068a759d288fcd146640809a11477c92b683804c1447226100aa2",
    ("net.minecraft.world.entity.AreaEffectCloud", "EntityDataAccessor"): "977c5c4ce7973055ef0ab2c0bcc72ced7b83a9394f837587b83f07b4eda417b5",
    ("net.minecraft.world.entity.Display", "EntityDataAccessor"): "c5f2603a221c917256c296f307936090222b614995b353d3b539dac8cbffe22b",
    ("net.minecraft.world.entity.Display.BlockDisplay", "EntityDataAccessor"): "c5b8974d36aa82b8f260c81d115d16f3b6015d1ff3937b58f83de697fae689f5",
    ("net.minecraft.world.entity.Display.ItemDisplay", "EntityDataAccessor"): "d4474a4485e769d02d96b9e845aae2f64859a547bd2b207255bb3a91063671d1",
    ("net.minecraft.world.entity.Display.TextDisplay", "EntityDataAccessor"): "4468454325a64548cf380701316f8db54b3ef97fb985daaca9efb14efe64b9e3",
    ("net.minecraft.world.entity.Entity", "EntityDataAccessor"): "c60987053cb9d77f0b1dd7319e3afb03e467bcd7d9a39d98c09b6d20099f4979",
    ("net.minecraft.world.entity.Entity", "List"): "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a",
    ("net.minecraft.world.entity.Interaction", "EntityDataAccessor"): "10714876ddc7dd706cfc9d476c2458d55b939ac66ca48c3c189fe66fa68c5892",
    ("net.minecraft.world.entity.LivingEntity", "EntityDataAccessor"): "c706a392b81789d626d1e3f2c97d00b265ca7827d9416dc18548d01481e353c4",
    ("net.minecraft.world.entity.animal.armadillo.Armadillo", "EntityDataAccessor"): "214ebd036ac1ed05eaf1528bd90a1d140dc95df4e6b365cf7189cac77f943228",
    ("net.minecraft.world.entity.animal.camel.Camel", "EntityDataAccessor"): "77bde959f02581339c8c25c08f147a6eeca617a889a5d9f0b504a5d2ee13fdd0",
    ("net.minecraft.world.entity.animal.fish.Pufferfish", "EntityDataAccessor"): "e57e168f5c195cb9d15d00105d4b97da3b0c87a4a1444ccda21f79d60fe300db",
    ("net.minecraft.world.entity.animal.fish.Salmon", "EntityDataAccessor"): "3c5615b608048894856cc59ef8cc1eaa4f15c8dcaed9fd4d7b7089a3fbfd1997",
    ("net.minecraft.world.entity.animal.frog.Frog", "EntityDataAccessor"): "e5aa264d6486a64d95cafc80985994075e9c09b099e07852260579128b34f9aa",
    ("net.minecraft.world.entity.animal.nautilus.AbstractNautilus", "EntityDataAccessor"): "1283db7d5639fee569554d0359fbd0877112ad9052b64dee479612956a3689ae",
    ("net.minecraft.world.entity.animal.pig.Pig", "EntityDataAccessor"): "bb878db7e9131d065641bbbc661b7dd24746aa616fccd8867190ed79d881e678",
    ("net.minecraft.world.entity.animal.sniffer.Sniffer", "EntityDataAccessor"): "a90d68ab87968f325842a1bb48cb4e22ca68491882b801bdacbbf254f9b5d905",
    ("net.minecraft.world.entity.boss.enderdragon.EnderDragon", "EntityDataAccessor"): "9ec5595486871d7c8d74b271aea20f07012ddebc5425531558b38d502bd45af4",
    ("net.minecraft.world.entity.decoration.ArmorStand", "EntityDataAccessor"): "8cc5f89eca05b34a2652e625c8791ae9c51058dbfbfd6a0958cdf5ce5b0e1602",
    ("net.minecraft.world.entity.decoration.HangingEntity", "EntityDataAccessor"): "268c1db274e90ff611c0198c3da0ec7b87733c187fb39e24ca2093f1a8618ae1",
    ("net.minecraft.world.entity.decoration.ItemFrame", "EntityDataAccessor"): "f544b3ff5ee9decf7dcf3d402b0ad10d914bec744ac266cf3c160c0623186330",
    ("net.minecraft.world.entity.decoration.painting.Painting", "EntityDataAccessor"): "a48148d7061a8f88d8936818e044fa959d56bde9491111f6d5ed87b801f99ed6",
    ("net.minecraft.world.entity.monster.Enderman", "EntityDataAccessor"): "98b9053284728cc90b050e4a3e6dee2514c8ff05718bdb1befbd1b70ff397b0a",
    ("net.minecraft.world.entity.monster.Guardian", "EntityDataAccessor"): "060fae7aefd49b13c99bfce14a16c32e984d9be9358ed9878d8e43370c7544d0",
    ("net.minecraft.world.entity.monster.Phantom", "EntityDataAccessor"): "ede4c6c95b13f5391fb1f12d211876e1ec2a76641cbd36a7483c92e0e610db93",
    ("net.minecraft.world.entity.monster.Shulker", "EntityDataAccessor"): "36bcd19964974457f342ce61c2ae94d2cbcf3ef262a52b29a5d064de904c142a",
    ("net.minecraft.world.entity.monster.Strider", "EntityDataAccessor"): "bb878db7e9131d065641bbbc661b7dd24746aa616fccd8867190ed79d881e678",
    ("net.minecraft.world.entity.monster.Zoglin", "EntityDataAccessor"): "57e3eb14de9915b10927a249ac1d1cd238ed0202acc9c2b00e8b544fac96e09a",
    ("net.minecraft.world.entity.monster.breeze.Breeze", "EntityDataAccessor"): "f87deb1a41b0a54bb8656994da5655f815f1b8fdfe376fe4848e62b943da4c48",
    ("net.minecraft.world.entity.monster.cubemob.AbstractCubeMob", "EntityDataAccessor"): "411afb84e0be4bebea79a5c2f9de4d74e6d6d99838bf8b8500c4b89693f58835",
    ("net.minecraft.world.entity.monster.cubemob.SulfurCube", "EntityDataAccessor"): "bd9e39ee5c5eb8069c6c0b6b83ba59324a8157f263159bf708a4f0a263bb2c24",
    ("net.minecraft.world.entity.monster.piglin.Piglin", "EntityDataAccessor"): "57e3eb14de9915b10927a249ac1d1cd238ed0202acc9c2b00e8b544fac96e09a",
    ("net.minecraft.world.entity.monster.warden.Warden", "EntityDataAccessor"): "cea9cbe803cdf3ca4db37b550014db3a0f0f2b5a259a6c41182dcd7b8d88339d",
    ("net.minecraft.world.entity.monster.zombie.Zombie", "EntityDataAccessor"): "249208304f9068a759d288fcd146640809a11477c92b683804c1447226100aa2",
    ("net.minecraft.world.entity.projectile.FishingHook", "EntityDataAccessor"): "8173d49f5ef3f54675b28f946377e749b9ebf89a2a196122b48da7058840dd38",
    ("net.minecraft.world.entity.projectile.arrow.AbstractArrow", "EntityDataAccessor"): "ef23b31ff0be9934419dd67e337dc01e453b98f41ecc9ef32af71b81221cdb31",
    ("net.minecraft.world.entity.vehicle.minecart.MinecartCommandBlock", "EntityDataAccessor"): "07b74a0a8338524baa9f055b65ffb3635d792b083219960cee0be14a1b129669",
}

# Per-side reviewed onSyncedDataUpdated inventory keyed by (side, class, signature) -> SHA-256 digest.
ON_SYNCED_DATA_UPDATED_FINGERPRINTS = {
    **{("server", fq, sig): digest for (fq, sig), digest in SHARED_ON_SYNCED_DATA_UPDATED_DIGESTS.items()},
    **{("client", fq, sig): digest for (fq, sig), digest in SHARED_ON_SYNCED_DATA_UPDATED_DIGESTS.items()},
    ("client", "net.minecraft.client.entity.ClientMannequin", "EntityDataAccessor"): "6f12b4954d0b818c8897f401f2afa9dd2293c5061c175c22d58f7799aaf55b8d",
    ("client", "net.minecraft.client.player.LocalPlayer", "EntityDataAccessor"): "e79561414583cb8a6e58467390bc5741f2f9f392680799cfecaf5b4cc38d6993",
}

CLIENT_CLASS_ATTACH = {
    "net.minecraft.client.player.LocalPlayer": "net.minecraft.world.entity.player.Player",
    "net.minecraft.client.entity.ClientMannequin": "net.minecraft.world.entity.decoration.Mannequin",
}

SYNCED_BUNDLES = [
    ("PlayerSyncedSlots", [("living", "LivingSlots"), ("avatar", "AvatarSlots"), ("player", "PlayerSlots")]),
    ("MannequinSyncedSlots", [("living", "LivingSlots"), ("avatar", "AvatarSlots"), ("mannequin", "MannequinSlots")]),
    ("ArmorStandSyncedSlots", [("living", "LivingSlots"), ("armor_stand", "ArmorStandSlots")]),
    ("MobBaseSyncedSlots", [("living", "LivingSlots"), ("mob", "MobSlots")]),
    ("DragonSyncedSlots", [("living", "LivingSlots"), ("mob", "MobSlots"), ("dragon", "EnderDragonSlots")]),
    ("ItemFrameSyncedSlots", [("hanging", "HangingEntitySlots"), ("item_frame", "ItemFrameSlots")]),
    ("PaintingSyncedSlots", [("hanging", "HangingEntitySlots"), ("painting", "PaintingSlots")]),
    ("ThrownTridentSyncedSlots", [("arrow", "AbstractArrowSlots"), ("trident", "ThrownTridentSlots")]),
    ("BlockDisplaySyncedSlots", [("display", "DisplaySlots"), ("block_display", "BlockDisplaySlots")]),
    ("ItemDisplaySyncedSlots", [("display", "DisplaySlots"), ("item_display", "ItemDisplaySlots")]),
    ("TextDisplaySyncedSlots", [("display", "DisplaySlots"), ("text_display", "TextDisplaySlots")]),
    ("BoatSyncedSlots", [("vehicle", "VehicleEntitySlots"), ("boat", "AbstractBoatSlots")]),
    ("CartBaseSyncedSlots", [("vehicle", "VehicleEntitySlots"), ("minecart", "AbstractMinecartSlots")]),
    ("ItemEntitySyncedSlots", [("item", "ItemEntitySlots")]),
    ("ExperienceOrbSyncedSlots", [("orb", "ExperienceOrbSlots")]),
    ("FireworkRocketSyncedSlots", [("rocket", "FireworkRocketEntitySlots")]),
    ("PrimedTntSyncedSlots", [("tnt", "PrimedTntSlots")]),
    ("FallingBlockSyncedSlots", [("falling", "FallingBlockEntitySlots")]),
    ("CushionSyncedSlots", [("cushion", "CushionSlots")]),
    ("EyeOfEnderSyncedSlots", [("eye", "EyeOfEnderSlots")]),
    ("FishingHookSyncedSlots", [("hook", "FishingHookSlots")]),
    ("EndCrystalSyncedSlots", [("crystal", "EndCrystalSlots")]),
    ("OminousItemSpawnerSyncedSlots", [("spawner", "OminousItemSpawnerSlots")]),
    ("AreaEffectCloudSyncedSlots", [("cloud", "AreaEffectCloudSlots")]),
    ("InteractionSyncedSlots", [("interaction", "InteractionSlots")]),
]


def fail(msg):
    raise SystemExit(f"generate_entity_classes.py: ERROR: {msg}")


CLEAN_JAVA_RE = re.compile(
    r"//[^\n]*"
    r"|/\*[\s\S]*?\*/"
    r'|"""(?:\\.|(?!""")[\s\S])*?"""'
    r'|"(?:\\.|[^"\\])*"'
    r"|'(?:\\.|[^'\\])*'"
)


def clean_java(src, mask_literals=False):
    def repl(match):
        token = match.group(0)
        if token.startswith("//"):
            return ""
        if token.startswith("/*"):
            return "\n" * token.count("\n")
        if not mask_literals:
            return token
        if token.startswith('"""'):
            return re.sub(r"[^\n]", " ", token)
        quote = token[0]
        return quote + re.sub(r"[^\n]", " ", token[1:-1]) + quote

    return CLEAN_JAVA_RE.sub(repl, src)


def find_matching_brace(text, open_pos):
    depth = 0
    for i in range(open_pos, len(text)):
        c = text[i]
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i
    fail(f"unmatched brace at offset {open_pos}")


def parse_serializers(client_root):
    path = client_root / "network/syncher/EntityDataSerializers.java"
    text = clean_java(path.read_text(), mask_literals=False)
    sers = {}
    for idx, m in enumerate(re.finditer(r"registerSerializer\((\w+)\);", text)):
        name = m.group(1)
        if name not in SERIALIZER_SPEC:
            fail(f"unknown or unclassified EntityDataSerializer '{name}' (id {idx})")
        if name in sers:
            fail(f"duplicate EntityDataSerializer registration '{name}'")
        sers[name] = idx
    if len(sers) != len(SERIALIZER_SPEC):
        missing = sorted(set(SERIALIZER_SPEC) - set(sers))
        fail(f"EntityDataSerializers mismatch; missing from source: {missing}")
    return sers


def parse_java_classes(root_dir, required_substr=None):
    all_cls = {}
    for path in sorted(root_dir.rglob("*.java")):
        raw = path.read_text()
        if required_substr is not None and required_substr not in raw:
            continue
        pkg_m = re.search(r"package\s+([\w.]+);", raw)
        if not pkg_m:
            continue
        pkg = pkg_m.group(1)
        imports = {}
        wildcards = []
        for m in re.finditer(r"import\s+(?:static\s+)?([\w.]+)(\.\*)?;", raw):
            if m.group(2):
                wildcards.append(m.group(1))
            else:
                fq = m.group(1)
                imports[fq.split(".")[-1]] = fq
        clean = clean_java(raw, mask_literals=False)
        masked = clean_java(raw, mask_literals=True)
        spans = []
        class_re = re.compile(
            r"\bclass\s+(\w+)(?:\s*<[^>{}]*>)?(?:\s+extends\s+([\w.]+)(?:\s*<[^>{}]*>)?)?"
            r"(?:\s+implements\s+[^{]+)?\s*\{"
        )
        for m in class_re.finditer(masked):
            sb = m.end() - 1
            eb = find_matching_brace(masked, sb)
            spans.append((sb, eb, m.group(1), m.group(2), m.start()))
        spans.sort(key=lambda x: x[0])
        for sb, eb, cname, ext, ms in spans:
            enclosing = [s for s in spans if s[0] < sb and s[1] > eb]
            if enclosing:
                prefix = ".".join(p[2] for p in sorted(enclosing, key=lambda x: x[0]))
                fq = f"{pkg}.{prefix}.{cname}"
                short_qual = f"{prefix}.{cname}"
            else:
                fq = f"{pkg}.{cname}"
                short_qual = cname
            inner_spans = [(s[4], s[1] + 1) for s in spans if s[0] > sb and s[1] < eb]
            pieces = []
            cur = sb
            for is_s, is_e in sorted(inner_spans):
                if is_s >= cur:
                    pieces.append(clean[cur:is_s])
                    cur = max(cur, is_e)
            pieces.append(clean[cur : eb + 1])
            own_body = "".join(pieces)
            all_cls[fq] = {
                "fq": fq,
                "simple": cname,
                "short_qual": short_qual,
                "extends_raw": ext,
                "pkg": pkg,
                "imports": imports,
                "wildcards": wildcards,
                "path": path,
                "own_body": own_body,
            }
    return all_cls


def build_type_resolver(all_cls):
    by_pkg_short = {}
    for fq, info in all_cls.items():
        by_pkg_short[(info["pkg"], info["short_qual"])] = fq
        by_pkg_short[(info["pkg"], info["simple"])] = fq

    def resolve(name, pkg, imports, wildcards):
        if name is None:
            return None
        if name in all_cls:
            return name
        if "." in name:
            first, rest = name.split(".", 1)
            if first in imports:
                cand = f"{imports[first]}.{rest}"
                if cand in all_cls:
                    return cand
            cand = f"{pkg}.{name}"
            if cand in all_cls:
                return cand
        if name in imports and imports[name] in all_cls:
            return imports[name]
        if (pkg, name) in by_pkg_short:
            return by_pkg_short[(pkg, name)]
        for w in wildcards:
            cand = f"{w}.{name}"
            if cand in all_cls:
                return cand
        return None

    return resolve


def parse_entity_types(client_root, resolve_type):
    path = client_root / "world/entity/EntityTypes.java"
    raw = path.read_text()
    imports = {m.group(1).split(".")[-1]: m.group(1) for m in re.finditer(r"import\s+([\w.]+);", raw)}
    kinds = []
    pat = re.compile(r"public static final EntityType<([\w.]+)> (\w+) = register\((.*?)\n   \);", re.S)
    for m in pat.finditer(raw):
        cls_raw, const_name, body = m.group(1), m.group(2), m.group(3)
        fq = resolve_type(cls_raw, "net.minecraft.world.entity", imports, [])
        if fq is None:
            fail(f"EntityTypes.{const_name}: cannot resolve Java class '{cls_raw}'")
        ranges = re.findall(r"\.clientTrackingRange\((\d+)\)", body)
        intervals = re.findall(r"\.updateInterval\((\w+(?:\.\w+)?)\)", body)
        track_deltas = ".dontTrackDeltas()" not in body
        tracking_range = int(ranges[-1]) if ranges else 5
        if ".noUpdateInterval()" in body or (intervals and intervals[-1] == "Integer.MAX_VALUE"):
            update_interval = 0
        else:
            update_interval = int(intervals[-1]) if intervals else 3
        kinds.append({
            "id": f"minecraft:{const_name.lower()}",
            "const_name": const_name,
            "fq": fq,
            "tracking_range": tracking_range,
            "update_interval": update_interval,
            "sends_velocity_updates": track_deltas,
        })
    if len(kinds) < 100:
        fail(f"only {len(kinds)} entity types parsed from EntityTypes.java")
    return kinds


def verify_vanilla_types_order(kinds):
    text = VANILLA_TYPES_RS.read_text()
    found = []
    for m in re.finditer(r"pub const (\w+): EntityTypeKey = EntityTypeKey\((\d+)\);", text):
        found.append((m.group(1), int(m.group(2))))
    if len(found) != len(kinds):
        fail(f"vanilla_types.rs has {len(found)} types, EntityTypes.java has {len(kinds)}")
    for idx, (k, (vconst, vidx)) in enumerate(zip(kinds, found)):
        if k["const_name"] != vconst or idx != vidx:
            fail(f"vanilla_types.rs mismatch at {idx}: expected {k['const_name']}, found {vconst}({vidx})")


def parse_define_ids(all_cls, serializers):
    slots_by_cls = {}
    for fq, info in all_cls.items():
        body = info["own_body"]
        defs = []
        pat = re.compile(
            r"(\w+)\s*=\s*SynchedEntityData\.defineId\(\s*([\w.]+)\.class\s*,\s*EntityDataSerializers\.(\w+)\s*\)",
            re.S,
        )
        for m in pat.finditer(body):
            fname, target_cls, ser_name = m.group(1), m.group(2), m.group(3)
            if ser_name not in serializers:
                fail(f"{fq}.{fname}: unknown serializer '{ser_name}'")
            expected_simple = info["simple"]
            if target_cls != expected_simple and target_cls != info["short_qual"]:
                fail(f"{fq}.{fname}: defineId class '{target_cls}' does not match '{expected_simple}'")
            defs.append({
                "name": fname,
                "serializer_name": ser_name,
                "serializer_id": serializers[ser_name],
                "declaring": fq,
            })
        if defs:
            slots_by_cls[fq] = defs
    return slots_by_cls


def parse_define_calls(all_cls):
    defines_by_cls = {}
    for fq, info in all_cls.items():
        body = info["own_body"]
        calls = {}
        for m in re.finditer(r"\b(?:entityData|entityDataBuilder)\.define\(([^;]+)\);", body, re.S):
            inner = re.sub(r"\s+", " ", m.group(1).strip())
            parts = inner.split(",", 1)
            if len(parts) != 2:
                fail(f"{fq}: malformed define(...) call: {inner}")
            acc, expr = parts[0].strip(), parts[1].strip()
            if acc in calls:
                fail(f"{fq}: duplicate define(...) for '{acc}'")
            calls[acc] = expr
        if calls:
            defines_by_cls[fq] = calls
    return defines_by_cls


def parse_virtual_int_method(all_cls, method_name):
    overrides = {}
    pat = re.compile(rf"\bint\s+{method_name}\s*\(\s*\)\s*\{{([^}}]*)\}}", re.S)
    for fq, info in all_cls.items():
        m = pat.search(info["own_body"])
        if m:
            body = re.sub(r"\s+", " ", m.group(1).strip())
            rm = re.fullmatch(r"return\s+(-?\d+)\s*;", body)
            if not rm:
                fail(f"{fq}.{method_name}(): unevaluable body '{body}'")
            overrides[fq] = int(rm.group(1))
    return overrides


def parse_default_item_overrides(all_cls):
    overrides = {}
    pat = re.compile(r"\b(?:Item|ItemStack)\s+getDefaultItem\s*\(\s*\)\s*\{([^}]*)\}", re.S)
    for fq, info in all_cls.items():
        m = pat.search(info["own_body"])
        if m:
            body = re.sub(r"\s+", " ", m.group(1).strip())
            m1 = re.fullmatch(r"return\s+new\s+ItemStack\(Items\.(\w+)\)\s*;", body)
            m2 = re.fullmatch(r"return\s+Items\.(\w+)\s*;", body)
            if m1:
                overrides[fq] = f"minecraft:{m1.group(1).lower()}"
            elif m2:
                overrides[fq] = f"minecraft:{m2.group(1).lower()}"
            else:
                fail(f"{fq}.getDefaultItem(): unevaluable body '{body}'")
    return overrides


def parse_move_sim_overrides(all_cls):
    overrides = {}
    pat = re.compile(r"\bMoveSimulationType\s+getMoveSimulationType\s*\(\s*\)\s*\{([^}]*)\}", re.S)
    enum_map = {
        "AUTHORITATIVE_SIDE": "MoveSim::AuthoritativeSide",
        "SERVER_AND_CLIENT": "MoveSim::ServerAndClient",
        "AUTHORITATIVE_SIDE_AND_SERVER": "MoveSim::AuthoritativeSideAndServer",
    }
    for fq, info in all_cls.items():
        m = pat.search(info["own_body"])
        if not m:
            continue
        body = re.sub(r"\s+", " ", m.group(1).strip())
        m_fixed = re.fullmatch(r"return\s+MoveSimulationType\.(\w+)\s*;", body)
        m_dying = re.fullmatch(
            r"return\s+this\.isDeadOrDying\(\)\s*\?\s*MoveSimulationType\.(\w+)\s*:\s*super\.getMoveSimulationType\(\)\s*;",
            body,
        )
        if m_fixed and m_fixed.group(1) in enum_map:
            overrides[fq] = ("Fixed", enum_map[m_fixed.group(1)])
        elif m_dying and m_dying.group(1) in enum_map:
            overrides[fq] = ("IfDeadOrDying", enum_map[m_dying.group(1)])
        else:
            fail(f"{fq}.getMoveSimulationType(): unmapped override '{body}'")
    return overrides


def parse_interp_overrides(all_cls):
    overrides = {}
    pat = re.compile(r"\bInterpolationHandler\s+createInterpolationHandler\s*\(\s*\)\s*\{([^}]*)\}", re.S)
    for fq, info in all_cls.items():
        m = pat.search(info["own_body"])
        if not m:
            continue
        body = re.sub(r"\s+", " ", m.group(1).strip())
        if body == "return InterpolationHandler.NO_OP;":
            overrides[fq] = "InterpRule::NoOp"
        elif body == "return SteppedInterpolationHandler.create(this);":
            overrides[fq] = "InterpRule::Stepped"
        elif body == "return LinearInterpolationHandler.create(this);":
            overrides[fq] = "InterpRule::Linear { steps: 3 }"
        elif re.fullmatch(r"return LinearInterpolationHandler\.create\(this, (\d+)\);", body):
            steps = int(re.fullmatch(r"return LinearInterpolationHandler\.create\(this, (\d+)\);", body).group(1))
            overrides[fq] = f"InterpRule::Linear {{ steps: {steps} }}"
        elif body == "return useExperimentalMovement(this.level()) ? InterpolationHandler.NO_OP : LinearInterpolationHandler.create(this);":
            overrides[fq] = "InterpRule::MinecartLinearOrExperimental"
        else:
            fail(f"{fq}.createInterpolationHandler(): unmapped override '{body}'")
    return overrides


def parse_handle_entity_event_classes(all_cls):
    found = set()
    for fq, info in all_cls.items():
        if re.search(r"\bvoid\s+handleEntityEvent\s*\(", info["own_body"]):
            found.add(fq)
    return found


def extract_call_args(text, open_paren_end, delim_text=None):
    delim = text if delim_text is None else delim_text
    depth = 1
    args = []
    cur = []
    i = open_paren_end
    n = len(text)
    while i < n:
        ch = delim[i]
        if ch in "([{":
            depth += 1
            cur.append(text[i])
        elif ch in ")]}":
            depth -= 1
            if depth == 0:
                tail = "".join(cur).strip()
                if tail:
                    args.append(tail)
                return args, i
            cur.append(text[i])
        elif ch == "," and depth == 1:
            args.append("".join(cur).strip())
            cur = []
        else:
            cur.append(text[i])
        i += 1
    fail(f"unmatched '(' at offset {open_paren_end}")


def verify_forced_sets(roots):
    seen_forced = set()
    forced_calls = 0
    total_set_calls = 0
    scanned_files = 0
    matched_files = 0
    set_re = re.compile(
        r"(?:\bthis\s*\.\s*entityData|\bentityData|(?:\b[\w$]+\s*\.\s*)*\bgetEntityData\s*\(\s*\))\s*\.\s*set\s*\("
    )
    class_re = re.compile(
        r"\bclass\s+(\w+)(?:\s*<[^>{}]*>)?(?:\s+extends\s+[\w.]+(?:\s*<[^>{}]*>)?)?"
        r"(?:\s+implements\s+[^{]+)?\s*\{"
    )
    for root in roots:
        for path in sorted(root.rglob("*.java")):
            scanned_files += 1
            text = path.read_text()
            masked = clean_java(text, mask_literals=True)
            matches = list(set_re.finditer(masked))
            if not matches:
                continue
            matched_files += 1
            raw = clean_java(text, mask_literals=False)
            pkg_m = re.search(r"package\s+([\w.]+);", raw)
            if not pkg_m:
                continue
            pkg = pkg_m.group(1)
            spans = []
            for cm in class_re.finditer(masked):
                sb = cm.end() - 1
                eb = find_matching_brace(masked, sb)
                spans.append((sb, eb, cm.group(1)))
            spans.sort(key=lambda x: x[0])
            for m in matches:
                total_set_calls += 1
                args, _ = extract_call_args(raw, m.end(), delim_text=masked)
                if len(args) not in (2, 3):
                    fail(f"unexpected entityData.set arity ({len(args)}) in {path}: {args}")
                if len(args) == 3 and args[2] != "false":
                    enclosing = [s[2] for s in spans if s[0] < m.start() < s[1]]
                    cls_qual = ".".join(enclosing) if enclosing else path.stem
                    fq = f"{pkg}.{cls_qual}"
                    acc_name = args[0].split(".")[-1]
                    key = (fq, acc_name)
                    if key not in FORCED_ACCESSORS:
                        fail(f"unmarked forced entityData/getEntityData().set(..., {args[2]}) at {fq}: {args}")
                    seen_forced.add(key)
                    forced_calls += 1
    missing = FORCED_ACCESSORS - seen_forced
    if missing:
        fail(f"allowlisted forced accessor(s) not found in sources: {sorted(missing)}")
    return {
        "forced_accessors": len(seen_forced),
        "forced_calls": forced_calls,
        "scanned_set_calls": total_set_calls,
        "scanned_files": scanned_files,
        "matched_files": matched_files,
    }


def parse_class_int_sets(own_body):
    sets = {}
    for m in re.finditer(r"\b([A-Z][A-Z0-9_]*)\s*=\s*IntSet\.of\s*\(", own_body):
        name = m.group(1)
        items, _ = extract_call_args(own_body, m.end())
        accs = []
        for item in items:
            im = re.fullmatch(r"(?:[\w.]+\.)?([A-Z][A-Z0-9_]*)\s*\.\s*id\s*\(\s*\)", item)
            if not im:
                accs = None
                break
            accs.append(im.group(1))
        if accs is not None:
            sets[name] = accs
    return sets


def extract_hook_accessors(label, fq, param, mbody, int_sets):
    found = set()
    p = re.escape(param)
    patterns = [
        (re.compile(rf"(?:[\w.]+\.)?([A-Z][A-Z0-9_]*)\s*\.\s*equals\s*\(\s*{p}\s*\)"), "direct"),
        (re.compile(rf"\b{p}\s*\.\s*equals\s*\(\s*(?:[\w.]+\.)?([A-Z][A-Z0-9_]*)\s*\)"), "direct"),
        (re.compile(rf"(?:[\w.]+\.)?([A-Z][A-Z0-9_]*)\s*==\s*{p}\b"), "direct"),
        (re.compile(rf"\b{p}\s*==\s*(?:[\w.]+\.)?([A-Z][A-Z0-9_]*)"), "direct"),
        (re.compile(rf"\b([A-Z][A-Z0-9_]*)\s*\.\s*contains\s*\(\s*{p}\s*\.\s*id\s*\(\s*\)\s*\)"), "set"),
    ]
    remainder = re.sub(rf"\bsuper\s*\.\s*onSyncedDataUpdated\s*\(\s*{p}\s*\)", " ", mbody)
    for pat, kind in patterns:
        def repl(match, k=kind):
            ident = match.group(1)
            if k == "direct":
                found.add(ident)
            else:
                if ident not in int_sets or not int_sets[ident]:
                    fail(f"{label} {fq}: unparseable IntSet '{ident}' in onSyncedDataUpdated")
                found.update(int_sets[ident])
            return " "
        remainder = pat.sub(repl, remainder)
    if re.search(rf"\b{p}\b", remainder):
        fail(f"{label} {fq}: unparsed '{param}' usage in onSyncedDataUpdated body: {remainder.strip()}")
    return found


def hook_body_fingerprint(mbody):
    return hashlib.sha256(re.sub(r"\s+", "", mbody).encode("utf-8")).hexdigest()


def classify_hook_signature(side, fq, raw_sig):
    m_acc = re.fullmatch(r"(?:final\s+)?EntityDataAccessor\s*<\s*\?\s*>\s+(\w+)", raw_sig)
    if m_acc:
        return "EntityDataAccessor", m_acc.group(1)
    m_list = re.fullmatch(r"(?:final\s+)?List\s*<\s*(?:SynchedEntityData\.)?DataValue\s*<\s*\?\s*>\s*>\s+(\w+)", raw_sig)
    if m_list:
        return "List", m_list.group(1)
    fail(f"{side} {fq}: unexpected onSyncedDataUpdated signature: ({raw_sig})")


def verify_on_synced_data_updated(client_root, server_root):
    expected = ON_SYNCED_DATA_UPDATED_FINGERPRINTS
    valid_effects = set(EFFECT_VARIANTS)
    valid_latches = set(LATCH_VARIANTS)
    valid_sides = ("server", "client")
    valid_sigs = ("EntityDataAccessor", "List")

    for key, digest in expected.items():
        if not (isinstance(key, tuple) and len(key) == 3):
            fail(f"ON_SYNCED_DATA_UPDATED_FINGERPRINTS has malformed key: {key!r}")
        side, fq, sig = key
        if side not in valid_sides:
            fail(f"ON_SYNCED_DATA_UPDATED_FINGERPRINTS has invalid side {side!r} for {key}")
        if sig not in valid_sigs:
            fail(f"ON_SYNCED_DATA_UPDATED_FINGERPRINTS has invalid signature {sig!r} for {key}")
        if not re.fullmatch(r"[0-9a-f]{64}", digest):
            fail(f"ON_SYNCED_DATA_UPDATED_FINGERPRINTS has invalid SHA-256 digest for {key}: {digest!r}")

    expected_accessor_classes = {fq for (_, fq, sig) in expected if sig == "EntityDataAccessor"}
    if expected_accessor_classes != set(ON_SYNCED_DATA_UPDATED_MAP):
        missing_fp = sorted(set(ON_SYNCED_DATA_UPDATED_MAP) - expected_accessor_classes)
        extra_fp = sorted(expected_accessor_classes - set(ON_SYNCED_DATA_UPDATED_MAP))
        fail(
            f"ON_SYNCED_DATA_UPDATED_FINGERPRINTS class mismatch with ON_SYNCED_DATA_UPDATED_MAP: "
            f"missing={missing_fp} extra={extra_fp}"
        )

    for fq, entries in ON_SYNCED_DATA_UPDATED_MAP.items():
        if not entries:
            fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}] is empty")
        seen_slots = set()
        for slot_name, on_set, on_assign, consumer in entries:
            if slot_name in seen_slots:
                fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}] has duplicate slot '{slot_name}'")
            seen_slots.add(slot_name)
            if not on_set and not on_assign:
                fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} emits no effects")
            for eff in list(on_set) + list(on_assign):
                if eff not in valid_effects:
                    fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} references unknown EffectId '{eff}'")
            ckind, cval = consumer
            if ckind == "Immediate" and cval not in valid_effects:
                fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} references unknown immediate consumer '{cval}'")
            elif ckind == "Latched" and cval not in valid_latches:
                fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} references unknown latch consumer '{cval}'")
            elif ckind not in ("Immediate", "Latched"):
                fail(f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} has invalid consumer kind '{ckind}'")

    method_re = re.compile(r"\bvoid\s+onSyncedDataUpdated\s*\(([^)]*)\)\s*\{")
    observed = {}
    observed_bodies = {}
    for side, root in [("server", server_root), ("client", client_root)]:
        side_count = 0
        all_root_cls = parse_java_classes(root, required_substr="onSyncedDataUpdated")
        for fq, info in sorted(all_root_cls.items()):
            if fq.endswith(".SyncedDataHolder") or fq.endswith(".SynchedEntityData"):
                continue
            body = info["own_body"]
            int_sets = parse_class_int_sets(body)
            for m in method_re.finditer(body):
                raw_sig = re.sub(r"\s+", " ", m.group(1).strip())
                sig, param = classify_hook_signature(side, fq, raw_sig)
                sb = m.end() - 1
                eb = find_matching_brace(body, sb)
                mbody = body[sb : eb + 1]
                key = (side, fq, sig)
                if key in observed:
                    fail(f"duplicate onSyncedDataUpdated override for {key}")
                observed[key] = hook_body_fingerprint(mbody)
                observed_bodies[key] = (param, mbody, int_sets)
                side_count += 1
        # Cross-check against every Java file on this side so non-class declarations cannot slip past class parsing.
        raw_defs = 0
        for path in sorted(root.rglob("*.java")):
            if path.stem in ("SyncedDataHolder", "SynchedEntityData"):
                continue
            raw = path.read_text()
            if "onSyncedDataUpdated" not in raw:
                continue
            raw_defs += sum(1 for _ in method_re.finditer(clean_java(raw, mask_literals=True)))
        if raw_defs != side_count:
            fail(f"{side}: onSyncedDataUpdated raw method count ({raw_defs}) != parsed class override count ({side_count})")

    missing = sorted(set(expected) - set(observed))
    unexpected = sorted(set(observed) - set(expected))
    mismatched = [
        (key, expected[key], observed[key])
        for key in sorted(set(expected) & set(observed))
        if observed[key] != expected[key]
    ]
    if missing or unexpected or mismatched:
        parts = []
        if missing:
            parts.append(f"missing={missing}")
        if unexpected:
            parts.append(f"unexpected={unexpected}")
        if mismatched:
            diff_str = ", ".join(f"{k}: expected {exp}, got {got}" for k, exp, got in mismatched)
            parts.append(f"digest_mismatch=[{diff_str}]")
        fail("onSyncedDataUpdated per-side inventory mismatch: " + "; ".join(parts))

    noop_fp = hook_body_fingerprint("{}")
    observed_slots = {}
    verified_pairs = set()
    for key in sorted(observed):
        side, fq, sig = key
        param, mbody, int_sets = observed_bodies[key]
        if sig == "List":
            if fq != "net.minecraft.world.entity.Entity" or observed[key] != noop_fp:
                fail(f"{side} {fq}: non-noop batch onSyncedDataUpdated(List) override is not supported")
            continue
        parsed_slots = extract_hook_accessors(side, fq, param, mbody, int_sets)
        mapped_slots = {entry[0] for entry in ON_SYNCED_DATA_UPDATED_MAP[fq]}
        if parsed_slots != mapped_slots:
            unmapped = sorted(parsed_slots - mapped_slots)
            stale = sorted(mapped_slots - parsed_slots)
            fail(f"{side} {fq}: onSyncedDataUpdated accessor mismatch: unmapped={unmapped} stale={stale}")
        observed_slots[key] = parsed_slots
        for sname in parsed_slots:
            verified_pairs.add((fq, sname))

    for fq, entries in sorted(ON_SYNCED_DATA_UPDATED_MAP.items()):
        for slot_name, on_set, on_assign, _ in entries:
            if on_set:
                server_key = ("server", fq, "EntityDataAccessor")
                if server_key not in observed_slots or slot_name not in observed_slots[server_key]:
                    fail(
                        f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} defines server on_set effects {on_set} "
                        f"without an observed server override {server_key}"
                    )
            if on_assign:
                client_key = ("client", fq, "EntityDataAccessor")
                if client_key not in observed_slots or slot_name not in observed_slots[client_key]:
                    fail(
                        f"ON_SYNCED_DATA_UPDATED_MAP[{fq}].{slot_name} defines client on_assign effects {on_assign} "
                        f"without an observed client override {client_key}"
                    )

    server_total = sum(1 for side, _, _ in observed if side == "server")
    client_total = sum(1 for side, _, _ in observed if side == "client")
    server_accessor = sum(1 for side, _, sig in observed if side == "server" and sig == "EntityDataAccessor")
    client_accessor = sum(1 for side, _, sig in observed if side == "client" and sig == "EntityDataAccessor")
    return {
        "hook_classes": len(expected_accessor_classes),
        "hook_bodies_checked": len(observed),
        "server_hooks": server_total,
        "client_hooks": client_total,
        "server_accessor_hooks": server_accessor,
        "client_accessor_hooks": client_accessor,
        "accessor_hooks": server_accessor + client_accessor,
        "mapped_accessors": len(verified_pairs),
        "fingerprints_checked": len(observed),
    }


def eval_default_expr(fq, slot_name, ser_name, expr):
    if expr == "this.getMaxAirSupply()":
        return ("DefaultExpr::GetMaxAirSupply", ("virtual_air", None))
    if expr == "this.getDefaultDisplayOffset()":
        return ("DefaultExpr::GetDefaultDisplayOffset", ("virtual_display_offset", None))
    if expr in ("this.getDefaultItem()", "getDefaultItem()", "new ItemStack(this.getDefaultItem())"):
        return ("DefaultExpr::VirtualDefaultItem", ("virtual_item", None))
    if expr == "ItemStack.EMPTY":
        return ("DefaultExpr::Canonical(CanonicalId::EmptyStack)", ("fixed", "DefaultValue::Canonical(CanonicalId::EmptyStack)"))
    if expr == "List.of()":
        return ("DefaultExpr::Canonical(CanonicalId::EmptyParticleList)", ("fixed", "DefaultValue::Canonical(CanonicalId::EmptyParticleList)"))
    if expr == "DEFAULT_PARTICLE" and fq.endswith(".AreaEffectCloud"):
        return (
            "DefaultExpr::Canonical(CanonicalId::AreaEffectCloudDefaultParticle)",
            ("fixed", "DefaultValue::Canonical(CanonicalId::AreaEffectCloudDefaultParticle)"),
        )
    if expr in ("false", "true"):
        return (f"DefaultExpr::Bool({expr})", ("fixed", f"DefaultValue::Bool({expr})"))
    m_byte = re.fullmatch(r"\(byte\)(-?\d+)", expr)
    if m_byte:
        v = int(m_byte.group(1))
        return (f"DefaultExpr::Byte({v})", ("fixed", f"DefaultValue::Byte({v})"))
    m_long = re.fullmatch(r"(-?\d+)L", expr)
    if m_long:
        v = int(m_long.group(1))
        return (f"DefaultExpr::Long({v})", ("fixed", f"DefaultValue::Long({v})"))
    m_float = re.fullmatch(r"(-?\d+(?:\.\d+)?)F", expr)
    if m_float:
        v = m_float.group(1)
        if "." not in v:
            v += ".0"
        return (f"DefaultExpr::Float({v})", ("fixed", f"DefaultValue::Float({v})"))
    m_int = re.fullmatch(r"-?\d+", expr)
    if m_int:
        v = int(expr)
        return (f"DefaultExpr::Int({v})", ("fixed", f"DefaultValue::Int({v})"))
    if expr == '""':
        return ('DefaultExpr::Str("")', ("fixed", 'DefaultValue::Str("")'))
    if expr in ("Component.empty()", "CommonComponents.EMPTY"):
        return ("DefaultExpr::EmptyComponent", ("fixed", "DefaultValue::EmptyComponent"))
    if expr in ("Optional.empty()", "OptionalInt.empty()"):
        return ("DefaultExpr::OptEmpty", ("fixed", "DefaultValue::OptEmpty"))
    if expr == "Optional.of(DEFAULT_DESCRIPTION)" and fq.endswith(".Mannequin"):
        return (
            'DefaultExpr::OptTranslatableComponent("entity.minecraft.mannequin.label")',
            ("fixed", 'DefaultValue::OptTranslatableComponent("entity.minecraft.mannequin.label")'),
        )
    if expr == "Pose.STANDING":
        return ("DefaultExpr::Pose(0)", ("fixed", "DefaultValue::Pose(0)"))
    if expr == "DEFAULT_MAIN_HAND" and fq.endswith(".Avatar"):
        return ("DefaultExpr::HumanoidArm(1)", ("fixed", "DefaultValue::HumanoidArm(1)"))
    if expr == "DEFAULT_PROFILE" and fq.endswith(".Mannequin"):
        return ("DefaultExpr::DefaultProfile", ("fixed", "DefaultValue::DefaultProfile"))
    if expr == "BlockPos.ZERO":
        return ("DefaultExpr::BlockPos([0, 0, 0])", ("fixed", "DefaultValue::BlockPos([0, 0, 0])"))
    if expr == "new Vector3f()":
        return ("DefaultExpr::Vec3f([0.0, 0.0, 0.0])", ("fixed", "DefaultValue::Vec3f([0.0, 0.0, 0.0])"))
    if expr == "new Vector3f(1.0F, 1.0F, 1.0F)":
        return ("DefaultExpr::Vec3f([1.0, 1.0, 1.0])", ("fixed", "DefaultValue::Vec3f([1.0, 1.0, 1.0])"))
    if expr == "new Quaternionf()":
        return ("DefaultExpr::Quatf([0.0, 0.0, 0.0, 1.0])", ("fixed", "DefaultValue::Quatf([0.0, 0.0, 0.0, 1.0])"))
    if expr == "Blocks.AIR.defaultBlockState()":
        return ('DefaultExpr::BlockState("minecraft:air")', ("fixed", 'DefaultValue::BlockState("minecraft:air")'))
    if expr == "DEFAULT_BLOCK_STATE" and fq.endswith(".PrimedTnt"):
        return ('DefaultExpr::BlockState("minecraft:tnt")', ("fixed", 'DefaultValue::BlockState("minecraft:tnt")'))
    if expr == "DEFAULT_COLOR" and fq.endswith(".Cushion"):
        return ("DefaultExpr::DyeColor(0)", ("fixed", "DefaultValue::DyeColor(0)"))
    if expr == "DEFAULT_DIRECTION" and fq.endswith(".HangingEntity"):
        return ("DefaultExpr::Direction(3)", ("fixed", "DefaultValue::Direction(3)"))
    if expr == "DEFAULT_ATTACH_FACE" and fq.endswith(".Shulker"):
        return ("DefaultExpr::Direction(0)", ("fixed", "DefaultValue::Direction(0)"))
    if expr == "Display.BillboardConstraints.FIXED.getId()":
        return ("DefaultExpr::Byte(0)", ("fixed", "DefaultValue::Byte(0)"))
    if expr == "ItemDisplayContext.NONE.getId()":
        return ("DefaultExpr::Byte(0)", ("fixed", "DefaultValue::Byte(0)"))
    if expr == "EnderDragonPhase.HOVERING.getId()":
        return ("DefaultExpr::Int(10)", ("fixed", "DefaultValue::Int(10)"))
    if expr == "DEFAULT_COLLAR_COLOR.getId()" and (fq.endswith(".Cat") or fq.endswith(".Wolf")):
        return ("DefaultExpr::Int(14)", ("fixed", "DefaultValue::Int(14)"))
    if expr == "MushroomCow.Variant.DEFAULT.id":
        return ("DefaultExpr::Int(0)", ("fixed", "DefaultValue::Int(0)"))
    if expr == "Salmon.Variant.DEFAULT.id()":
        return ("DefaultExpr::Int(1)", ("fixed", "DefaultValue::Int(1)"))
    if expr == "DEFAULT_VARIANT.getPackedId()" and fq.endswith(".TropicalFish"):
        return ("DefaultExpr::Int(0)", ("fixed", "DefaultValue::Int(0)"))
    if expr == "Fox.Variant.DEFAULT.getId()":
        return ("DefaultExpr::Int(0)", ("fixed", "DefaultValue::Int(0)"))
    if expr == "Parrot.Variant.DEFAULT.id":
        return ("DefaultExpr::Int(0)", ("fixed", "DefaultValue::Int(0)"))
    if expr == "Rabbit.Variant.DEFAULT.id":
        return ("DefaultExpr::Int(0)", ("fixed", "DefaultValue::Int(0)"))
    if expr == "Armadillo.ArmadilloState.IDLE":
        return ("DefaultExpr::EnumId(0)", ("fixed", "DefaultValue::EnumId(0)"))
    if expr == "Sniffer.State.IDLING":
        return ("DefaultExpr::EnumId(0)", ("fixed", "DefaultValue::EnumId(0)"))
    if expr == "WeatheringCopper.WeatherState.UNAFFECTED":
        return ("DefaultExpr::EnumId(0)", ("fixed", "DefaultValue::EnumId(0)"))
    if expr == "CopperGolemState.IDLE":
        return ("DefaultExpr::EnumId(0)", ("fixed", "DefaultValue::EnumId(0)"))
    if expr == "createDefaultVillagerData()":
        return ("DefaultExpr::VillagerDefault", ("fixed", "DefaultValue::VillagerDefault"))
    if expr == "initializeZombieVillagerData(this.random)":
        return ("DefaultExpr::ZombieVillagerRandom", ("fixed", "DefaultValue::ZombieVillagerRandom"))
    armor_poses = {
        "DEFAULT_HEAD_POSE": "[0.0, 0.0, 0.0]",
        "DEFAULT_BODY_POSE": "[0.0, 0.0, 0.0]",
        "DEFAULT_LEFT_ARM_POSE": "[-10.0, 0.0, -10.0]",
        "DEFAULT_RIGHT_ARM_POSE": "[-15.0, 0.0, 10.0]",
        "DEFAULT_LEFT_LEG_POSE": "[-1.0, 0.0, -1.0]",
        "DEFAULT_RIGHT_LEG_POSE": "[1.0, 0.0, 1.0]",
    }
    if expr in armor_poses and fq.endswith(".ArmorStand"):
        arr = armor_poses[expr]
        return (f"DefaultExpr::Rotations({arr})", ("fixed", f"DefaultValue::Rotations({arr})"))
    registry_defaults = {
        "VariantUtils.getDefaultOrAny(this.registryAccess(), ChickenVariants.TEMPERATE)": "minecraft:chicken_variant/temperate",
        "chickenSoundVariants.get(ChickenSoundVariants.CLASSIC).or(chickenSoundVariants::getAny).orElseThrow()": "minecraft:chicken_sound_variant/classic",
        "VariantUtils.getDefaultOrAny(this.registryAccess(), CowVariants.TEMPERATE)": "minecraft:cow_variant/temperate",
        "cowSoundVariants.get(CowSoundVariants.CLASSIC).or(cowSoundVariants::getAny).orElseThrow()": "minecraft:cow_sound_variant/classic",
        "VariantUtils.getDefaultOrAny(this.registryAccess(), DEFAULT_VARIANT)": (
            "minecraft:cat_variant/black" if fq.endswith(".Cat") else
            "minecraft:frog_variant/temperate" if fq.endswith(".Frog") else None
        ),
        "catSoundVariants.get(CatSoundVariants.CLASSIC).or(catSoundVariants::getAny).orElseThrow()": "minecraft:cat_sound_variant/classic",
        "VariantUtils.getDefaultOrAny(this.registryAccess(), ZombieNautilusVariants.TEMPERATE)": "minecraft:zombie_nautilus_variant/temperate",
        "VariantUtils.getDefaultOrAny(this.registryAccess(), PigVariants.DEFAULT)": "minecraft:pig_variant/temperate",
        "pigSoundVariants.get(PigSoundVariants.CLASSIC).or(pigSoundVariants::getAny).orElseThrow()": "minecraft:pig_sound_variant/classic",
        "VariantUtils.getDefaultOrAny(this.registryAccess(), WolfVariants.DEFAULT)": "minecraft:wolf_variant/pale",
        "wolfSoundVariants.get(WolfSoundVariants.CLASSIC).or(wolfSoundVariants::getAny).orElseThrow()": "minecraft:wolf_sound_variant/classic",
    }
    if expr in registry_defaults and registry_defaults[expr] is not None:
        key = registry_defaults[expr]
        return (f'DefaultExpr::RegistryDefault("{key}")', ("fixed", f'DefaultValue::RegistryDefault("{key}")'))
    if expr == "VariantUtils.getAny(this.registryAccess(), Registries.PAINTING_VARIANT)":
        return (
            'DefaultExpr::RegistryAny("minecraft:painting_variant")',
            ("fixed", 'DefaultValue::RegistryAny("minecraft:painting_variant")'),
        )
    fail(f"unevaluable define(...) expression at {fq}.{slot_name} ({ser_name}): '{expr}'")


def classify_family(lineage):
    lin_set = set(lineage)
    if "net.minecraft.world.entity.boss.enderdragon.EnderDragon" in lin_set:
        return "Family::Dragon"
    if "net.minecraft.world.entity.Mob" in lin_set:
        return "Family::Mob"
    if "net.minecraft.world.entity.item.ItemEntity" in lin_set:
        return "Family::Item"
    if "net.minecraft.world.entity.ExperienceOrb" in lin_set:
        return "Family::Orb"
    if "net.minecraft.world.entity.projectile.arrow.ThrownTrident" in lin_set:
        return "Family::Trident"
    if "net.minecraft.world.entity.projectile.FireworkRocketEntity" in lin_set:
        return "Family::Rocket"
    if "net.minecraft.world.entity.projectile.FishingHook" in lin_set:
        return "Family::Hook"
    if "net.minecraft.world.entity.projectile.Projectile" in lin_set:
        return "Family::Projectile"
    if "net.minecraft.world.entity.item.PrimedTnt" in lin_set:
        return "Family::Tnt"
    if "net.minecraft.world.entity.item.FallingBlockEntity" in lin_set:
        return "Family::Falling"
    if "net.minecraft.world.entity.vehicle.boat.AbstractBoat" in lin_set:
        return "Family::Boat"
    if "net.minecraft.world.entity.vehicle.minecart.AbstractMinecart" in lin_set:
        return "Family::Cart"
    if "net.minecraft.world.entity.decoration.ArmorStand" in lin_set:
        return "Family::ArmorStand"
    if "net.minecraft.world.entity.decoration.ItemFrame" in lin_set:
        return "Family::ItemFrame"
    if "net.minecraft.world.entity.decoration.painting.Painting" in lin_set:
        return "Family::Painting"
    if "net.minecraft.world.entity.decoration.Cushion" in lin_set:
        return "Family::Cushion"
    if "net.minecraft.world.entity.decoration.LeashFenceKnotEntity" in lin_set:
        return "Family::Knot"
    if "net.minecraft.world.entity.projectile.EyeOfEnder" in lin_set:
        return "Family::EyeOfEnder"
    if "net.minecraft.world.entity.LightningBolt" in lin_set:
        return "Family::Bolt"
    if "net.minecraft.world.entity.boss.enderdragon.EndCrystal" in lin_set:
        return "Family::Crystal"
    if "net.minecraft.world.entity.projectile.EvokerFangs" in lin_set:
        return "Family::Fangs"
    if "net.minecraft.world.entity.OminousItemSpawner" in lin_set:
        return "Family::OminousSpawner"
    if "net.minecraft.world.entity.AreaEffectCloud" in lin_set:
        return "Family::Cloud"
    # Mannequins live as `Species::Mannequin` rows in the mob column, so every family reader looks there.
    if "net.minecraft.world.entity.decoration.Mannequin" in lin_set:
        return "Family::Mob"
    other_roots = {
        "net.minecraft.world.entity.Display",
        "net.minecraft.world.entity.Interaction",
        "net.minecraft.world.entity.Marker",
        "net.minecraft.world.entity.player.Player",
    }
    if lin_set & other_roots:
        return "Family::Other"
    fail(f"cannot classify Family for lineage {lineage}")


def rust_field_name(java_const):
    name = java_const.lower()
    return f"r#{name}" if name in RUST_KEYWORDS else name


def slot_struct_name(simple):
    return SLOT_STRUCT_OVERRIDES.get(simple, f"{simple}Slots")


def resolve_lineage_virtual(lineage, override_map, label):
    val = None
    for fq in lineage:
        if fq in override_map:
            val = override_map[fq]
    if val is None:
        fail(f"missing {label} resolution for lineage {lineage}")
    return val


def resolve_move_sim(lineage, move_sim_overrides):
    current = None
    for fq in lineage:
        if fq in move_sim_overrides:
            kind, mode = move_sim_overrides[fq]
            if kind == "Fixed":
                current = f"MoveSimRule::Fixed({mode})"
            elif kind == "IfDeadOrDying":
                if current is None or not current.startswith("MoveSimRule::Fixed("):
                    fail(f"IfDeadOrDying super rule is not Fixed for {fq}: {current}")
                super_mode = current[len("MoveSimRule::Fixed(") : -1]
                current = f"MoveSimRule::IfDeadOrDying {{ then: {mode}, otherwise: {super_mode} }}"
    if current is None:
        fail(f"missing MoveSimRule for lineage {lineage}")
    return current


def emit_rust(
    out_path,
    ordered_classes,
    all_cls,
    parent_of,
    slots_by_cls,
    defines_by_cls,
    kinds,
    lineages,
    air_overrides,
    display_offset_overrides,
    default_item_overrides,
    move_sim_overrides,
    interp_overrides,
    event_classes,
):
    cls_simple = {}
    for fq in ordered_classes:
        s = all_cls[fq]["simple"]
        if s in cls_simple.values():
            fail(f"duplicate simple class name '{s}' for {fq}")
        cls_simple[fq] = s

    # Build per-class slot metadata and verify every defineId has a matching define(...) and vice versa.
    class_slot_records = {}
    used_synced_types = set(["SyncedHeader", "Class", "Ancestor", "Accessor", "ForcedAccessor", "IdentityAccessor", "Identified"])
    forced_count = 0
    identity_count = 0
    total_declared_slots = 0

    for fq in ordered_classes:
        sdefs = slots_by_cls.get(fq, [])
        dcalls = defines_by_cls.get(fq, {})
        declared_names = {s["name"] for s in sdefs}
        defined_names = set(dcalls.keys())
        if declared_names != defined_names:
            fail(f"{fq}: defineId/define mismatch: declared={sorted(declared_names)} defined={sorted(defined_names)}")
        parent = parent_of.get(fq)
        # Compute wire start index for this class.
        anc_slots = 0
        cur = parent
        while cur is not None:
            anc_slots += len(slots_by_cls.get(cur, []))
            cur = parent_of.get(cur)
        recs = []
        for field_idx, s in enumerate(sdefs):
            wire_idx = anc_slots + field_idx
            sname = s["name"]
            ser_name = s["serializer_name"]
            ser_id = s["serializer_id"]
            rust_ty, eq_rule, extra_imports = SERIALIZER_SPEC[ser_name]
            used_synced_types.update(extra_imports)
            is_forced = (fq, sname) in FORCED_ACCESSORS
            if is_forced and eq_rule == "Identity":
                fail(f"{fq}.{sname}: identity slot cannot be forced")
            if is_forced:
                forced_count += 1
            if eq_rule == "Identity":
                identity_count += 1
            total_declared_slots += 1
            default_expr_rs, default_resolver = eval_default_expr(fq, sname, ser_name, dcalls[sname])
            if fq == "net.minecraft.world.entity.Entity":
                if sname not in BASE_STORAGE_FIELDS:
                    fail(f"Entity.{sname} missing from BASE_STORAGE_FIELDS")
                skind, sfield = BASE_STORAGE_FIELDS[sname]
                storage_rs = f"Storage::{skind}({skind}Field::{sfield})"
            else:
                storage_rs = f"Storage::Class(ClassId::{cls_simple[fq]}, {field_idx})"
            recs.append({
                "index": wire_idx,
                "field_idx": field_idx,
                "declaring_fq": fq,
                "declaring_simple": cls_simple[fq],
                "name": sname,
                "rust_field": rust_field_name(sname),
                "serializer_name": ser_name,
                "serializer_id": ser_id,
                "rust_ty": rust_ty,
                "eq_rule": eq_rule,
                "storage_rs": storage_rs,
                "forced": is_forced,
                "default_expr_rs": default_expr_rs,
                "default_resolver": default_resolver,
            })
        class_slot_records[fq] = (anc_slots, recs)

    # Index onSyncedDataUpdated hooks by (attached_class_fq, slot_name).
    hooks_by_class = {}
    for src_fq, entries in ON_SYNCED_DATA_UPDATED_MAP.items():
        attach_fq = CLIENT_CLASS_ATTACH.get(src_fq, src_fq)
        hooks_by_class.setdefault(attach_fq, []).extend(entries)

    # Compute per-concrete-kind layouts, resolved defaults, and lineage-ordered effects.
    kind_layouts = []
    max_index_seen = 0
    for k in kinds:
        lin = lineages[k["fq"]]
        slots_out = []
        defaults_out = []
        for c in lin:
            _, recs = class_slot_records[c]
            for r in recs:
                slots_out.append(dict(r))
                res_kind, res_val = r["default_resolver"]
                if res_kind == "fixed":
                    defaults_out.append(res_val)
                elif res_kind == "virtual_air":
                    air = resolve_lineage_virtual(lin, air_overrides, "getMaxAirSupply")
                    defaults_out.append(f"DefaultValue::Int({air})")
                elif res_kind == "virtual_display_offset":
                    off = resolve_lineage_virtual(lin, display_offset_overrides, "getDefaultDisplayOffset")
                    defaults_out.append(f"DefaultValue::Int({off})")
                elif res_kind == "virtual_item":
                    item_id = resolve_lineage_virtual(lin, default_item_overrides, "getDefaultItem")
                    defaults_out.append(f'DefaultValue::FreshItem("{item_id}")')
                else:
                    fail(f"unknown default resolver {res_kind}")
        if not slots_out:
            fail(f"{k['id']}: concrete kind has zero slots")
        max_idx = len(slots_out) - 1
        if max_idx > MAX_ALLOWED_INDEX:
            fail(f"{k['id']}: max slot index {max_idx} >= 72")
        if max_idx > max_index_seen:
            max_index_seen = max_idx
        for i, s in enumerate(slots_out):
            if s["index"] != i:
                fail(f"{k['id']}: slot index discontinuity at {i} (got {s['index']})")
            s["on_set"] = []
            s["on_assign"] = []
            s["consumers"] = []
        # Attach effects in superclass-first lineage order.
        for c in lin:
            for slot_name, on_set, on_assign, consumer in hooks_by_class.get(c, []):
                matches = [s for s in slots_out if s["name"] == slot_name]
                if not matches:
                    fail(f"{k['id']} ({c}): hook references missing slot '{slot_name}'")
                target = matches[-1]
                for e in on_set:
                    if e not in target["on_set"]:
                        target["on_set"].append(e)
                for e in on_assign:
                    if e not in target["on_assign"]:
                        target["on_assign"].append(e)
                if consumer not in target["consumers"]:
                    target["consumers"].append(consumer)
        for s in slots_out:
            if not s["consumers"]:
                s["consumers"].append(("Live", None))
        family = classify_family(lin)
        move_sim_rs = resolve_move_sim(lin, move_sim_overrides)
        interp_rs = resolve_lineage_virtual(lin, interp_overrides, "createInterpolationHandler")
        event_chain = [cls_simple[c] for c in lin if c in event_classes]
        kind_layouts.append({
            "kind": k,
            "lineage": lin,
            "family": family,
            "move_sim": move_sim_rs,
            "interp": interp_rs,
            "event_chain": event_chain,
            "slots": slots_out,
            "defaults": defaults_out,
            "is_living": "net.minecraft.world.entity.LivingEntity" in lin,
            "is_mob": "net.minecraft.world.entity.Mob" in lin,
            "is_player": "net.minecraft.world.entity.player.Player" in lin,
            "has_class_slots": len(slots_out) > 8,
        })

    # Attach class-level own effects onto class_slot_records for CLASSES table.
    for fq in ordered_classes:
        _, recs = class_slot_records[fq]
        for r in recs:
            r["on_set"] = []
            r["on_assign"] = []
            r["consumers"] = []
        for slot_name, on_set, on_assign, consumer in hooks_by_class.get(fq, []):
            for r in recs:
                if r["name"] == slot_name:
                    for e in on_set:
                        if e not in r["on_set"]:
                            r["on_set"].append(e)
                    for e in on_assign:
                        if e not in r["on_assign"]:
                            r["on_assign"].append(e)
                    if consumer not in r["consumers"]:
                        r["consumers"].append(consumer)
        for r in recs:
            if not r["consumers"]:
                r["consumers"].append(("Live", None))

    def fmt_effects(effs):
        if not effs:
            return "&[]"
        return "&[" + ", ".join(f"EffectId::{e}" for e in effs) + "]"

    def fmt_consumers(cons):
        parts = []
        for kind, val in cons:
            if kind == "Live":
                parts.append("Consumer::Live")
            elif kind == "Immediate":
                parts.append(f"Consumer::Immediate(EffectId::{val})")
            elif kind == "Latched":
                parts.append(f"Consumer::Latched(LatchId::{val})")
            else:
                fail(f"unknown consumer kind {kind}")
        return "&[" + ", ".join(parts) + "]"

    def fmt_slot_spec(r):
        return (
            "SlotSpec { "
            f"index: {r['index']}, "
            f"declaring: ClassId::{r['declaring_simple']}, "
            f"serializer: {r['serializer_id']}, "
            f"default: {r['default_expr_rs']}, "
            f"eq: EqRule::{r['eq_rule']}, "
            f"storage: {r['storage_rs']}, "
            f"forced: {'true' if r['forced'] else 'false'}, "
            f"on_set: {fmt_effects(r['on_set'])}, "
            f"on_assign: {fmt_effects(r['on_assign'])}, "
            f"consumers: {fmt_consumers(r['consumers'])} "
            "}"
        )

    lines = []
    lines.append("// Generated by tools/generate_entity_classes.py from Minecraft 26.3 sources; do not edit by hand.")
    lines.append("")
    lines.append("use mod_api::EntityTypeKey;")
    lines.append("use mod_api::__private::entity_types;")
    lines.append("use super::family::Family;")
    lines.append("use super::riding::authority::{MoveSim, MoveSimRule};")
    imported_synced = sorted(used_synced_types)
    lines.append("use super::synced::types::{")
    for name in imported_synced:
        lines.append(f"    {name},")
    lines.append("};")
    lines.append("")
    lines.append(f"pub const KIND_COUNT: usize = {len(kinds)};")
    lines.append(f"pub const CLASS_COUNT: usize = {len(ordered_classes)};")
    lines.append(f"pub const SLOT_COUNT: usize = {total_declared_slots};")
    lines.append(f"pub const MAX_INDEX: u8 = {max_index_seen};")
    lines.append(f"pub const FORCED_SLOT_COUNT: usize = {forced_count};")
    lines.append(f"pub const IDENTITY_SLOT_COUNT: usize = {identity_count};")
    lines.append("")
    lines.append("const _: () = assert!(KIND_COUNT == entity_types::VANILLA_NAMES.len());")
    lines.append("const _: () = assert!(MAX_INDEX < 72);")
    lines.append("const _: () = assert!(core::mem::size_of::<SyncedHeader>() == 8);")
    lines.append("const _: () = assert!(FORCED_SLOT_COUNT == 2);")
    lines.append("")

    # Schema enums and structs.
    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]")
    lines.append("#[repr(u16)]")
    lines.append("pub enum ClassId {")
    for idx, fq in enumerate(ordered_classes):
        lines.append(f"    {cls_simple[fq]} = {idx},")
    lines.append("}")
    lines.append("")
    lines.append("impl ClassId {")
    lines.append("    pub const COUNT: usize = CLASS_COUNT;")
    lines.append("    pub const fn index(self) -> usize {")
    lines.append("        self as usize")
    lines.append("    }")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum BaseField {")
    for f in ["SharedFlags", "Air", "NameVisible", "Silent", "NoGravity", "Pose", "TicksFrozen"]:
        lines.append(f"    {f},")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum ColdField {")
    lines.append("    CustomName,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum EqRule {")
    lines.append("    Equals,")
    lines.append("    Identity,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum Storage {")
    lines.append("    Base(BaseField),")
    lines.append("    Cold(ColdField),")
    lines.append("    Class(ClassId, u16),")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum CanonicalId {")
    lines.append("    EmptyStack,")
    lines.append("    AreaEffectCloudDefaultParticle,")
    lines.append("    EmptyParticleList,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum EffectId {")
    for eff in EFFECT_VARIANTS:
        lines.append(f"    {eff},")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum LatchId {")
    for lat in LATCH_VARIANTS:
        lines.append(f"    {lat},")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum Consumer {")
    lines.append("    Live,")
    lines.append("    Immediate(EffectId),")
    lines.append("    Latched(LatchId),")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]")
    lines.append("pub enum InterpRule {")
    lines.append("    NoOp,")
    lines.append("    Stepped,")
    lines.append("    Linear { steps: u8 },")
    lines.append("    MinecartLinearOrExperimental,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub enum DefaultExpr {")
    lines.append("    Byte(i8),")
    lines.append("    Int(i32),")
    lines.append("    Long(i64),")
    lines.append("    Float(f32),")
    lines.append("    Bool(bool),")
    lines.append("    Str(&'static str),")
    lines.append("    EmptyComponent,")
    lines.append("    OptEmpty,")
    lines.append("    OptTranslatableComponent(&'static str),")
    lines.append("    Pose(u8),")
    lines.append("    HumanoidArm(u8),")
    lines.append("    Direction(u8),")
    lines.append("    DyeColor(u8),")
    lines.append("    EnumId(u8),")
    lines.append("    BlockPos([i32; 3]),")
    lines.append("    Rotations([f32; 3]),")
    lines.append("    Vec3f([f32; 3]),")
    lines.append("    Quatf([f32; 4]),")
    lines.append("    BlockState(&'static str),")
    lines.append("    DefaultProfile,")
    lines.append("    VillagerDefault,")
    lines.append("    ZombieVillagerRandom,")
    lines.append("    Canonical(CanonicalId),")
    lines.append("    RegistryDefault(&'static str),")
    lines.append("    RegistryAny(&'static str),")
    lines.append("    GetMaxAirSupply,")
    lines.append("    GetDefaultDisplayOffset,")
    lines.append("    VirtualDefaultItem,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub enum DefaultValue {")
    lines.append("    Byte(i8),")
    lines.append("    Int(i32),")
    lines.append("    Long(i64),")
    lines.append("    Float(f32),")
    lines.append("    Bool(bool),")
    lines.append("    Str(&'static str),")
    lines.append("    EmptyComponent,")
    lines.append("    OptEmpty,")
    lines.append("    OptTranslatableComponent(&'static str),")
    lines.append("    Pose(u8),")
    lines.append("    HumanoidArm(u8),")
    lines.append("    Direction(u8),")
    lines.append("    DyeColor(u8),")
    lines.append("    EnumId(u8),")
    lines.append("    BlockPos([i32; 3]),")
    lines.append("    Rotations([f32; 3]),")
    lines.append("    Vec3f([f32; 3]),")
    lines.append("    Quatf([f32; 4]),")
    lines.append("    BlockState(&'static str),")
    lines.append("    DefaultProfile,")
    lines.append("    VillagerDefault,")
    lines.append("    ZombieVillagerRandom,")
    lines.append("    Canonical(CanonicalId),")
    lines.append("    FreshItem(&'static str),")
    lines.append("    RegistryDefault(&'static str),")
    lines.append("    RegistryAny(&'static str),")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub struct SlotSpec {")
    lines.append("    pub index: u8,")
    lines.append("    pub declaring: ClassId,")
    lines.append("    pub serializer: i32,")
    lines.append("    pub default: DefaultExpr,")
    lines.append("    pub eq: EqRule,")
    lines.append("    pub storage: Storage,")
    lines.append("    pub forced: bool,")
    lines.append("    pub on_set: &'static [EffectId],")
    lines.append("    pub on_assign: &'static [EffectId],")
    lines.append("    pub consumers: &'static [Consumer],")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub struct ClassSpec {")
    lines.append("    pub id: ClassId,")
    lines.append("    pub java: &'static str,")
    lines.append("    pub parent: Option<ClassId>,")
    lines.append("    pub first: u8,")
    lines.append("    pub slots: &'static [SlotSpec],")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub struct Layout {")
    lines.append("    pub slots: &'static [SlotSpec],")
    lines.append("    pub defaults: &'static [DefaultValue],")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq)]")
    lines.append("pub struct TrackingSpec {")
    lines.append("    pub id: &'static str,")
    lines.append("    pub tracking_range: u8,")
    lines.append("    pub update_interval: u32,")
    lines.append("    pub sends_velocity_updates: bool,")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq)]")
    lines.append("pub struct ClassTraits {")
    lines.append("    pub move_sim: MoveSimRule,")
    lines.append("    pub interp: InterpRule,")
    lines.append("    pub tracking_range: u8,")
    lines.append("    pub update_interval: u32,")
    lines.append("    pub sends_velocity_updates: bool,")
    lines.append("    pub is_living: bool,")
    lines.append("    pub is_mob: bool,")
    lines.append("    pub is_player: bool,")
    lines.append("    pub has_class_slots: bool,")
    lines.append("    pub event_chain: &'static [ClassId],")
    lines.append("}")
    lines.append("")

    lines.append("#[derive(Clone, Copy, Debug, PartialEq)]")
    lines.append("pub struct KindSpec {")
    lines.append("    pub kind: EntityTypeKey,")
    lines.append("    pub id: &'static str,")
    lines.append("    pub family: Family,")
    lines.append("    pub lineage: &'static [ClassId],")
    lines.append("    pub layout: &'static Layout,")
    lines.append("    pub traits: ClassTraits,")
    lines.append("}")
    lines.append("")

    lines.append("impl KindSpec {")
    lines.append("    pub fn has_class(&self, class: ClassId) -> bool {")
    lines.append("        self.lineage.contains(&class)")
    lines.append("    }")
    lines.append("}")
    lines.append("")

    # FAMILY_OF and TRACKING tables.
    lines.append("pub const FAMILY_OF: [Family; KIND_COUNT] = [")
    for kl in kind_layouts:
        lines.append(f"    {kl['family']},")
    lines.append("];")
    lines.append("")

    lines.append("pub const TRACKING: [TrackingSpec; KIND_COUNT] = [")
    for kl in kind_layouts:
        k = kl["kind"]
        svu = "true" if k["sends_velocity_updates"] else "false"
        lines.append(
            f'    TrackingSpec {{ id: "{k["id"]}", tracking_range: {k["tracking_range"]}, '
            f'update_interval: {k["update_interval"]}, sends_velocity_updates: {svu} }},'
        )
    lines.append("];")
    lines.append("")

    # Class marker structs, Class impls, Ancestor impls, and typed Accessor / ForcedAccessor / IdentityAccessor constants.
    for fq in ordered_classes:
        s = cls_simple[fq]
        marker = f"{s}C"
        lines.append(f"pub struct {marker};")
        lines.append(f"impl Class for {marker} {{ const ID: ClassId = ClassId::{s}; }}")
    lines.append("")

    for fq in ordered_classes:
        lin = []
        cur = fq
        while cur is not None:
            lin.append(cur)
            cur = parent_of.get(cur)
        sub_marker = f"{cls_simple[fq]}C"
        for anc in reversed(lin):
            anc_marker = f"{cls_simple[anc]}C"
            lines.append(f"impl Ancestor<{sub_marker}> for {anc_marker} {{}}")
    lines.append("")

    for fq in ordered_classes:
        _, recs = class_slot_records[fq]
        if not recs:
            continue
        marker = f"{cls_simple[fq]}C"
        lines.append(f"impl {marker} {{")
        for r in recs:
            if r["eq_rule"] == "Identity":
                acc_ty = f"IdentityAccessor<{r['rust_ty']}, Self>"
                ctor = f"IdentityAccessor::new({r['index']}, {r['serializer_id']})"
            elif r["forced"]:
                acc_ty = f"ForcedAccessor<{r['rust_ty']}, Self>"
                ctor = f"ForcedAccessor::new({r['index']}, {r['serializer_id']})"
            else:
                acc_ty = f"Accessor<{r['rust_ty']}, Self>"
                ctor = f"Accessor::new({r['index']}, {r['serializer_id']})"
            lines.append(f"    pub const {r['name']}: {acc_ty} = {ctor};")
        lines.append("}")
    lines.append("")

    # Per-class typed ClassSlots structs (for every non-Entity class defining slots >= 8).
    emitted_slot_structs = set()
    for fq in ordered_classes:
        if fq == "net.minecraft.world.entity.Entity":
            continue
        first_idx, recs = class_slot_records[fq]
        if not recs:
            continue
        sname = slot_struct_name(cls_simple[fq])
        emitted_slot_structs.add(sname)
        lines.append("#[derive(Clone, Debug)]")
        lines.append(f"pub struct {sname} {{")
        for r in recs:
            fty = f"Identified<{r['rust_ty']}>" if r["eq_rule"] == "Identity" else r["rust_ty"]
            lines.append(f"    pub {r['rust_field']}: {fty},")
        lines.append("}")
        lines.append(f"impl {sname} {{")
        lines.append(f"    pub const CLASS: ClassId = ClassId::{cls_simple[fq]};")
        lines.append(f"    pub const FIRST_INDEX: u8 = {first_idx};")
        lines.append(f"    pub const SLOT_COUNT: u8 = {len(recs)};")
        lines.append("}")
    lines.append("")

    # Inline-header synced bundles for core families and footprint assertions.
    for bname, fields in SYNCED_BUNDLES:
        for _, ftype in fields:
            if ftype not in emitted_slot_structs:
                fail(f"bundle {bname} references missing slots struct {ftype}")
        lines.append("#[derive(Clone, Debug)]")
        lines.append(f"pub struct {bname} {{")
        lines.append("    pub header: SyncedHeader,")
        for fname, ftype in fields:
            lines.append(f"    pub {fname}: {ftype},")
        lines.append("}")
        lines.append(f"const _: () = assert!(core::mem::size_of::<{bname}>() >= core::mem::size_of::<SyncedHeader>());")
    lines.append("")

    # CLASSES static table.
    lines.append("pub static CLASSES: [ClassSpec; CLASS_COUNT] = [")
    for fq in ordered_classes:
        s = cls_simple[fq]
        parent = parent_of.get(fq)
        parent_rs = f"Some(ClassId::{cls_simple[parent]})" if parent is not None else "None"
        first_idx, recs = class_slot_records[fq]
        lines.append("    ClassSpec {")
        lines.append(f"        id: ClassId::{s},")
        lines.append(f'        java: "{fq}",')
        lines.append(f"        parent: {parent_rs},")
        lines.append(f"        first: {first_idx},")
        if not recs:
            lines.append("        slots: &[],")
        else:
            lines.append("        slots: &[")
            for r in recs:
                lines.append(f"            {fmt_slot_spec(r)},")
            lines.append("        ],")
        lines.append("    },")
    lines.append("];")
    lines.append("")

    # Per-concrete-kind Layout statics.
    for kl in kind_layouts:
        cname = kl["kind"]["const_name"]
        lines.append(f"static LAYOUT_{cname}: Layout = Layout {{")
        lines.append("    slots: &[")
        for s in kl["slots"]:
            lines.append(f"        {fmt_slot_spec(s)},")
        lines.append("    ],")
        lines.append("    defaults: &[")
        for d in kl["defaults"]:
            lines.append(f"        {d},")
        lines.append("    ],")
        lines.append("};")
    lines.append("")

    # KINDS static table.
    lines.append("pub static KINDS: [KindSpec; KIND_COUNT] = [")
    for kl in kind_layouts:
        k = kl["kind"]
        cname = k["const_name"]
        lin_rs = ", ".join(f"ClassId::{cls_simple[c]}" for c in kl["lineage"])
        ev_rs = ", ".join(f"ClassId::{c}" for c in kl["event_chain"])
        lines.append("    KindSpec {")
        lines.append(f"        kind: entity_types::{cname},")
        lines.append(f'        id: "{k["id"]}",')
        lines.append(f"        family: {kl['family']},")
        lines.append(f"        lineage: &[{lin_rs}],")
        lines.append(f"        layout: &LAYOUT_{cname},")
        lines.append("        traits: ClassTraits {")
        lines.append(f"            move_sim: {kl['move_sim']},")
        lines.append(f"            interp: {kl['interp']},")
        lines.append(f"            tracking_range: {k['tracking_range']},")
        lines.append(f"            update_interval: {k['update_interval']},")
        lines.append(f"            sends_velocity_updates: {'true' if k['sends_velocity_updates'] else 'false'},")
        lines.append(f"            is_living: {'true' if kl['is_living'] else 'false'},")
        lines.append(f"            is_mob: {'true' if kl['is_mob'] else 'false'},")
        lines.append(f"            is_player: {'true' if kl['is_player'] else 'false'},")
        lines.append(f"            has_class_slots: {'true' if kl['has_class_slots'] else 'false'},")
        lines.append(f"            event_chain: &[{ev_rs}],")
        lines.append("        },")
        lines.append("    },")
    lines.append("];")
    lines.append("")

    lines.append("pub fn kind_spec(kind: EntityTypeKey) -> Option<&'static KindSpec> {")
    lines.append("    let idx = u32::from(&kind) as usize;")
    lines.append("    KINDS.get(idx)")
    lines.append("}")
    lines.append("")

    lines.append("pub fn class_spec(id: ClassId) -> &'static ClassSpec {")
    lines.append("    &CLASSES[id.index()]")
    lines.append("}")
    lines.append("")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(lines))

    return {
        "kinds": len(kinds),
        "classes": len(ordered_classes),
        "slot_classes": len(emitted_slot_structs) + 1,
        "slots": total_declared_slots,
        "max_index": max_index_seen,
        "forced_slots": forced_count,
        "identity_slots": identity_count,
        "imported_synced": imported_synced,
    }


def main():
    parser = argparse.ArgumentParser(description="Generate K13 concrete entity class schema from Minecraft 26.3 sources.")
    parser.add_argument("--client-sources", type=Path, default=DEFAULT_CLIENT)
    parser.add_argument("--server-sources", type=Path, default=DEFAULT_SERVER)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = parser.parse_args()

    if not args.client_sources.is_dir():
        fail(f"missing client sources directory: {args.client_sources}")
    if not args.server_sources.is_dir():
        fail(f"missing server sources directory: {args.server_sources}")

    serializers = parse_serializers(args.client_sources)
    all_cls = parse_java_classes(args.client_sources / "world/entity")
    resolve_type = build_type_resolver(all_cls)
    parent_of = {
        fq: resolve_type(info["extends_raw"], info["pkg"], info["imports"], info["wildcards"])
        for fq, info in all_cls.items()
    }

    kinds = parse_entity_types(args.client_sources, resolve_type)
    verify_vanilla_types_order(kinds)
    forced_stats = verify_forced_sets([args.client_sources, args.server_sources])
    hook_stats = verify_on_synced_data_updated(args.client_sources, args.server_sources)

    slots_by_cls = parse_define_ids(all_cls, serializers)
    defines_by_cls = parse_define_calls(all_cls)
    air_overrides = parse_virtual_int_method(all_cls, "getMaxAirSupply")
    display_offset_overrides = parse_virtual_int_method(all_cls, "getDefaultDisplayOffset")
    default_item_overrides = parse_default_item_overrides(all_cls)
    move_sim_overrides = parse_move_sim_overrides(all_cls)
    interp_overrides = parse_interp_overrides(all_cls)
    event_classes = parse_handle_entity_event_classes(all_cls)

    lineages = {}
    used_classes = set()
    for k in kinds:
        lin = []
        cur = k["fq"]
        while cur is not None:
            lin.append(cur)
            cur = parent_of.get(cur)
        lin.reverse()
        if lin[0] != "net.minecraft.world.entity.Entity":
            fail(f"{k['id']}: lineage does not root at Entity: {lin}")
        lineages[k["fq"]] = lin
        used_classes.update(lin)

    # Order classes topologically (superclasses before subclasses, deterministic tie-break by fq).
    ordered_classes = []
    visited = set()

    def visit(fq):
        if fq in visited:
            return
        p = parent_of.get(fq)
        if p is not None and p in used_classes:
            visit(p)
        visited.add(fq)
        ordered_classes.append(fq)

    for fq in sorted(used_classes):
        visit(fq)

    unused_slot_classes = sorted(set(slots_by_cls) - used_classes)
    if unused_slot_classes:
        fail(f"slot-defining class(es) not reachable from EntityTypes: {unused_slot_classes}")

    stats = emit_rust(
        args.out,
        ordered_classes,
        all_cls,
        parent_of,
        slots_by_cls,
        defines_by_cls,
        kinds,
        lineages,
        air_overrides,
        display_offset_overrides,
        default_item_overrides,
        move_sim_overrides,
        interp_overrides,
        event_classes,
    )
    print(
        f"generated {args.out}: kinds={stats['kinds']} classes={stats['classes']} "
        f"(slot_classes={stats['slot_classes']}) slots={stats['slots']} "
        f"max_index={stats['max_index']} forced={stats['forced_slots']} "
        f"identity={stats['identity_slots']} "
        f"hooks={hook_stats['hook_classes']}(server={hook_stats['server_hooks']} "
        f"[accessor={hook_stats['server_accessor_hooks']}], client={hook_stats['client_hooks']} "
        f"[accessor={hook_stats['client_accessor_hooks']}], total={hook_stats['hook_bodies_checked']}/"
        f"{hook_stats['fingerprints_checked']} sha256, {hook_stats['mapped_accessors']} accessors) "
        f"forced_scan={forced_stats['forced_accessors']}({forced_stats['forced_calls']} calls/"
        f"{forced_stats['scanned_set_calls']} total set calls across "
        f"{forced_stats['matched_files']}/{forced_stats['scanned_files']} files)"
    )


if __name__ == "__main__":
    main()
