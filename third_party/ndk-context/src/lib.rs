//! Starling's `ndk-context`, in place of the crates.io one (`[patch.crates-io]` in the workspace's
//! Cargo.toml), with the same API: the Android `JavaVM` and an `android.content.Context` global
//! ref, set once at the start (android-activity calls [`initialize_android_context`]) and read by
//! whatever talks to Android through JNI (cpal and oboe for audio, among others).
//!
//! Why it is ours: a native mod is a library of its own, with its own copy of this crate, which
//! nothing at the start sets. A mod using cpal then panicked with "android context was not
//! initialized" the first time it opened the microphone or the speaker (Earshot on Starling
//! Preview 6, #general 01/12; in 0.9.0 the mods were compiled into the game and shared its copy).
//! The mods build inside the game's workspace, so they get this crate too, and with it
//! [`starling_ndk_context_adopt`]: the game calls it in each mod library it loads, handing over
//! the context it has (`sunrise-mod-host`'s `native_libraries`).
use std::ffi::c_void;
use std::sync::Mutex;

/// The VM and context pointers; plain addresses, valid for the whole process once set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pointers {
    java_vm: *mut c_void,
    context_jobject: *mut c_void,
}

// SAFETY: they are a JavaVM* and a JNI global ref, both usable from any thread.
unsafe impl Send for Pointers {}

static CONTEXT: Mutex<Option<Pointers>> = Mutex::new(None);

fn current() -> Option<Pointers> {
    *CONTEXT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The pointers needed to call into the JVM on Android.
#[derive(Clone, Copy, Debug)]
pub struct AndroidContext {
    java_vm: *mut c_void,
    context_jobject: *mut c_void,
}

impl AndroidContext {
    /// The `JavaVM` (`jni::JavaVM::from_raw(ctx.vm().cast())`).
    pub fn vm(self) -> *mut c_void {
        self.java_vm
    }

    /// A global ref to an `android.content.Context`, usually the activity.
    pub fn context(self) -> *mut c_void {
        self.context_jobject
    }
}

/// The context this copy was given. Panics with the crates.io crate's message when it has none.
pub fn android_context() -> AndroidContext {
    try_android_context().expect("android context was not initialized")
}

/// Starling's: the context this copy was given, if it was.
pub fn try_android_context() -> Option<AndroidContext> {
    current().map(|p| AndroidContext {
        java_vm: p.java_vm,
        context_jobject: p.context_jobject,
    })
}

/// Sets the context, as android-activity does when the activity starts.
///
/// # Safety
///
/// `java_vm` must be the process's `JavaVM` and `context_jobject` a valid global ref to a context.
pub unsafe fn initialize_android_context(java_vm: *mut c_void, context_jobject: *mut c_void) {
    let mut slot = CONTEXT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let given = Pointers {
        java_vm,
        context_jobject,
    };
    // The crates.io crate refuses a second context; the same one handed over again (a mod's copy
    // the game already gave it to) is not a second one.
    assert!(
        slot.is_none_or(|previous| previous == given),
        "android context was already initialized"
    );
    *slot = Some(given);
}

/// Removes the context, as android-activity does when the activity is destroyed.
///
/// # Safety
///
/// Only after [`initialize_android_context`], once nothing uses the context.
pub unsafe fn release_android_context() {
    let previous = CONTEXT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    assert!(previous.is_some(), "android context was not initialized");
}

/// Starling's: hands this copy the game's context, unless it has one (the game's own copy, which
/// android-activity set). Returns whether it took it. Called by the game in every native mod library
/// it loads, before the mod's code runs; a C symbol so the game finds it in the library.
///
/// # Safety
///
/// As [`initialize_android_context`].
#[no_mangle]
pub unsafe extern "C" fn starling_ndk_context_adopt(
    java_vm: *mut c_void,
    context_jobject: *mut c_void,
) -> bool {
    if java_vm.is_null() || context_jobject.is_null() {
        return false;
    }
    let mut slot = CONTEXT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_some() {
        return false;
    }
    *slot = Some(Pointers {
        java_vm,
        context_jobject,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One process-wide context, so one test walks the whole life: none, adopted, kept, released.
    #[test]
    fn a_copy_adopts_the_game_context_once_and_keeps_the_crates_io_api() {
        let vm = 0x1000 as *mut c_void;
        let ctx = 0x2000 as *mut c_void;
        assert!(try_android_context().is_none());
        assert!(std::panic::catch_unwind(android_context).is_err());
        unsafe {
            assert!(!starling_ndk_context_adopt(std::ptr::null_mut(), ctx));
            assert!(starling_ndk_context_adopt(vm, ctx));
            // Already set: a second adoption changes nothing.
            assert!(!starling_ndk_context_adopt(0x3000 as *mut c_void, ctx));
        }
        let got = android_context();
        assert_eq!((got.vm(), got.context()), (vm, ctx));
        // The same context set again is no second one; another is refused, as the crate's.
        unsafe { initialize_android_context(vm, ctx) };
        assert!(std::panic::catch_unwind(|| unsafe {
            initialize_android_context(0x3000 as *mut c_void, ctx)
        })
        .is_err());
        unsafe { release_android_context() };
        assert!(try_android_context().is_none());
    }
}
