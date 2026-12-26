//! Starling's part of options_file.rs: what Starling adds there lives here, so a sync with Sunrise
//! meets only the `mod` line.

/// Starling's Android display options, each an int from 0: key and highest value, in the order of
/// sunrise-client-render's `android_display::DisplayOption::ALL`, whose test keeps the two lists
/// alike. This crate cannot reach that enum.
pub const ANDROID_DISPLAY_OPTIONS: [(&str, i32); 10] = [
    ("starlingDisplayCutout", 1),
    ("starlingDisplayOrientation", 2),
    ("starlingDisplayRotation", 3),
    ("starlingDisplayAspect", 10),
    ("starlingSafeHorizontal", 20),
    ("starlingSafeVertical", 20),
    ("starlingButtonsHorizontal", 20),
    ("starlingButtonsVertical", 20),
    ("starlingInterfaceHorizontal", 20),
    ("starlingInterfaceVertical", 20),
];
