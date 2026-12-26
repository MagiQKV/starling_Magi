**Starling 0.9.3: fixes for 0.9.2.**

## Install

- **Already have Starling:** tap **Update** inside the game.
- **New here, or coming from Horizon Android:** download the APK for your phone below and open it. Almost every phone takes **`starling-0.9.3-arm64-v8a.apk`**. Older 32-bit phones take `armeabi-v7a`, and x86 tablets and emulators take `x86_64` or `x86`.

## What's new in 0.9.3

### New

- **Native mods update by themselves** to the newest version the store has built for your Starling, with the catalog's automatic updates on. Compile is offered when one moved.
- **Preparing the game keeps going in the background:** you can leave the app while it gets the game files ready.

### Controls

- **Controllers:** a boat goes straight, and servers no longer see you walking sideways at a slight slant of the stick. When a server keeps pulling you back, the game asks how the stick should move there.
- **Imported layouts (Zalith Launcher 2, MojoLauncher, PojavLauncher)** keep their colours, joystick look, labels and places around a camera cutout, hold up to 64 buttons, and stay in use after Options closes.
- **Use and Attack on Toggle:** a tap no longer keeps placing blocks wherever you look.
- **Mouse:** the right button works while playing on phones that send it as the Back key.
- **F2 on the touch keyboard** takes a screenshot, with chat open too.

### Graphics

- **PowerVR on OpenGL ES:** block textures are animated another way, for the phones where the terrain turned black a second after loading.
- **Adreno 600s up to the 730:** shader packs compile one program at a time, against a crash in the driver when a pack loads. The first load of a pack may take longer there.
- **A shader pack too heavy for the phone** is turned off when the graphics driver stops, instead of closing the game.
- **Vulkan picked in the launcher** is Vulkan, instead of going to OpenGL ES without a word.
- **Launcher text and pictures** no longer get mixed up on long pages.

### Fixed

- **Busy servers with Ely.by skins** no longer make the phone run out of threads and close the game.
- **Resource packs with a badly named model file** no longer stop the game at its start.
- **Worlds that disconnected every time** over a potion dropped by a witch in 0.9.0 open again.
- **Boats:** the oars move and sound again, and joining a world already seated in one no longer zooms the view in.
- **Mods with their own compatibility bridge,** such as Sunrise Tweaks, compile.
- **Native mods that change input, the HUD, chat or the camera** can now be built by the store, and mods with their own modules no longer fail there.
- **The launcher** tells how your last session ended, not the one before it.
