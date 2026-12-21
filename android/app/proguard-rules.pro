# Keep SDL2 JNI entry points intact for native libSDL2.so and libmain.so
-keep class org.libsdl.app.** { *; }
-keep class org.ioquake.ioquake3rs.QuakeGameActivity { *; }
