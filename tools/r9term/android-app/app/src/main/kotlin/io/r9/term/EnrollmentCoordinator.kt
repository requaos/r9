package io.r9.term

import android.content.Context
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.util.Base64

/**
 * The canonical QR enrollment state machine: preview, local key generation,
 * Keystore sealing, canonical bundle verification, and durable profile storage.
 */
class EnrollmentCoordinator(
    private val context: Context,
    private val host: AndroidPlatformHost,
) {
    data class Enrollment(
        val domain: String,
        val endpoint: String,
        val user: String,
        val rootKid: Int,
        val rootIssuerHex: String,
        val rootEd25519PubHex: String,
        val observedEpoch: Int,
        val userCredDigestHex: String,
        val gatewayCredDigestHex: String,
        val sealedKeyBase64: String?,
        val epoch: Int,
    ) {
        override fun toString(): String =
            "Enrollment(domain=$domain, endpoint=$endpoint, user=$user, epoch=$epoch)"
    }

    fun preview(uri: String): JSONObject? =
        NativeBridge.nativeEnrollmentPreview(uri)?.let { JSONObject(it) }

    /** Unwrap the stored domain key for the JNI dial. */
    fun privateKey(enrollment: Enrollment): ByteArray? {
        val packed = enrollment.sealedKeyBase64?.let { Base64.getDecoder().decode(it) }
            ?: return null
        if (packed.size < 2) return null
        val ivLength = packed[0].toInt() and 0xff
        if (packed.size < 1 + ivLength) return null
        val iv = packed.copyOfRange(1, 1 + ivLength)
        val ciphertext = packed.copyOfRange(1 + ivLength, packed.size)
        return host.keystoreUnseal(enrollment.domain, iv, ciphertext)
    }

    /** Read one exact canonical `R9CRED\0\0` companion from app-private files. */
    fun credentialBytes(digestHex: String): ByteArray? {
        if (!isLowerHex(digestHex, 64)) return null
        val file = File(context.filesDir, digestHex)
        if (!file.isFile) return null
        return runCatching { file.readBytes() }.getOrNull()
    }

    /**
     * Completes canonical enrollment. Online tickets POST the 80-byte claim and
     * verify the returned `R9ENROL\0`; offline files verify against the scanned
     * `R9QR\0` kind-2 invitation without reopening the file afterwards.
     */
    fun enroll(
        uri: String,
        uname: String,
        epoch: Int = 1,
        offlineBundle: ByteArray? = null,
    ): Enrollment {
        if (load() != null) {
            throw IOException("an enrollment profile already exists; clear it before enrolling again")
        }
        val preview = preview(uri) ?: throw IOException("unreadable enrollment QR")
        val kind = preview.getString("kind")
        val domain = preview.getString("domain")
        val rootKid = preview.getInt("root_kid")
        val rootIssuerHex = preview.getString("root_issuer")
        val rootPubHex = preview.getString("root_ed25519_pub")
        val endpoint = preview.getString("gateway")
        if (endpoint.isEmpty()) throw IOException("QR carries no gateway endpoint")
        val sas = preview.getInt("sas")
        if (!isLowerHex(rootIssuerHex, 32) || !isLowerHex(rootPubHex, 64)) {
            throw IOException("QR carries malformed trust anchor fields")
        }

        val verified: JSONObject
        var sealedKey: String? = null
        when (kind) {
            "online-ticket" -> {
                val enrollEndpoint = preview.optString("enroll_endpoint", "")
                if (enrollEndpoint.isEmpty()) throw IOException("QR carries no enrollment endpoint")
                val wire = NativeBridge.nativeGenerateDomainKey()
                    ?: throw IOException("platform RNG unavailable")
                try {
                    require(wire.size == 64) { "bad domain key length" }
                    val privateKey = wire.copyOfRange(0, 32)
                    val publicKey = wire.copyOfRange(32, 64)
                    val sealed = host.keystoreSeal(domain, privateKey)
                    sealedKey = Base64.getEncoder().encodeToString(sealed)
                    privateKey.fill(0)
                    val claim = NativeBridge.nativeBuildClaim(uri, publicKey)
                        ?: throw IOException("claim construction failed")
                    val bundle = postClaim(enrollEndpoint, claim)
                    verified = NativeBridge.nativeVerifyBundle(uri, bundle, epoch)?.let(::JSONObject)
                        ?: throw IOException("server returned an invalid enrollment bundle")
                } finally {
                    wire.fill(0)
                }
            }
            "offline-file" -> {
                val fileBytes = offlineBundle
                    ?: throw IOException("select the r9 enrollment file for this invitation")
                verified = NativeBridge.nativeVerifyBundle(uri, fileBytes, epoch)?.let(::JSONObject)
                    ?: throw IOException("offline credential chain refused")
            }
            else -> throw IOException("unsupported enrollment invitation")
        }

        if (verified.getInt("sas") != sas) throw IOException("SAS mismatch")
        if (verified.getString("domain") != domain) throw IOException("domain mismatch")
        if (verified.getInt("root_kid") != rootKid) throw IOException("root KID mismatch")
        if (verified.getString("root_issuer") != rootIssuerHex) throw IOException("root issuer mismatch")
        if (verified.getString("root_ed25519_pub") != rootPubHex) throw IOException("root key mismatch")

        val userDigest = verified.getString("user_cred_digest")
        val gatewayDigest = verified.getString("gateway_cred_digest")
        if (!isLowerHex(userDigest, 64) || !isLowerHex(gatewayDigest, 64)) {
            throw IOException("malformed credential digest")
        }
        val userCred = Base64.getDecoder().decode(verified.getString("user_cred"))
        val gatewayCred = Base64.getDecoder().decode(verified.getString("gateway_cred"))
        val enrollment = Enrollment(
            domain = domain,
            endpoint = endpoint,
            user = uname,
            rootKid = rootKid,
            rootIssuerHex = rootIssuerHex,
            rootEd25519PubHex = rootPubHex,
            observedEpoch = verified.getInt("observed_epoch"),
            userCredDigestHex = userDigest,
            gatewayCredDigestHex = gatewayDigest,
            sealedKeyBase64 = sealedKey,
            epoch = verified.getInt("epoch"),
        )
        save(enrollment, userCred, gatewayCred)
        return enrollment
    }

    fun load(): Enrollment? {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_ENROLLMENT, null) ?: return null
        return runCatching {
            val json = JSONObject(raw)
            if (json.keys().asSequence().toSet() != CANONICAL_KEYS) {
                error("unexpected profile fields")
            }
            val enrollment = Enrollment(
                domain = json.getString("domain"),
                endpoint = json.getString("endpoint"),
                user = json.getString("user"),
                rootKid = json.getInt("root_kid"),
                rootIssuerHex = json.getString("root_issuer"),
                rootEd25519PubHex = json.getString("root_ed25519_pub"),
                observedEpoch = json.getInt("observed_epoch"),
                userCredDigestHex = json.getString("user_cred_digest"),
                gatewayCredDigestHex = json.getString("gateway_cred_digest"),
                sealedKeyBase64 = json.optString("sealed_key").ifEmpty { null },
                epoch = json.getInt("epoch"),
            )
            if (enrollment.domain.isEmpty() || enrollment.endpoint.isEmpty() || enrollment.user.isEmpty()) {
                error("missing profile field")
            }
            if (!isLowerHex(enrollment.rootIssuerHex, 32) ||
                !isLowerHex(enrollment.rootEd25519PubHex, 64) ||
                !isLowerHex(enrollment.userCredDigestHex, 64) ||
                !isLowerHex(enrollment.gatewayCredDigestHex, 64)
            ) {
                error("malformed profile field")
            }
            if (enrollment.rootKid !in 1..0xffff ||
                enrollment.observedEpoch !in 1..0xffff ||
                enrollment.epoch !in 1..0xffff
            ) {
                error("malformed profile epoch")
            }
            if (!isCredentialFile(File(context.filesDir, enrollment.userCredDigestHex)) ||
                !isCredentialFile(File(context.filesDir, enrollment.gatewayCredDigestHex))
            ) {
                error("missing or malformed credential companion")
            }
            enrollment
        }.getOrNull()
    }

    fun clear() {
        val current = load()
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().remove(KEY_ENROLLMENT).commit()
        current?.let {
            File(context.filesDir, it.userCredDigestHex).delete()
            File(context.filesDir, it.gatewayCredDigestHex).delete()
        }
        KeystoreFactotum.clearAll()
    }

    private fun save(enrollment: Enrollment, userCred: ByteArray, gatewayCred: ByteArray) {
        writeCompanion(enrollment.userCredDigestHex, userCred)
        writeCompanion(enrollment.gatewayCredDigestHex, gatewayCred)
        val json = JSONObject()
            .put("domain", enrollment.domain)
            .put("endpoint", enrollment.endpoint)
            .put("user", enrollment.user)
            .put("root_kid", enrollment.rootKid)
            .put("root_issuer", enrollment.rootIssuerHex)
            .put("root_ed25519_pub", enrollment.rootEd25519PubHex)
            .put("observed_epoch", enrollment.observedEpoch)
            .put("user_cred_digest", enrollment.userCredDigestHex)
            .put("gateway_cred_digest", enrollment.gatewayCredDigestHex)
            .put("sealed_key", enrollment.sealedKeyBase64 ?: "")
            .put("epoch", enrollment.epoch)
        if (!context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit().putString(KEY_ENROLLMENT, json.toString()).commit()
        ) {
            throw IOException("could not save enrollment profile")
        }
    }

    private fun writeCompanion(digestHex: String, bytes: ByteArray) {
        val dir = context.filesDir
        val target = File(dir, digestHex)
        if (target.exists()) {
            if (!target.isFile || !target.readBytes().contentEquals(bytes)) {
                throw IOException("credential companion conflict")
            }
            return
        }
        val temp = File(dir, ".$digestHex.${System.nanoTime()}.tmp")
        try {
            FileOutputStream(temp).use { out ->
                out.write(bytes)
                out.flush()
                out.fd.sync()
            }
            if (!temp.renameTo(target)) {
                if (target.exists() && target.readBytes().contentEquals(bytes)) return
                throw IOException("could not publish credential companion")
            }
        } finally {
            if (temp.exists()) temp.delete()
        }
    }

    private fun postClaim(endpoint: String, claim: ByteArray): ByteArray {
        val url = URL(endpoint)
        val connection = url.openConnection() as HttpURLConnection
        return try {
            connection.requestMethod = "POST"
            connection.connectTimeout = 20_000
            connection.readTimeout = 20_000
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/octet-stream")
            connection.outputStream.use { it.write(claim) }
            val code = connection.responseCode
            if (code !in 200..299) {
                throw IOException("enrollment endpoint returned HTTP $code")
            }
            connection.inputStream.use { it.readBytes() }
        } finally {
            connection.disconnect()
        }
    }

    private fun isCredentialFile(file: File): Boolean {
        if (!file.isFile) return false
        val bytes = runCatching { file.readBytes() }.getOrNull() ?: return false
        if (bytes.size !in 304..131_600) return false
        val magic = byteArrayOf(0x52, 0x39, 0x43, 0x52, 0x45, 0x44, 0, 0)
        return bytes.copyOfRange(0, magic.size).contentEquals(magic)
    }

    private fun isLowerHex(value: String, digits: Int): Boolean =
        value.length == digits && value.all { it in '0'..'9' || it in 'a'..'f' }

    private companion object {
        const val PREFS = "r9term_enrollment"
        const val KEY_ENROLLMENT = "current"
        val CANONICAL_KEYS = setOf(
            "domain",
            "endpoint",
            "user",
            "root_kid",
            "root_issuer",
            "root_ed25519_pub",
            "observed_epoch",
            "user_cred_digest",
            "gateway_cred_digest",
            "sealed_key",
            "epoch",
        )
    }
}
