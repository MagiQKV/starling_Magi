#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Transform only a selected registered humanoid pose, before species animation.
    pub(in crate::game) fn native_arm_pose_transform(
        &self,
        lp: &crate::game::ClientTurn,
        pose: mod_api::CustomArmPose,
        humanoid: &mod_api::HumanoidRenderState<'_>,
        right_arm: bool,
        angles: &mut mod_api::ArmAngles,
    ) {
        self.fire_arm_pose_transform(lp, pose, humanoid, right_arm, angles);
    }
}
