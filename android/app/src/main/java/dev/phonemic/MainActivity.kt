package dev.phonemic

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.ProgressBar
import android.widget.RadioGroup
import android.widget.SeekBar
import android.widget.TextView
import android.widget.Toast

/**
 * Pantalla única: elegir USB o Wi-Fi, conectar, ver el nivel y confirmar el
 * código de emparejamiento. La interfaz completa llega en la Fase 6.
 */
class MainActivity : Activity() {
    private lateinit var settings: Settings
    private val handler = Handler(Looper.getMainLooper())

    private lateinit var stateView: TextView
    private lateinit var details: TextView
    private lateinit var vu: ProgressBar
    private lateinit var vuLabel: TextView
    private lateinit var toggle: Button
    private lateinit var mode: RadioGroup
    private lateinit var server: EditText
    private lateinit var usbHelp: TextView
    private lateinit var gain: SeekBar
    private lateinit var gainLabel: TextView
    private lateinit var pcm: CheckBox

    private var pairingDialog: AlertDialog? = null
    private var dialogSas: String? = null
    /** Nivel mostrado, con caída lenta para que el VU no parpadee. */
    private var shownDb = -60.0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        settings = Settings(this)

        stateView = findViewById(R.id.state)
        details = findViewById(R.id.details)
        vu = findViewById(R.id.vu)
        vuLabel = findViewById(R.id.vu_label)
        toggle = findViewById(R.id.toggle)
        mode = findViewById(R.id.mode)
        server = findViewById(R.id.server)
        usbHelp = findViewById(R.id.usb_help)
        gain = findViewById(R.id.gain)
        gainLabel = findViewById(R.id.gain_label)
        pcm = findViewById(R.id.pcm)
        val voice = findViewById<CheckBox>(R.id.voice_preset)
        val tone = findViewById<CheckBox>(R.id.test_tone)

        mode.check(if (settings.mode == "usb") R.id.mode_usb else R.id.mode_wifi)
        mode.setOnCheckedChangeListener { _, id ->
            settings.mode = if (id == R.id.mode_usb) "usb" else "wifi"
            updateModeViews()
        }
        server.setText(settings.server)
        voice.isChecked = settings.noiseSuppression
        voice.setOnCheckedChangeListener { _, c -> settings.noiseSuppression = c }
        pcm.isChecked = settings.pcm
        pcm.setOnCheckedChangeListener { _, c -> settings.pcm = c }
        tone.isChecked = settings.testTone
        tone.setOnCheckedChangeListener { _, c -> settings.testTone = c }

        gain.progress = settings.gainDb.toInt() + 20
        showGain()
        gain.setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
            override fun onProgressChanged(sb: SeekBar, p: Int, fromUser: Boolean) {
                settings.gainDb = (p - 20).toFloat()
                showGain()
                // Se aplica en vivo, sin reconectar.
                if (MicService.running) NativeBridge.setGainDb(settings.gainDb)
            }
            override fun onStartTrackingTouch(sb: SeekBar) {}
            override fun onStopTrackingTouch(sb: SeekBar) {}
        })

        toggle.setOnClickListener { if (MicService.running) MicService.stop(this) else connect() }

        findViewById<TextView>(R.id.fingerprint).text =
            getString(R.string.fingerprint, NativeBridge.fingerprint(filesDir.absolutePath))
        updateModeViews()
    }

    override fun onResume() {
        super.onResume()
        handler.post(poller)
    }

    override fun onPause() {
        handler.removeCallbacks(poller)
        super.onPause()
    }

    private fun showGain() {
        gainLabel.text = getString(R.string.gain, gain.progress - 20)
    }

    private fun updateModeViews() {
        val usb = settings.mode == "usb"
        usbHelp.visibility = if (usb) View.VISIBLE else View.GONE
        server.visibility = if (usb) View.GONE else View.VISIBLE
        pcm.isEnabled = usb
    }

    private fun connect() {
        settings.server = server.text.toString()
        if (settings.mode == "wifi" && settings.server.isBlank()) {
            Toast.makeText(this, R.string.need_server, Toast.LENGTH_SHORT).show()
            return
        }
        val needed = buildList {
            if (!settings.testTone && !granted(Manifest.permission.RECORD_AUDIO)) add(Manifest.permission.RECORD_AUDIO)
            if (needsLocalNetwork() && !granted(LOCAL_NETWORK)) add(LOCAL_NETWORK)
            if (Build.VERSION.SDK_INT >= 33 && !granted(Manifest.permission.POST_NOTIFICATIONS)) {
                add(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
        if (needed.isNotEmpty()) {
            requestPermissions(needed.toTypedArray(), REQ_PERMS)
            return
        }
        MicService.start(this, settings.engineConfig())
    }

    private fun granted(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    private fun needsLocalNetwork() = settings.mode == "wifi" && Build.VERSION.SDK_INT >= 37

    override fun onRequestPermissionsResult(code: Int, perms: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, perms, results)
        if (code != REQ_PERMS) return
        // La notificación es opcional; el micrófono y la red local no.
        when {
            !settings.testTone && !granted(Manifest.permission.RECORD_AUDIO) ->
                Toast.makeText(this, R.string.need_mic, Toast.LENGTH_LONG).show()
            needsLocalNetwork() && !granted(LOCAL_NETWORK) ->
                Toast.makeText(this, R.string.need_local_network, Toast.LENGTH_LONG).show()
            else -> MicService.start(this, settings.engineConfig())
        }
    }

    private val poller = object : Runnable {
        override fun run() {
            refresh()
            handler.postDelayed(this, 100)
        }
    }

    private fun refresh() {
        val running = MicService.running
        toggle.setText(if (running) R.string.stop else R.string.connect)
        mode.isEnabled = !running
        for (i in 0 until mode.childCount) mode.getChildAt(i).isEnabled = !running
        server.isEnabled = !running

        if (!running) {
            val err = MicService.lastError
            stateView.text = if (err.isEmpty()) getString(R.string.state_idle) else getString(R.string.state_error)
            details.text = err
            setLevel(-100.0)
            dismissPairing()
            return
        }

        val st = NativeBridge.statusObject()
        stateView.text = when (st.state) {
            "streaming" -> getString(R.string.state_streaming, st.serverName)
            "pairing" -> getString(R.string.state_pairing)
            "error" -> getString(R.string.state_error)
            else -> getString(R.string.state_connecting)
        }
        details.text = if (st.state == "streaming") {
            getString(R.string.details_streaming, st.message, st.pcBufferMs, st.pcJitterMs, st.lostPct, st.rttMs)
        } else {
            st.message
        }
        setLevel(st.levelDb)

        val sas = st.sas
        if (sas != null && sas != dialogSas) showPairing(st.serverName, sas)
        if (sas == null) dismissPairing()
    }

    private fun setLevel(db: Double) {
        // Subida inmediata, bajada de ~20 dB/s (se llama cada 100 ms).
        shownDb = if (db > shownDb) db else maxOf(db, shownDb - 2.0)
        val clamped = shownDb.coerceIn(-60.0, 0.0)
        vu.progress = (clamped + 60).toInt()
        vuLabel.text = getString(R.string.level, clamped)
    }

    private fun showPairing(peer: String, sas: String) {
        dismissPairing()
        dialogSas = sas
        pairingDialog = AlertDialog.Builder(this)
            .setTitle(getString(R.string.pairing_title, peer))
            .setMessage(getString(R.string.pairing_message, sas))
            .setCancelable(false)
            .setPositiveButton(R.string.pairing_yes) { _, _ -> NativeBridge.replyPairing(true) }
            .setNegativeButton(R.string.pairing_no) { _, _ -> NativeBridge.replyPairing(false) }
            .show()
    }

    private fun dismissPairing() {
        pairingDialog?.dismiss()
        pairingDialog = null
        dialogSas = null
    }

    companion object {
        private const val REQ_PERMS = 1
        private const val LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"
    }
}
