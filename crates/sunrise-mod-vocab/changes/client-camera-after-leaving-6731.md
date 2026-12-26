# `ClientHost::camera()` is `None` outside a loaded level

`ClientHost::camera()` no longer returns the last world's camera after the world is left: it is `None` outside a loaded level (the title screen, before login, while reconfiguring) and before that level's first camera extraction. Leaving a world, closing a session and a server reconfiguration each clear the previous snapshot (#6731).
