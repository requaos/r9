# r9term keeps JNI signatures stable; no shrinking in the client prototype.
-keep class io.r9.term.NativeBridge { *; }
-keep interface io.r9.term.HostCallbacks { *; }
