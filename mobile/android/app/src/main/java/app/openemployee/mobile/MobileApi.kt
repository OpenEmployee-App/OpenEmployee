package app.openemployee.mobile

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.IOException
import java.net.URI
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import java.util.UUID
import java.util.concurrent.TimeUnit
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

private const val KEY = "openemployee.operator"
private fun ByteArray.hex() = joinToString("") { "%02x".format(it) }
private fun randomVerifier() = ByteArray(32).also { SecureRandom().nextBytes(it) }
    .let { Base64.getUrlEncoder().withoutPadding().encodeToString(it) }

internal fun origin(value: String): String {
    val uri = URI(value.trim())
    require(uri.scheme == "https" && !uri.host.isNullOrBlank() && uri.userInfo == null &&
        uri.rawQuery == null && uri.rawFragment == null && uri.rawPath in listOf("", "/") &&
        uri.port in -1..65535 && uri.port != 0 && !uri.rawAuthority.endsWith(":") &&
        !uri.rawAuthority.contains("%") && !uri.rawAuthority.contains("\\"))
    return "https://" + uri.rawAuthority
}

internal class Pairing(val server: String) {
    val verifier = randomVerifier()
    val challenge = MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray()).hex()
    val login = server + "/#mobile=" + challenge
    fun code(url: String): String? = runCatching {
        val uri = URI(url)
        require(uri.scheme == "openemployee" && uri.rawAuthority == "paired" &&
            uri.rawPath.isEmpty() && uri.rawFragment == null)
        val params = uri.rawQuery.split("&").map { it.substringBefore("=") to it.substringAfter("=") }
        require(params.size == 2 && params.toMap()["state"] == challenge)
        UUID.fromString(params.toMap()["code"]).toString()
    }.getOrNull()
}

internal fun signingBytes(device: String, nonce: String, time: Long, body: String) =
    "OpenEmployee mobile v1\n$device\n$nonce\n$time\n$body".toByteArray()

internal class Refused(val status: Int): Exception()
internal data class Session(val origin: String, val id: String, val expires: Long) {
    fun active() = expires > System.currentTimeMillis() / 1000L
}

internal fun exchangeExpiry(reply: JSONObject): Long {
    val value = reply.opt("expires_at")
    require(value is Int || value is Long)
    return (value as Number).toLong().also { require(it in 1..Long.MAX_VALUE / 1000) }
}

internal class MobileApi(private val client: OkHttpClient = OkHttpClient.Builder().retryOnConnectionFailure(false)
        .followRedirects(false).followSslRedirects(false).callTimeout(24, TimeUnit.SECONDS).build()) {
    private fun keystore() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    fun forget() = keystore().deleteEntry(KEY)

    fun exchange(pairing: Pairing, code: String): Session {
        val keys = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore")
            .apply {
                initialize(KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_SIGN)
                    .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256).build())
            }.generateKeyPair()
        // Android emits a DER SubjectPublicKeyInfo containing the uncompressed P-256 point.
        val point = keys.public.encoded.takeLast(65).toByteArray()
        require(point.first().toInt() == 4)
        val body = JSONObject().put("code", code).put("verifier", pairing.verifier)
            .put("public_key", point.hex()).toString()
        return Session(pairing.server, code, exchangeExpiry(send(pairing.server, "exchange", body, null)))
    }

    fun call(session: Session, request: JSONObject): JSONObject {
        if (!session.active()) throw Refused(401)
        val body = request.toString()
        if (body.toByteArray().size > 16 * 1024) throw Refused(413)
        return send(session.origin, "request", body, session)
    }

    private fun send(server: String, path: String, body: String, session: Session?): JSONObject {
        val builder = Request.Builder().url(origin(server) + "/api/v1/mobile/" + path)
            .header("Cache-Control","no-store")
            .post(body.toRequestBody("application/json".toMediaType()))
        if (session != null) {
            val nonce = UUID.randomUUID().toString()
            val ts = System.currentTimeMillis() / 1000L
            val key = keystore().getKey(KEY,null) as? PrivateKey ?: throw Refused(401)
            val signature = Signature.getInstance("SHA256withECDSA").apply {
                initSign(key)
                update(signingBytes(session.id,nonce,ts,body))
            }.sign()
            builder.header("Authorization","Bearer om_" + session.id)
                .header("X-OE-Nonce",nonce).header("X-OE-Timestamp",ts.toString())
                .header("X-OE-Signature",signature.hex())
        }
        return client.newCall(builder.build()).execute().use { response ->
            if (!response.isSuccessful) throw Refused(response.code)
            val source = response.body?.source() ?: throw IOException()
            if (source.request(4194305)) throw Refused(413)
            JSONObject(source.readUtf8())
        }
    }
}
