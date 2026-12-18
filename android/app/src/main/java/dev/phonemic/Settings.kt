package dev.phonemic

import android.content.Context
import android.os.Build
import org.json.JSONObject

/** Preferencias guardadas y su traducción a la configuración del motor. */
class Settings(context: Context) {
    private val prefs = context.getSharedPreferences("phonemic", Context.MODE_PRIVATE)
    private val filesDir = context.filesDir.absolutePath

    var mode: String
        get() = prefs.getString("mode", "usb")!!
        set(v) = prefs.edit().putString("mode", v).apply()
    var server: String
        get() = prefs.getString("server", "")!!
        set(v) = prefs.edit().putString("server", v).apply()
    /** Huella del PC elegido en la lista o por QR ("" si se escribió la IP a mano). */
    var expectedFingerprint: String
        get() = prefs.getString("expected_fp", "")!!
        set(v) = prefs.edit().putString("expected_fp", v).apply()
    var gainDb: Float
        get() = prefs.getFloat("gain_db", 0f)
        set(v) = prefs.edit().putFloat("gain_db", v).apply()
    var pcm: Boolean
        get() = prefs.getBoolean("pcm", false)
        set(v) = prefs.edit().putBoolean("pcm", v).apply()
    var noiseSuppression: Boolean
        get() = prefs.getBoolean("voice_preset", true)
        set(v) = prefs.edit().putBoolean("voice_preset", v).apply()
    var testTone: Boolean
        get() = prefs.getBoolean("test_tone", false)
        set(v) = prefs.edit().putBoolean("test_tone", v).apply()

    fun engineConfig(): String {
        val usb = mode == "usb"
        return JSONObject().apply {
            put("mode", mode)
            put("server", if (usb) "127.0.0.1" else server.trim())
            put("codec", if (pcm && usb) "pcm" else "opus")
            put("device_name", deviceName())
            put("files_dir", filesDir)
            put("gain_db", gainDb.toDouble())
            // VOICE_COMMUNICATION activa la cancelación de eco y ruido del celular.
            // Sin procesamiento: UNPROCESSED existe desde Android 10; antes, el más
            // limpio es VOICE_RECOGNITION.
            val raw = if (Build.VERSION.SDK_INT >= 29) "unprocessed" else "voice_recognition"
            put("input_preset", if (noiseSuppression) "voice_communication" else raw)
            if (testTone) put("test_tone_hz", 440.0)
            if (!usb && expectedFingerprint.isNotEmpty()) put("expected_fingerprint", expectedFingerprint)
        }.toString()
    }

    companion object {
        fun deviceName(): String {
            val maker = Build.MANUFACTURER.replaceFirstChar { it.uppercase() }
            val model = Build.MODEL
            return if (model.startsWith(maker, ignoreCase = true)) model else "$maker $model"
        }
    }
}
