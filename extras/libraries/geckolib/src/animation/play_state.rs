//! Controller play-state enum matching GeckoLib 26.3's `PlayState`.

/// Whether an `AnimationController` should continue, pause, or stop its current animation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlayState {
    /// Play or continue the current animation.
    Continue,
    /// Freeze the animation at its current timeline position.
    Pause,
    /// Stop the current animation and transition back to rest.
    #[default]
    Stop,
}
