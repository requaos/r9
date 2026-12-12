package io.r9.term

import android.content.Context
import org.json.JSONObject
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.util.Base64

/**
 * The QR enrollment state machine: preview, phone key generation, Keystore
 * sealing, `R9EB1` verification, and the parameters a later dial needs.
 */
class EnrollmentCoordinator(
    private val context: Context,
    private val host: AndroidPlatformHost,
) {
    data class Enrollment(
        val domain: String,
        val endpoint: String,
        val uname: String,
        val caKid: Int,
        val caPubHex: String,
        val userCertHex: String,
        val edgeCertHex: String,
        val sealedKeyBase64: String?,
        val epoch: Int,
    )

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

    /**
     * Completes enrollment.  Online tickets POST the 80-byte claim and verify
     * the returned `R9EB1`; offline bundles verify in place.
     */
    fun enroll(uri: String, uname: String, epoch: Int = 1): Enrollment {
        val preview = preview(uri) ?: throw IOException("unreadable enrollment QR")
        val domain = preview.getString("domain")
        val caKid = preview.getInt("ca_kid")
        val caPubHex = preview.getString("ca_ed25519_pub")
        val edgeDial = preview.optString("edge_dial", "")
        if (edgeDial.isEmpty()) throw IOException("QR carries no edge dial string")
        val kind = preview.getString("kind")
        val sas = preview.getInt("sas")

        val verified: JSONObject
        var sealedKey: String? = null
        if (kind == "online-ticket") {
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
                    ?: throw IOException("server returned an invalid R9EB1 bundle")
            } finally {
                wire.fill(0)
            }
        } else {
            verified = NativeBridge.nativeVerifyOffline(uri, epoch)?.let(::JSONObject)
                ?: throw IOException("offline certificate chain refused")
        }

        check(verified.optInt("sas", sas) == sas) { "SAS mismatch" }
        val enrollment = Enrollment(
            domain = domain,
            endpoint = edgeDial,
            uname = uname,
            caKid = caKid,
            caPubHex = caPubHex,
            userCertHex = verified.getString("user_cert"),
            edgeCertHex = verified.getString("edge_cert"),
            sealedKeyBase64 = sealedKey,
            epoch = epoch,
        )
        save(enrollment)
        return enrollment
    }

    fun load(): Enrollment? {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_ENROLLMENT, null) ?: return null
        return runCatching {
            val json = JSONObject(raw)
            Enrollment(
                domain = json.getString("domain"),
                endpoint = json.getString("endpoint"),
                uname = json.getString("uname"),
                caKid = json.getInt("ca_kid"),
                caPubHex = json.getString("ca_pub"),
                userCertHex = json.getString("user_cert"),
                edgeCertHex = json.getString("edge_cert"),
                sealedKeyBase64 = json.optString("sealed_key").ifEmpty { null },
                epoch = json.optInt("epoch", 1),
            )
        }.getOrNull()
    }

    fun clear() {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().remove(KEY_ENROLLMENT).apply()
        KeystoreFactotum.clearAll()
    }

    private fun save(enrollment: Enrollment) {
        val json = JSONObject()
            .put("domain", enrollment.domain)
            .put("endpoint", enrollment.endpoint)
            .put("uname", enrollment.uname)
            .put("ca_kid", enrollment.caKid)
            .put("ca_pub", enrollment.caPubHex)
            .put("user_cert", enrollment.userCertHex)
            .put("edge_cert", enrollment.edgeCertHex)
            .put("sealed_key", enrollment.sealedKeyBase64 ?: "")
            .put("epoch", enrollment.epoch)
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putString(KEY_ENROLLMENT, json.toString()).apply()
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

    private companion object {
        const val PREFS = "r9term_enrollment"
        const val KEY_ENROLLMENT = "current"
    }
}
