package io.r9.term

import android.view.Surface
import java.nio.ByteBuffer

/**
 * The JNI surface.  Every method here maps 1:1 to a `Java_io_r9_term_NativeBridge_*`
 * entry point in `r9term-android-ffi/src/jni_bridge.rs`.
 */
object NativeBridge {
    init {
        System.loadLibrary("r9term_android_ffi")
    }

    @JvmStatic external fun nativeInit(callbacks: HostCallbacks): Boolean

    @JvmStatic external fun nativeScanLumaQr(
        yPlane: ByteBuffer,
        width: Int,
        height: Int,
        rowStride: Int,
    ): String?

    @JvmStatic external fun nativeGenerateDomainKey(): ByteArray?

    @JvmStatic external fun nativeEnrollmentPreview(uri: String): String?

    @JvmStatic external fun nativeBuildClaim(uri: String, phonePub: ByteArray): ByteArray?

    @JvmStatic external fun nativeVerifyBundle(
        uri: String,
        bundle: ByteArray,
        currentEpoch: Int,
    ): String?

    @JvmStatic external fun nativeVerifyOffline(uri: String, currentEpoch: Int): String?

    @JvmStatic external fun nativeKeystoreSeal(domain: String, key: ByteArray): ByteArray?

    @JvmStatic external fun nativeKeystoreUnseal(
        domain: String,
        iv: ByteArray,
        ciphertext: ByteArray,
    ): ByteArray?

    @JvmStatic external fun nativeKeystoreSign(domain: String, message: ByteArray): ByteArray?

    @JvmStatic external fun nativeConnect(
        endpoint: String,
        domain: String,
        uname: String,
        privateKey: ByteArray,
        userCert: ByteArray,
        edgeCert: ByteArray,
        caKid: Int,
        caPub: ByteArray,
        currentEpoch: Int,
        psk: ByteArray?,
    ): Int

    @JvmStatic external fun nativeConnectProfile(
        endpoint: String, domain: String, uname: String, profile: String, rpc: String,
    ): Int

    @JvmStatic external fun nativeDisconnect(id: Int): Boolean

    @JvmStatic external fun nativeLastError(): String?

    @JvmStatic external fun nativeSessionInfo(id: Int): String?

    @JvmStatic external fun nativeOnSurfaceCreated(
        id: Int,
        surface: Surface,
        width: Int,
        height: Int,
        densityDpi: Int,
    ): Boolean

    @JvmStatic external fun nativeOnSurfaceChanged(
        id: Int,
        surface: Surface,
        width: Int,
        height: Int,
        densityDpi: Int,
    ): Boolean

    @JvmStatic external fun nativeOnSurfaceDestroyed(id: Int)

    @JvmStatic external fun nativeSendMouseMotion(
        id: Int,
        tool: Int,
        action: Int,
        x: Int,
        y: Int,
        hwButtons: Int,
        chordMask: Int,
        pointerCount: Int,
        msec: Long,
    ): Int

    @JvmStatic external fun nativeSendKeyRune(id: Int, rune: Int): Boolean

    @JvmStatic external fun nativeSendChordModifier(id: Int, mask: Int, msec: Long): Int

    @JvmStatic external fun nativeSendScroll(
        id: Int,
        x: Int,
        y: Int,
        ticks: Int,
        msec: Long,
    ): Int

    @JvmStatic external fun nativeToggleB1Latch(id: Int, msec: Long): Int

    @JvmStatic external fun nativeDrawApply(id: Int, packet: ByteArray): Boolean

    @JvmStatic external fun nativeDrawFlush(id: Int, screenId: Int): Boolean

    @JvmStatic external fun nativeAudioWrite(id: Int, pcm: ByteArray): Boolean

    @JvmStatic external fun nativeSyncSnarf(id: Int): Boolean

    const val TOOL_FINGER = 0
    const val TOOL_STYLUS = 1
    const val TOOL_MOUSE = 2

    const val ACTION_DOWN = 0
    const val ACTION_UP = 1
    const val ACTION_MOVE = 2
    const val ACTION_CANCEL = 3
    const val ACTION_HOVER = 4
    const val ACTION_BAR = 5

    const val P9_BTN_1 = 1
    const val P9_BTN_2 = 2
    const val P9_BTN_3 = 4
    const val P9_BTN_WHEEL_UP = 8
    const val P9_BTN_WHEEL_DOWN = 16

    const val PLAN9_KUP = 0xF80E
    const val PLAN9_KDOWN = 0xF080
    const val PLAN9_KLEFT = 0xF811
    const val PLAN9_KRIGHT = 0xF812
}

/** Upcalls from Rust into the Android platform. */
interface HostCallbacks {
    fun keystoreSeal(domain: String, key: ByteArray): ByteArray
    fun keystoreUnseal(domain: String, iv: ByteArray, ciphertext: ByteArray): ByteArray
    fun keystoreSign(domain: String, message: ByteArray): ByteArray
    fun clipboardGet(): String?
    fun clipboardSet(text: String)
    fun safStat(path: String): LongArray?
    fun safList(path: String): Array<String>
    fun safOpenFd(path: String, mode: Int, create: Boolean): Int
    fun audioWrite(pcm: ByteArray)
    fun captureJpeg(lens: String): ByteArray?
    fun scanQrOnce(): String?
    fun postNotification(title: String, body: String)
    fun launchIntent(uri: String)
    fun sensors(): LongArray
    fun onSessionEvent(kind: Int, detail: String)
}
