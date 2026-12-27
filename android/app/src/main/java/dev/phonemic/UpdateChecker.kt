package dev.phonemic

import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread
import org.json.JSONArray

/** Una versión de la app más nueva que la instalada. */
data class AppUpdate(val version: String, val url: String)

/**
 * Pregunta a GitHub si hay una versión nueva: al abrir la app y cada hora mientras
 * está en pantalla. Es la única conexión fuera de la red local, no manda ningún
 * dato y no descarga nada sola.
 */
object UpdateChecker {
    private const val TAG = "PhoneMic"
    // La lista, y no /latest, que ignora las versiones marcadas como prueba.
    private const val API = "https://api.github.com/repos/pateshito/phonemic/releases?per_page=10"
    private const val DOWNLOADS = "https://github.com/pateshito/phonemic/releases/"
    const val EVERY_MS = 60 * 60 * 1000L

    private val main = Handler(Looper.getMainLooper())
    private var lastCheck = 0L
    private var checking = false

    /** Se conserva al girar la pantalla. Solo se toca en el hilo principal. */
    var found: AppUpdate? = null
        private set
    /** Versión cuyo aviso se cerró; vuelve a salir cuando se abra la app de nuevo. */
    var dismissed: String? = null

    /** Milisegundos hasta que toque preguntar otra vez (0 = ahora). */
    fun dueIn(): Long =
        if (lastCheck == 0L) 0 else (lastCheck + EVERY_MS - SystemClock.elapsedRealtime()).coerceAtLeast(0)

    /** Llamar en el hilo principal; `onResult` también vuelve ahí. */
    fun check(current: String, onResult: () -> Unit) {
        if (checking) return
        checking = true
        lastCheck = SystemClock.elapsedRealtime()
        thread(name = "phonemic-update") {
            val result = runCatching { newest(fetch(), current) }
            main.post {
                checking = false
                result.onSuccess { found = it }
                    .onFailure { Log.i(TAG, "no se pudo buscar una versión nueva: $it") }
                onResult()
            }
        }
    }

    private fun fetch(): String {
        val c = URL(API).openConnection() as HttpURLConnection
        c.connectTimeout = 15_000
        c.readTimeout = 15_000
        c.setRequestProperty("Accept", "application/vnd.github+json")
        c.setRequestProperty("User-Agent", "PhoneMic")
        try {
            return c.inputStream.bufferedReader().use { it.readText() }
        } finally {
            c.disconnect()
        }
    }

    /** La versión más nueva que trae la app (algunas traen solo el programa del PC). */
    private fun newest(json: String, current: String): AppUpdate? {
        val mine = parse(current) ?: return null
        var best = mine
        var update: AppUpdate? = null
        val releases = JSONArray(json)
        for (i in 0 until releases.length()) {
            val r = releases.getJSONObject(i)
            val tag = r.optString("tag_name").removePrefix("v")
            val version = parse(tag) ?: continue
            if (r.optBoolean("draft") || compare(version, best) <= 0) continue
            val assets = r.optJSONArray("assets") ?: continue
            for (k in 0 until assets.length()) {
                val a = assets.getJSONObject(k)
                val url = a.optString("browser_download_url")
                // El .apk tiene que ser el de esa versión, y del repositorio.
                if (a.optString("name") == "phonemic-$tag.apk" && url.startsWith(DOWNLOADS)) {
                    best = version
                    update = AppUpdate(tag, url)
                }
            }
        }
        return update
    }

    private fun parse(v: String): List<Int>? {
        val parts = v.split('.').map { it.toIntOrNull() ?: return null }
        return parts.takeIf { it.size == 3 }
    }

    private fun compare(a: List<Int>, b: List<Int>): Int =
        a.zip(b).map { (x, y) -> x.compareTo(y) }.firstOrNull { it != 0 } ?: 0
}
