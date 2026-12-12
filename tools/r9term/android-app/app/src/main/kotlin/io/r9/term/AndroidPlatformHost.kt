package io.r9.term

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.documentfile.provider.DocumentFile

/**
 * The Android side of the `/mnt/term` platform boundary.  Rust calls these
 * methods through the cached JNI callback reference; none of them allocate
 * native objects per high-rate event.
 */
class AndroidPlatformHost(private val context: Context) : HostCallbacks {
    private val prefs = context.getSharedPreferences("r9term", Context.MODE_PRIVATE)
    private val clipboard = context.getSystemService(ClipboardManager::class.java)
    private var audioTrack: AudioTrack? = null
    private var nextNotificationId = 1

    var eventListener: ((Int, String) -> Unit)? = null
    var qrProvider: (() -> String?)? = null

    fun setSafRoot(uri: Uri) {
        context.contentResolver.takePersistableUriPermission(
            uri,
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
        )
        prefs.edit().putString(PREF_SAF_ROOT, uri.toString()).apply()
    }

    fun safRootLabel(): String? {
        val root = safRoot() ?: return null
        return root.name ?: root.uri.toString()
    }

    override fun keystoreSeal(domain: String, key: ByteArray): ByteArray {
        val (iv, ciphertext) = KeystoreFactotum.sealDomainPrivateKey(domain, key)
        return ByteArray(1 + iv.size + ciphertext.size).also { out ->
            out[0] = iv.size.toByte()
            iv.copyInto(out, 1)
            ciphertext.copyInto(out, 1 + iv.size)
        }
    }

    override fun keystoreUnseal(domain: String, iv: ByteArray, ciphertext: ByteArray): ByteArray =
        KeystoreFactotum.unwrapDomainPrivateKey(domain, iv, ciphertext)

    override fun keystoreSign(domain: String, message: ByteArray): ByteArray =
        KeystoreFactotum.signEd25519(domain, message)

    override fun clipboardGet(): String? {
        val clip = clipboard?.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        return clip.getItemAt(0).coerceToText(context)?.toString()
    }

    override fun clipboardSet(text: String) {
        clipboard?.setPrimaryClip(ClipData.newPlainText("r9term snarf", text))
    }

    override fun safStat(path: String): LongArray? {
        val doc = resolve(path) ?: return null
        return longArrayOf(
            if (doc.isDirectory) 0L else doc.length(),
            doc.lastModified() / 1000L,
            if (doc.isDirectory) 1L else 0L,
            fnv1a(path),
        )
    }

    override fun safList(path: String): Array<String> {
        val doc = resolve(path) ?: return emptyArray()
        return doc.listFiles()
            .sortedBy { it.name ?: "" }
            .map { child ->
                val name = child.name ?: return@map null
                val childPath = if (path.isEmpty()) name else "$path/$name"
                listOf(
                    if (child.isDirectory) "1" else "0",
                    name.replace('\t', '_'),
                    child.length().toString(),
                    (child.lastModified() / 1000L).toString(),
                    fnv1a(childPath).toString(),
                ).joinToString("\t")
            }
            .filterNotNull()
            .toTypedArray()
    }

    override fun safOpenFd(path: String, mode: Int, create: Boolean): Int {
        var doc = resolve(path)
        if (doc == null && create) {
            val parentPath = path.substringBeforeLast('/', "")
            val name = path.substringAfterLast('/')
            val parent = resolve(parentPath) ?: safRoot()
            if (parent != null && name.isNotEmpty()) {
                doc = parent.createFile("application/octet-stream", name)
            }
        }
        doc ?: return -1
        val access = when (mode) {
            1 -> "w"
            2 -> "rw"
            else -> "r"
        }
        val descriptor = try {
            context.contentResolver.openFileDescriptor(doc.uri, access)
        } catch (_: Throwable) {
            null
        } ?: return -1
        return descriptor.detachFd()
    }

    override fun audioWrite(pcm: ByteArray) {
        val track = audioTrack ?: createAudioTrack().also { audioTrack = it }
        track.write(pcm, 0, pcm.size, AudioTrack.WRITE_BLOCKING)
    }

    override fun captureJpeg(lens: String): ByteArray? = null

    override fun scanQrOnce(): String? = qrProvider?.invoke()

    override fun postNotification(title: String, body: String) {
        val manager = context.getSystemService(NotificationManager::class.java) ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            manager.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_SESSION,
                    context.getString(R.string.session_notification_channel),
                    NotificationManager.IMPORTANCE_LOW,
                ),
            )
        }
        val intent = Intent(context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        val pending = PendingIntent.getActivity(
            context,
            0,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = NotificationCompat.Builder(context, CHANNEL_SESSION)
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle(title)
            .setContentText(body)
            .setContentIntent(pending)
            .setAutoCancel(true)
            .build()
        manager.notify(nextNotificationId++, notification)
    }

    override fun launchIntent(uri: String) {
        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(uri)).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK
        }
        context.startActivity(intent)
    }

    override fun sensors(): LongArray {
        val battery = context.getSystemService(BatteryManager::class.java)
        val charging = if (battery?.isCharging == true) 1L else 0L
        return longArrayOf(
            System.nanoTime(),
            0L,
            0L,
            0L, 0L, 0L,
            0L, 0L, 0L,
            (battery?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) ?: 0).toLong(),
            charging,
        )
    }

    override fun onSessionEvent(kind: Int, detail: String) {
        eventListener?.invoke(kind, detail)
    }

    fun release() {
        audioTrack?.let {
            runCatching { it.pause() }
            runCatching { it.flush() }
            runCatching { it.release() }
        }
        audioTrack = null
    }

    private fun safRoot(): DocumentFile? {
        val value = prefs.getString(PREF_SAF_ROOT, null) ?: return null
        return DocumentFile.fromTreeUri(context, Uri.parse(value))
    }

    private fun resolve(path: String): DocumentFile? {
        var current = safRoot() ?: return null
        val parts = path.split("/")
        for (part in parts) {
            if (part.isEmpty() || part == ".") continue
            if (part == "..") return null
            current = current.findFile(part) ?: return null
        }
        return current
    }

    private fun createAudioTrack(): AudioTrack {
        val minBuffer = AudioTrack.getMinBufferSize(
            SAMPLE_RATE,
            AudioFormat.CHANNEL_OUT_STEREO,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(4096)
        val format = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(SAMPLE_RATE)
            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
            .build()
        val attributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
        val track = AudioTrack.Builder()
            .setAudioAttributes(attributes)
            .setAudioFormat(format)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(minBuffer * 2)
            .build()
        track.play()
        return track
    }

    private fun fnv1a(value: String): Long {
        var hash = 0xcbf29ce484222325uL.toLong()
        for (byte in value.toByteArray(Charsets.UTF_8)) {
            hash = hash xor (byte.toLong() and 0xff)
            hash *= 0x100000001b3L
        }
        return hash and Long.MAX_VALUE
    }

    private companion object {
        const val PREF_SAF_ROOT = "saf_root"
        const val CHANNEL_SESSION = "r9term_session"
        const val SAMPLE_RATE = 48_000
    }
}
