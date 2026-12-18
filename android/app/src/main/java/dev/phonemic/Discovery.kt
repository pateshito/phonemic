package dev.phonemic

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.net.Inet4Address

/** Un PC con PhoneMic encontrado en la red. */
data class FoundPc(val name: String, val host: String, val port: Int, val fingerprint: String) {
    /** Lo que va en el campo "IP del PC". */
    val address: String get() = if (port == DEFAULT_PORT) host else "$host:$port"

    companion object {
        const val DEFAULT_PORT = 47820
    }
}

/**
 * Busca PCs que anuncian `_phonemic._udp` por mDNS, con el NsdManager del sistema
 * (no hace falta MulticastLock ni librerías). Avisa en el hilo principal.
 */
class Discovery(context: Context, private val onChange: (List<FoundPc>) -> Unit) {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val found = LinkedHashMap<String, FoundPc>()
    /** NsdManager resuelve de a uno: el resto espera en cola. */
    private val pending = ArrayDeque<NsdServiceInfo>()
    private var resolving = false
    private var listener: NsdManager.DiscoveryListener? = null

    fun start() {
        if (listener != null) return
        val l = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(type: String) {}
            override fun onDiscoveryStopped(type: String) {}
            override fun onStartDiscoveryFailed(type: String, code: Int) {
                Log.w(TAG, "no se pudo buscar en la red: $code")
                main.post { listener = null }
            }
            override fun onStopDiscoveryFailed(type: String, code: Int) {}
            override fun onServiceFound(info: NsdServiceInfo) {
                main.post {
                    pending.addLast(info)
                    resolveNext()
                }
            }
            override fun onServiceLost(info: NsdServiceInfo) {
                main.post {
                    if (found.remove(info.serviceName) != null) onChange(found.values.toList())
                }
            }
        }
        listener = l
        nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, l)
    }

    fun stop() {
        listener?.let { runCatching { nsd.stopServiceDiscovery(it) } }
        listener = null
        pending.clear()
        found.clear()
        onChange(emptyList())
    }

    @Suppress("DEPRECATION") // resolveService funciona en todas las versiones desde la API 26.
    private fun resolveNext() {
        if (resolving || listener == null) return
        val info = pending.removeFirstOrNull() ?: return
        resolving = true
        nsd.resolveService(info, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, code: Int) {
                main.post {
                    resolving = false
                    resolveNext()
                }
            }
            override fun onServiceResolved(info: NsdServiceInfo) {
                main.post {
                    resolving = false
                    val host = info.host
                    // Solo IPv4: es lo que anuncia el PC.
                    if (host is Inet4Address && listener != null) {
                        val attrs = info.attributes
                        val fp = attrs["fp"]?.let { String(it) } ?: ""
                        val name = attrs["n"]?.let { String(it) } ?: info.serviceName
                        found[info.serviceName] = FoundPc(name, host.hostAddress ?: "", info.port, fp)
                        onChange(found.values.toList())
                    }
                    resolveNext()
                }
            }
        })
    }

    companion object {
        private const val TAG = "PhoneMic"
        private const val SERVICE_TYPE = "_phonemic._udp"
    }
}
