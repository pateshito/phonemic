package dev.phonemic

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import java.util.concurrent.Executors

/**
 * Servicio en primer plano: mantiene el micrófono y la red vivos con la
 * pantalla apagada. Todo el audio lo maneja el motor en Rust; acá solo hay
 * ciclo de vida, notificación y "locks".
 */
class MicService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var lastNotified = ""
    private var lastMuted = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopEverything()
                return START_NOT_STICKY
            }
            ACTION_TOGGLE_MUTE -> {
                if (running) {
                    NativeBridge.setMuted(!NativeBridge.statusObject().muted)
                    refreshNotification()
                } else {
                    stopSelf() // notificación vieja: no hay nada que silenciar
                }
            }
            ACTION_START -> start(intent.getStringExtra(EXTRA_CONFIG) ?: return START_NOT_STICKY)
        }
        // Si el sistema mata el proceso, no lo reinicia solo: el usuario decide.
        return START_NOT_STICKY
    }

    private fun start(config: String) {
        createChannel()
        lastNotified = getString(R.string.notif_connecting)
        val notification = buildNotification(lastNotified, muted = false)
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
        } else {
            startForeground(NOTIF_ID, notification)
        }
        if (running) return // doble toque en Conectar
        acquireLocks()
        running = true
        lastError = ""
        val session = ++sessionId
        // El arranque abre el micrófono y puede generar la identidad: fuera del hilo principal.
        engineThread.execute {
            val err = NativeBridge.start(config)
            handler.post {
                // Si mientras tanto tocaron Detener, el `stop` ya está en la cola.
                if (!running || session != sessionId) return@post
                if (err.isNotEmpty()) {
                    Log.e(TAG, "no arrancó: $err")
                    lastError = err
                    stopEverything()
                } else {
                    handler.post(updater)
                }
            }
        }
    }

    private val updater = object : Runnable {
        override fun run() {
            if (!running) return
            refreshNotification()
            if (running) handler.postDelayed(this, 1000)
        }
    }

    private fun refreshNotification() {
        val st = NativeBridge.statusObject()
        if (st.state == "error") {
            // Error sin reintento (rechazo, versión, otro celular tomó el lugar): no
            // tiene sentido seguir con el micrófono abierto. La app muestra el motivo.
            lastError = st.message
            stopEverything()
            return
        }
        val text = when {
            st.state == "pairing" -> getString(R.string.notif_pairing, st.sas ?: "")
            st.state != "streaming" -> getString(R.string.notif_connecting)
            st.muted -> getString(R.string.notif_muted, st.serverName)
            else -> getString(R.string.notif_streaming, st.serverName)
        }
        if (text != lastNotified || st.muted != lastMuted) {
            lastNotified = text
            lastMuted = st.muted
            getSystemService(NotificationManager::class.java).notify(NOTIF_ID, buildNotification(text, st.muted))
        }
    }

    private fun stopEverything() {
        stopEngine()
        releaseLocks()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (running) stopEngine()
        releaseLocks()
        super.onDestroy()
    }

    /** Cerrar la sesión puede tardar un par de segundos: nunca en el hilo principal. */
    private fun stopEngine() {
        running = false
        handler.removeCallbacks(updater)
        engineThread.execute { NativeBridge.stop() }
    }

    private fun acquireLocks() {
        val pm = getSystemService(PowerManager::class.java)
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "PhoneMic:audio").apply {
            setReferenceCounted(false)
            acquire()
        }
        // Sin esto, el Wi-Fi entra en ahorro de energía y la latencia sube a cientos de ms.
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val wifiMode = if (Build.VERSION.SDK_INT >= 29) {
            WifiManager.WIFI_MODE_FULL_LOW_LATENCY
        } else {
            WifiManager.WIFI_MODE_FULL_HIGH_PERF
        }
        wifiLock = wm.createWifiLock(wifiMode, "PhoneMic:wifi").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun releaseLocks() {
        wakeLock?.let { if (it.isHeld) it.release() }
        wifiLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
        wifiLock = null
    }

    private fun createChannel() {
        val nm = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(CHANNEL_ID, getString(R.string.channel_name), NotificationManager.IMPORTANCE_LOW)
        channel.setShowBadge(false)
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(text: String, muted: Boolean): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this, 1, Intent(this, MicService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE,
        )
        val mute = PendingIntent.getService(
            this, 2, Intent(this, MicService::class.java).setAction(ACTION_TOGGLE_MUTE), PendingIntent.FLAG_IMMUTABLE,
        )
        val muteLabel = getString(if (muted) R.string.unmute else R.string.mute)
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_mic)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(Notification.Action.Builder(null, muteLabel, mute).build())
            .addAction(Notification.Action.Builder(null, getString(R.string.stop), stop).build())
            .build()
    }

    companion object {
        private const val TAG = "PhoneMic"
        private const val CHANNEL_ID = "mic"
        private const val NOTIF_ID = 1
        const val ACTION_START = "dev.phonemic.START"
        const val ACTION_STOP = "dev.phonemic.STOP"
        const val ACTION_TOGGLE_MUTE = "dev.phonemic.TOGGLE_MUTE"
        const val EXTRA_CONFIG = "config"

        /**
         * Un solo hilo para arrancar y detener el motor: así un "Detener" durante el
         * arranque se ejecuta después, y no deja el micrófono abierto sin servicio.
         */
        private val engineThread = Executors.newSingleThreadExecutor()
        /** Distingue cada arranque, para ignorar resultados de uno ya detenido. */
        private var sessionId = 0

        /** Lo lee la interfaz para saber si hay que mostrar "Detener". */
        @Volatile var running = false
            private set

        /** Último error de arranque (permiso, micrófono ocupado…). */
        @Volatile var lastError = ""

        fun start(context: Context, configJson: String) {
            val i = Intent(context, MicService::class.java)
                .setAction(ACTION_START)
                .putExtra(EXTRA_CONFIG, configJson)
            context.startForegroundService(i)
        }

        fun stop(context: Context) {
            context.startService(Intent(context, MicService::class.java).setAction(ACTION_STOP))
        }
    }
}
