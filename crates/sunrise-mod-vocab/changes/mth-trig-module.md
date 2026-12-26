# `mod_api::mth` replaces `java_math::mth_sin` and `java_math::mth_cos`

`mod_api::mth` exposes vanilla `net.minecraft.util.Mth` table-driven trigonometry and angle constants (`sin`, `cos`, `atan2`, `DEG_TO_RAD`, `RAD_TO_DEG`) over `sunrise_core::geometry::trig` (the shared 65,536-entry `Mth.SIN` float sine table and 257-entry `Mth.ASIN_TAB`/`Mth.COS_TAB` tables).

`mod_api::java_math::mth_sin` and `mod_api::java_math::mth_cos` are removed; replace them with `mod_api::mth::sin` and `mod_api::mth::cos`.
