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

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopEverything()
                return START_NOT_STICKY
            }
            ACTION_START -> start(intent.getStringExtra(EXTRA_CONFIG) ?: return START_NOT_STICKY)
        }
        // Si el sistema mata el proceso, no lo reinicia solo: el usuario decide.
        return START_NOT_STICKY
    }

    private fun start(config: String) {
        createChannel()
        val notification = buildNotification(getString(R.string.notif_connecting))
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
        } else {
            startForeground(NOTIF_ID, notification)
        }
        acquireLocks()
        running = true
        lastError = ""
        // El arranque abre el micrófono y puede generar la identidad: fuera del hilo principal.
        Thread {
            val err = NativeBridge.start(config)
            handler.post {
                if (err.isNotEmpty()) {
                    Log.e(TAG, "no arrancó: $err")
                    lastError = err
                    stopEverything()
                } else {
                    handler.post(updater)
                }
            }
        }.start()
    }

    private val updater = object : Runnable {
        override fun run() {
            if (!running) return
            val st = NativeBridge.statusObject()
            val text = when (st.state) {
                "streaming" -> getString(R.string.notif_streaming, st.serverName)
                "pairing" -> getString(R.string.notif_pairing, st.sas ?: "")
                "error" -> st.message
                else -> getString(R.string.notif_connecting)
            }
            if (text != lastNotified) {
                lastNotified = text
                getSystemService(NotificationManager::class.java).notify(NOTIF_ID, buildNotification(text))
            }
            handler.postDelayed(this, 1000)
        }
    }

    private fun stopEverything() {
        running = false
        handler.removeCallbacks(updater)
        NativeBridge.stop()
        releaseLocks()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (running) {
            running = false
            handler.removeCallbacks(updater)
            NativeBridge.stop()
        }
        releaseLocks()
        super.onDestroy()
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

    private fun buildNotification(text: String): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this, 1, Intent(this, MicService::class.java).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_mic)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(Notification.Action.Builder(null, getString(R.string.stop), stop).build())
            .build()
    }

    companion object {
        private const val TAG = "PhoneMic"
        private const val CHANNEL_ID = "mic"
        private const val NOTIF_ID = 1
        const val ACTION_START = "dev.phonemic.START"
        const val ACTION_STOP = "dev.phonemic.STOP"
        const val EXTRA_CONFIG = "config"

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
