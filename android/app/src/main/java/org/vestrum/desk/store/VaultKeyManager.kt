package org.vestrum.desk.store

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Android Keystore-backed key management for the encrypted vault
 * (VADR-002 / VADR-005 / VADR-013).
 *
 * A random 32-byte data-encryption key (DEK) is generated with [SecureRandom]
 * and wrapped with an AES-256/GCM key-encryption key (KEK) that lives in the
 * Android Keystore (StrongBox when the device provides it, TEE otherwise) and
 * never leaves the secure hardware. Only the wrapped DEK ciphertext (which
 * includes the GCM IV) is persisted, in app-private storage
 * (`filesDir/vault_dek.bin`); the raw DEK exists in memory only for the
 * duration of [unwrapDek] and is zeroed by the caller in a `finally` block.
 */
class VaultKeyManager(
    private val filesDir: File,
    private val alias: String = DEFAULT_ALIAS,
) {
    companion object {
        const val DEFAULT_ALIAS = "vestrum_vault_dek_kek"
        private const val DEK_FILE = "vault_dek.bin"
        private const val DEK_SIZE = 32
        private const val IV_SIZE = 12
        private const val GCM_TAG_BITS = 128
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
    }

    private val dekFile: File get() = File(filesDir, DEK_FILE)

    /** True when a wrapped DEK is persisted (i.e. the vault has been created). */
    fun hasWrappedDek(): Boolean = dekFile.isFile && dekFile.length() > 0

    /**
     * Generates a fresh random 32-byte DEK, wraps it with the Keystore KEK and
     * persists only the wrapped ciphertext. Returns the raw DEK for immediate
     * use (the caller must zero it); re-creating replaces the previous vault
     * key, making an existing database unreadable — callers should confirm
     * before rotating.
     */
    @JvmOverloads
    fun createWrappedDek(forceStrongBox: Boolean = false): ByteArray {
        val dek = ByteArray(DEK_SIZE)
        SecureRandom().nextBytes(dek)
        var succeeded = false
        try {
            val kek = keystoreKek(forceStrongBox)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, kek)
            val iv = cipher.iv
            require(iv != null && iv.size == IV_SIZE) { "expected 12-byte GCM IV" }
            val ciphertext = cipher.doFinal(dek)
            // Persist [12-byte GCM IV || ciphertext || 16-byte GCM tag].
            val blob = ByteArray(IV_SIZE + ciphertext.size)
            System.arraycopy(iv, 0, blob, 0, IV_SIZE)
            System.arraycopy(ciphertext, 0, blob, IV_SIZE, ciphertext.size)
            try {
                dekFile.parentFile?.mkdirs()
                dekFile.writeBytes(blob)
                succeeded = true
                return dek
            } finally {
                blob.fill(0)
                ciphertext.fill(0)
            }
        } finally {
            // Only zero on failure; on success, ownership transfers to caller
            // (who MUST zero `dek.fill(0)` in its own `finally` block).
            if (!succeeded) dek.fill(0)
        }
    }

    /**
     * Unwraps the persisted DEK with the Keystore KEK. The returned array is
     * the raw 32-byte key; the caller MUST zero it (`dek.fill(0)`) in a
     * `finally` block as soon as the store has been opened.
     */
    fun unwrapDek(): ByteArray {
        require(hasWrappedDek()) { "no wrapped vault DEK at ${dekFile.absolutePath}" }
        val wrapped = dekFile.readBytes()
        try {
            require(wrapped.size > IV_SIZE + 16) { "corrupted wrapped vault DEK (${wrapped.size} bytes)" }
            val kek = keystoreKek(false)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            val iv = wrapped.copyOfRange(0, IV_SIZE)
            cipher.init(Cipher.DECRYPT_MODE, kek, GCMParameterSpec(GCM_TAG_BITS, iv))
            val dek = cipher.doFinal(wrapped.copyOfRange(IV_SIZE, wrapped.size))
            require(dek.size == DEK_SIZE) { "unwrapped DEK must be 32 bytes, got ${dek.size}" }
            return dek
        } finally {
            wrapped.fill(0)
        }
    }

    /** Deletes the persisted wrapped DEK (does not touch any database). */
    fun deleteWrappedDek(): Boolean = dekFile.delete()

    /**
     * Returns the Keystore KEK, creating it on first use. StrongBox-backed is
     * preferred (and requested when [forceStrongBox] or API 30+ heuristics
     * allow); if the device has no StrongBox, the TEE-backed key is used.
     */
    private fun keystoreKek(forceStrongBox: Boolean): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore")
        ks.load(null)
        (ks.getEntry(alias, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }

        fun makeSpec(strongBox: Boolean): KeyGenParameterSpec {
            val b = KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
            if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                b.setIsStrongBoxBacked(true)
            }
            return b.build()
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            // Prefer StrongBox; fall back to a fresh TEE-backed spec when the
            // device does not provide a StrongBox implementation.
            try {
                return generate(ks, makeSpec(true))
            } catch (_: Exception) {
                if (forceStrongBox) throw IllegalStateException("StrongBox unavailable on this device")
            }
        }
        return generate(ks, makeSpec(false))
    }

    private fun generate(ks: KeyStore, spec: KeyGenParameterSpec): SecretKey {
        val kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        kg.init(spec)
        return kg.generateKey()
    }
}
