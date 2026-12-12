package io.r9.term

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.Signature
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Hardware-backed wrapping for the per-domain X25519 key and optional
 * Ed25519 signing keys.  The X25519 bytes are sealed with a non-exportable
 * AES-256-GCM master key; the domain string is the GCM AAD.
 */
object KeystoreFactotum {
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val WRAP_KEY_ALIAS = "r9_factotum_master_wrap"
    private const val SIGN_ALIAS_PREFIX = "r9_factotum_sign_v1_"
    private const val GCM_TAG_BITS = 128

    @Synchronized
    private fun getOrCreateHardwareKey(): SecretKey {
        val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (keyStore.getEntry(WRAP_KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let {
            return it.secretKey
        }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val builder = KeyGenParameterSpec.Builder(
            WRAP_KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setRandomizedEncryptionRequired(true)
        generator.init(builder.build())
        return generator.generateKey()
    }

    /** Seal a 32-byte X25519 private key, returning `(iv, ciphertext)`. */
    @Synchronized
    fun sealDomainPrivateKey(domain: String, rawPrivateKey: ByteArray): Pair<ByteArray, ByteArray> {
        require(rawPrivateKey.size == 32) { "X25519 private key must be 32 bytes" }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateHardwareKey())
        cipher.updateAAD(domain.toByteArray(Charsets.UTF_8))
        return try {
            val ciphertext = cipher.doFinal(rawPrivateKey)
            Pair(cipher.iv, ciphertext)
        } finally {
            rawPrivateKey.fill(0)
        }
    }

    /** Unwrap a domain key directly into a Java byte array for the JNI handoff. */
    @Synchronized
    fun unwrapDomainPrivateKey(
        domain: String,
        iv: ByteArray,
        ciphertext: ByteArray,
    ): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE,
            getOrCreateHardwareKey(),
            GCMParameterSpec(GCM_TAG_BITS, iv),
        )
        cipher.updateAAD(domain.toByteArray(Charsets.UTF_8))
        return cipher.doFinal(ciphertext)
    }

    /**
     * Sign with a per-domain hardware Ed25519 key when the device exposes one.
     * Android 13 (API 33) is the first Keystore release with Ed25519.
     */
    @Synchronized
    fun signEd25519(domain: String, message: ByteArray): ByteArray {
        check(Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            "Android Keystore Ed25519 requires API 33"
        }
        val alias = SIGN_ALIAS_PREFIX + domain
        val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        if (keyStore.getEntry(alias, null) == null) {
            val generator = KeyPairGenerator.getInstance("Ed25519", ANDROID_KEYSTORE)
            val spec = KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_VERIFY,
            )
                .setDigests(KeyProperties.DIGEST_NONE)
                .build()
            generator.initialize(spec)
            generator.generateKeyPair()
        }
        val signature = Signature.getInstance("Ed25519")
        signature.initSign(keyStore.getKey(alias, null) as java.security.PrivateKey)
        signature.update(message)
        return signature.sign()
    }

    /** Remove every r9 factotum key (device wipe / logout). */
    @Synchronized
    fun clearAll() {
        val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        keyStore.aliases().toList().filter {
            it == WRAP_KEY_ALIAS || it.startsWith(SIGN_ALIAS_PREFIX)
        }.forEach { keyStore.deleteEntry(it) }
    }
}
