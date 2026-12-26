//! What a DualSense's adaptive triggers do for a [`TriggerFeel`] (docs/controllers.md "Adaptive
//! triggers" for the choices). Only the pad's official modes: Nielk1's notes warn the others may
//! leave the firmware.
use crate::gamepad::{Button, PadSettings, TriggerFeel, TriggerIntensity};
use sunrise_dualsense::{TRIGGER_OFF, TriggerEffect, trigger};

/// The effect, for a trigger that presses its action at `threshold` (0..1) of its travel,
/// scaled by `intensity` (PS5-style Off / Weak / Medium / Strong).
pub(crate) fn effect(
    feel: TriggerFeel,
    threshold: f32,
    intensity: TriggerIntensity,
) -> TriggerEffect {
    if intensity == TriggerIntensity::Off {
        return TRIGGER_OFF;
    }
    // The zone (of ten along the travel) where the action presses: a catch gives way there,
    // so the click and the shot coincide.
    let press = ((threshold.clamp(0.0, 1.0) * 10.0) as u8).clamp(3, 8);
    let catch_start = (press - 2).max(2);
    match feel {
        TriggerFeel::Free => TRIGGER_OFF,
        TriggerFeel::Draw(charge) => {
            let c = charge.clamp(0.0, 1.0);
            let (start, lo, hi) = match intensity {
                TriggerIntensity::Off => return TRIGGER_OFF,
                TriggerIntensity::Weak => (2, 1.0, 4.0),
                TriggerIntensity::Medium => (2, 2.0, 7.0),
                TriggerIntensity::Strong => (1, 3.0, 8.0),
            };
            trigger::feedback(start, (lo + (hi - lo) * c).round() as u8)
        }
        TriggerFeel::Click => {
            let strength = match intensity {
                TriggerIntensity::Off => return TRIGGER_OFF,
                TriggerIntensity::Weak => 6,
                TriggerIntensity::Medium | TriggerIntensity::Strong => 8,
            };
            trigger::weapon(catch_start, press, strength)
        }
        TriggerFeel::Boost => {
            let strength = match intensity {
                TriggerIntensity::Off => return TRIGGER_OFF,
                TriggerIntensity::Weak => 3,
                TriggerIntensity::Medium => 5,
                TriggerIntensity::Strong => 6,
            };
            trigger::weapon(catch_start, press, strength)
        }
        TriggerFeel::Brace => match intensity {
            TriggerIntensity::Off => TRIGGER_OFF,
            TriggerIntensity::Weak => trigger::feedback(2, 2),
            TriggerIntensity::Medium => trigger::feedback(2, 3),
            TriggerIntensity::Strong => trigger::feedback(2, 5),
        },
        TriggerFeel::Locked => match intensity {
            TriggerIntensity::Off => TRIGGER_OFF,
            TriggerIntensity::Weak => trigger::feedback(1, 6),
            TriggerIntensity::Medium | TriggerIntensity::Strong => trigger::feedback(1, 8),
        },
        TriggerFeel::Texture(hardness) if hardness > 0.0 => {
            let base = (1.0 + 1.6 * hardness.sqrt()).round().clamp(1.0, 5.0);
            let amplitude = match intensity {
                TriggerIntensity::Off => return TRIGGER_OFF,
                TriggerIntensity::Weak => (base - 1.0).clamp(1.0, 3.0),
                TriggerIntensity::Medium => base,
                TriggerIntensity::Strong => (base + 1.0).clamp(2.0, 6.0),
            };
            // Sand and dirt a fine 40 Hz grit; stone 30; wood, deepslate and ores 20;
            // obsidian a 10 Hz chisel.
            let hertz = match hardness {
                h if h < 1.0 => 40,
                h if h < 2.0 => 30,
                h if h < 5.0 => 20,
                _ => 10,
            };
            trigger::vibration(1, amplitude as u8, hertz)
        }
        TriggerFeel::Texture(_) => TRIGGER_OFF,
    }
}

/// The left and right triggers' effects: each feels the action bound to it, `key.use` or
/// `key.attack`.
pub(crate) fn effects(
    settings: &PadSettings,
    using: TriggerFeel,
    attacking: TriggerFeel,
) -> [TriggerEffect; 2] {
    [Button::LeftTrigger, Button::RightTrigger].map(|button| {
        let actions = settings.actions_of(button);
        let feel = if settings.adaptive_triggers == TriggerIntensity::Off {
            TriggerFeel::Free
        } else if actions.contains(&"key.use") {
            using
        } else if actions.contains(&"key.attack") {
            attacking
        } else {
            TriggerFeel::Free
        };
        effect(feel, settings.trigger_threshold, settings.adaptive_triggers)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_feel_their_action() {
        let mut s = PadSettings::default();
        assert_eq!(s.adaptive_triggers, TriggerIntensity::Medium);
        // Use is LT, attack RT by default (Medium intensity).
        let [left, right] = effects(&s, TriggerFeel::Draw(1.0), TriggerFeel::Texture(1.5));
        assert_eq!(left, trigger::feedback(2, 7));
        assert_eq!(right, trigger::vibration(1, 3, 30));
        assert_eq!(
            effects(&s, TriggerFeel::Draw(0.0), TriggerFeel::Free),
            [trigger::feedback(2, 2), TRIGGER_OFF]
        );
        // The catch gives way in the zone where the default threshold (0.4) presses: weapon
        // 0x25, zones 2 and 4, strength 8 (stored 7) or 5 (stored 4) at Medium.
        let catch = |strength| [0x25, 0x14, 0x00, strength, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            effect(TriggerFeel::Click, 0.4, TriggerIntensity::Medium),
            catch(7)
        );
        assert_eq!(
            effect(TriggerFeel::Boost, 0.4, TriggerIntensity::Medium),
            catch(4)
        );
        // A deeper threshold moves it: zones 5 and 7.
        assert_eq!(
            effect(TriggerFeel::Click, 0.7, TriggerIntensity::Medium)[1..3],
            [0xa0, 0x00]
        );
        assert_eq!(
            effect(TriggerFeel::Click, 0.1, TriggerIntensity::Medium),
            trigger::weapon(2, 3, 8)
        );
        assert_eq!(
            effect(TriggerFeel::Brace, 0.4, TriggerIntensity::Medium),
            trigger::feedback(2, 3)
        );
        assert_eq!(
            effect(TriggerFeel::Locked, 0.4, TriggerIntensity::Medium),
            trigger::feedback(1, 8)
        );
        // Strong is a moderate step up; Weak softens it.
        assert_eq!(
            effect(TriggerFeel::Draw(1.0), 0.4, TriggerIntensity::Strong),
            trigger::feedback(1, 8)
        );
        assert_eq!(
            effect(TriggerFeel::Draw(1.0), 0.4, TriggerIntensity::Weak),
            trigger::feedback(2, 4)
        );
        assert_eq!(
            effect(TriggerFeel::Brace, 0.4, TriggerIntensity::Strong),
            trigger::feedback(2, 5)
        );
        // Harder blocks buzz harder and slower; instant-break blocks don't.
        assert_eq!(
            effect(TriggerFeel::Texture(0.5), 0.4, TriggerIntensity::Medium),
            trigger::vibration(1, 2, 40)
        );
        assert_eq!(
            effect(TriggerFeel::Texture(3.0), 0.4, TriggerIntensity::Medium),
            trigger::vibration(1, 4, 20)
        );
        assert_eq!(
            effect(TriggerFeel::Texture(50.0), 0.4, TriggerIntensity::Medium),
            trigger::vibration(1, 5, 10)
        );
        assert_eq!(
            effect(TriggerFeel::Texture(50.0), 0.4, TriggerIntensity::Strong),
            trigger::vibration(1, 6, 10)
        );
        assert_eq!(
            effect(TriggerFeel::Texture(50.0), 0.4, TriggerIntensity::Weak),
            trigger::vibration(1, 3, 10)
        );
        assert_eq!(
            effect(TriggerFeel::Texture(0.0), 0.4, TriggerIntensity::Medium),
            TRIGGER_OFF
        );
        assert_eq!(
            effect(TriggerFeel::Texture(-1.0), 0.4, TriggerIntensity::Medium),
            TRIGGER_OFF
        );
        s.adaptive_triggers = TriggerIntensity::Off;
        assert_eq!(
            effects(&s, TriggerFeel::Click, TriggerFeel::Boost),
            [TRIGGER_OFF; 2]
        );
        assert_eq!(
            PadSettings::parse(&s.serialize()).adaptive_triggers,
            TriggerIntensity::Off
        );
        // Legacy true/false values migrate cleanly.
        assert_eq!(
            PadSettings::parse("adaptiveTriggers:true\n").adaptive_triggers,
            TriggerIntensity::Medium
        );
        assert_eq!(
            PadSettings::parse("adaptiveTriggers:false\n").adaptive_triggers,
            TriggerIntensity::Off
        );
        assert_eq!(
            PadSettings::parse("adaptiveTriggers:strong\n").adaptive_triggers,
            TriggerIntensity::Strong
        );
    }
}
