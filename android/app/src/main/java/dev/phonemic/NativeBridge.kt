package dev.phonemic

import org.json.JSONObject

/** Puente con el motor en Rust (libphonemic_android.so). Todo viaja como JSON. */
object NativeBridge {
    init {
        System.loadLibrary("phonemic_android")
    }

    /** Arranca el motor. Devuelve "" si salió bien, o el mensaje de error. */
    @JvmStatic external fun start(configJson: String): String
    @JvmStatic external fun stop()
    @JvmStatic external fun status(): String
    @JvmStatic external fun replyPairing(accept: Boolean): Boolean
    @JvmStatic external fun setGainDb(db: Float)
    @JvmStatic external fun setMuted(muted: Boolean)
    @JvmStatic external fun fingerprint(filesDir: String): String

    fun statusObject(): Status = Status(JSONObject(status()))
}

/** Vista tipada del JSON de estado. */
class Status(private val j: JSONObject) {
    val state: String get() = j.optString("state", "idle")
    val message: String get() = j.optString("message")
    val serverName: String get() = j.optString("server_name")
    val sas: String? get() = if (j.isNull("sas")) null else j.optString("sas").ifEmpty { null }
    val sasNeedsAnswer: Boolean get() = j.optBoolean("sas_needs_answer", false)
    val peerFingerprint: String get() = j.optString("peer_fingerprint")
    val capture: String get() = j.optString("capture")
    val levelDb: Double get() = j.optDouble("level_db", -100.0)
    val muted: Boolean get() = j.optBoolean("muted", false)
    val packetsSent: Long get() = j.optLong("packets_sent")
    val rttMs: Double get() = j.optDouble("rtt_ms")
    val pcBufferMs: Int get() = j.optInt("pc_buffer_ms")
    val pcJitterMs: Double get() = j.optDouble("pc_jitter_ms")
    val lostPct: Double get() = j.optDouble("lost_pct")
}
