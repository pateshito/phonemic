package dev.phonemic

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Color
import android.net.Uri
import android.text.Editable
import android.text.TextWatcher
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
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
    private lateinit var mute: Button
    private var shownMuted: Boolean? = null
    private var shownUpdate: AppUpdate? = null
    private lateinit var mode: RadioGroup
    private lateinit var server: EditText
    private lateinit var usbHelp: TextView
    private lateinit var gain: SeekBar
    private lateinit var gainLabel: TextView
    private lateinit var pcm: CheckBox
    private lateinit var foundLabel: TextView
    private lateinit var foundList: LinearLayout
    private lateinit var search: Button
    private lateinit var scan: Button
    private lateinit var discovery: Discovery
    /** Para distinguir cuando el código cambia el campo de cuando lo edita el usuario. */
    private var settingServer = false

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
        mute = findViewById(R.id.mute)
        mode = findViewById(R.id.mode)
        server = findViewById(R.id.server)
        usbHelp = findViewById(R.id.usb_help)
        gain = findViewById(R.id.gain)
        gainLabel = findViewById(R.id.gain_label)
        pcm = findViewById(R.id.pcm)
        foundLabel = findViewById(R.id.found_label)
        foundList = findViewById(R.id.found)
        search = findViewById(R.id.search)
        discovery = Discovery(this, ::showFound)
        search.setOnClickListener { startDiscovery(askPermission = true) }
        scan = findViewById(R.id.scan)
        scan.setOnClickListener {
            @Suppress("DEPRECATION") // la alternativa necesita AndroidX
            startActivityForResult(Intent(this, ScanActivity::class.java), REQ_SCAN)
        }
        val voice = findViewById<CheckBox>(R.id.voice_preset)
        val tone = findViewById<CheckBox>(R.id.test_tone)

        mode.check(if (settings.mode == "usb") R.id.mode_usb else R.id.mode_wifi)
        mode.setOnCheckedChangeListener { _, id ->
            settings.mode = if (id == R.id.mode_usb) "usb" else "wifi"
            updateModeViews()
            if (settings.mode == "wifi") startDiscovery(askPermission = false) else discovery.stop()
        }
        setServer(settings.server)
        server.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun afterTextChanged(s: Editable?) {
                // IP escrita a mano: ya no sabemos qué huella esperar.
                if (!settingServer) {
                    settings.expectedFingerprint = ""
                    settings.server = s.toString() // que no se pierda al girar la pantalla
                }
            }
        })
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

        mute.setOnClickListener {
            if (MicService.running) NativeBridge.setMuted(!NativeBridge.statusObject().muted)
            refresh()
        }

        findViewById<TextView>(R.id.fingerprint).text =
            getString(R.string.fingerprint, NativeBridge.fingerprint(filesDir.absolutePath))
        updateModeViews()
        findViewById<Button>(R.id.update_get).setOnClickListener {
            UpdateChecker.found?.let { openUrl(it.page) }
        }
        findViewById<Button>(R.id.update_later).setOnClickListener {
            UpdateChecker.dismissed = UpdateChecker.found?.version
            showUpdate()
        }
        // Al abrir la app se pregunta siempre; al girar la pantalla, no.
        if (savedInstanceState == null) {
            UpdateChecker.dismissed = null
            UpdateChecker.check(versionName(), ::showUpdate)
        }
        showUpdate()
        handleLink(intent)
    }

    private fun versionName(): String = packageManager.getPackageInfo(packageName, 0).versionName ?: ""

    private fun openUrl(url: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, url, Toast.LENGTH_LONG).show()
        }
    }

    private fun showUpdate() {
        shownUpdate = UpdateChecker.found
        val u = shownUpdate?.takeIf { it.version != UpdateChecker.dismissed }
        findViewById<View>(R.id.update).visibility = if (u == null) View.GONE else View.VISIBLE
        if (u != null) findViewById<TextView>(R.id.update_text).text = getString(R.string.update_found, u.version)
    }

    /** Cada hora con la app en pantalla; si estuvo más tiempo en segundo plano, al volver. */
    private val updateTimer = object : Runnable {
        override fun run() {
            if (UpdateChecker.dueIn() == 0L) UpdateChecker.check(versionName(), ::showUpdate)
            handler.postDelayed(this, UpdateChecker.dueIn().coerceAtLeast(1000))
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleLink(intent)
    }

    override fun onResume() {
        super.onResume()
        handler.post(poller)
        handler.post(updateTimer)
        if (settings.mode == "wifi") startDiscovery(askPermission = false)
    }

    override fun onPause() {
        handler.removeCallbacks(poller)
        handler.removeCallbacks(updateTimer)
        discovery.stop()
        super.onPause()
    }

    override fun onDestroy() {
        // Al girar la pantalla se crea otra pantalla, que vuelve a mostrar la pregunta.
        dismissPairing()
        super.onDestroy()
    }

    private fun setServer(text: String) {
        settingServer = true
        server.setText(text)
        settingServer = false
    }

    /** Enlace `phonemic://ip:puerto?fp=…&n=…` del QR del PC. */
    private fun handleLink(intent: Intent?) {
        val uri: Uri = intent?.data ?: return
        if (uri.scheme != "phonemic") return
        intent.data = null // que no se vuelva a aplicar al rotar la pantalla
        applyLink(uri)
    }

    /** Vuelve del lector de QR. */
    @Deprecated("La alternativa necesita AndroidX")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        super.onActivityResult(code, result, data)
        val uri = data?.data ?: return
        // Lo escaneó el usuario desde aquí: se conecta directamente. Con un enlace que
        // abre otra app no, porque podría venir de una página web.
        if (code == REQ_SCAN && result == RESULT_OK && applyLink(uri)) connect()
    }

    private fun applyLink(uri: Uri): Boolean {
        val host = uri.host
        val fp = uri.getQueryParameter("fp")
        if (host.isNullOrEmpty() || fp.isNullOrEmpty()) {
            Toast.makeText(this, R.string.qr_invalid, Toast.LENGTH_LONG).show()
            return false
        }
        val port = if (uri.port > 0) uri.port else FoundPc.DEFAULT_PORT
        val name = uri.getQueryParameter("n") ?: host
        if (MicService.running) {
            // Cambiar de PC exige reconectar: antes se ignoraba y decía "Configurado".
            Toast.makeText(this, getString(R.string.qr_busy, name), Toast.LENGTH_LONG).show()
            return false
        }
        choosePc(FoundPc(name, host, port, fp))
        Toast.makeText(this, getString(R.string.qr_configured, name), Toast.LENGTH_LONG).show()
        return true
    }

    private fun choosePc(pc: FoundPc) {
        if (MicService.running) return
        mode.check(R.id.mode_wifi)
        settings.mode = "wifi"
        setServer(pc.address)
        settings.server = pc.address
        settings.expectedFingerprint = pc.fingerprint
        updateModeViews()
    }

    private fun startDiscovery(askPermission: Boolean) {
        if (needsLocalNetwork() && !granted(LOCAL_NETWORK)) {
            // Android 17+: buscar en la red local también pide el permiso.
            if (askPermission) requestPermissions(arrayOf(LOCAL_NETWORK), REQ_SEARCH)
            search.visibility = View.VISIBLE
            foundLabel.text = ""
            return
        }
        search.visibility = View.GONE
        foundLabel.setText(R.string.searching)
        discovery.start()
    }

    private fun showFound(pcs: List<FoundPc>) {
        foundList.removeAllViews()
        if (settings.mode != "wifi") return
        foundLabel.setText(if (pcs.isEmpty()) R.string.searching else R.string.found_pcs)
        for (pc in pcs) {
            val b = Button(this, null, 0, android.R.style.Widget_Material_Button_Borderless_Colored)
            b.isAllCaps = false
            b.text = "${pc.name}  ·  ${pc.address}"
            b.setOnClickListener { choosePc(pc) }
            foundList.addView(b)
        }
    }

    private fun showGain() {
        gainLabel.text = getString(R.string.gain, gain.progress - 20)
    }

    private fun updateModeViews() {
        val usb = settings.mode == "usb"
        usbHelp.visibility = if (usb) View.VISIBLE else View.GONE
        server.visibility = if (usb) View.GONE else View.VISIBLE
        scan.visibility = if (usb) View.GONE else View.VISIBLE
        foundLabel.visibility = if (usb) View.GONE else View.VISIBLE
        foundList.visibility = if (usb) View.GONE else View.VISIBLE
        if (usb) search.visibility = View.GONE
        pcm.isEnabled = usb
    }

    private fun connect() {
        settings.server = server.text.toString()
        if (settings.mode == "wifi" && settings.server.isBlank()) {
            Toast.makeText(this, R.string.need_server, Toast.LENGTH_SHORT).show()
            return
        }
        val needed = buildList {
            // También con el tono de prueba: Android 14+ no deja arrancar el servicio sin él.
            if (!granted(Manifest.permission.RECORD_AUDIO)) add(Manifest.permission.RECORD_AUDIO)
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
        if (code == REQ_SEARCH) {
            if (granted(LOCAL_NETWORK)) startDiscovery(askPermission = false)
            return
        }
        if (code != REQ_PERMS) return
        // La notificación es opcional; el micrófono y la red local no.
        when {
            !granted(Manifest.permission.RECORD_AUDIO) ->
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
        // Si la respuesta llegó justo al girar la pantalla, la recibió la pantalla vieja.
        if (UpdateChecker.found != shownUpdate) showUpdate()
        val running = MicService.running
        toggle.setText(if (running) R.string.stop else R.string.connect)
        mode.isEnabled = !running
        for (i in 0 until mode.childCount) mode.getChildAt(i).isEnabled = !running
        server.isEnabled = !running
        scan.isEnabled = !running
        mute.visibility = if (running) View.VISIBLE else View.GONE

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
            "streaming" ->
                getString(if (st.muted) R.string.state_muted else R.string.state_streaming, st.serverName)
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
        showMute(st.muted)

        // El diálogo solo si hay que responder; si el celular ya verificó al PC
        // por QR, el código aparece en el texto para compararlo en el PC.
        val sas = if (st.sasNeedsAnswer) st.sas else null
        if (sas != null && sas != dialogSas) showPairing(st.serverName, sas)
        if (sas == null) dismissPairing()
    }

    private fun showMute(muted: Boolean) {
        if (muted == shownMuted) return
        shownMuted = muted
        mute.setText(if (muted) R.string.unmute else R.string.mute)
        mute.backgroundTintList = ColorStateList.valueOf(if (muted) getColor(R.color.muted) else buttonColor())
        mute.setTextColor(if (muted) Color.WHITE else toggle.currentTextColor)
    }

    /** Color normal de los botones en este tema (claro u oscuro). */
    private fun buttonColor(): Int {
        val a = obtainStyledAttributes(intArrayOf(android.R.attr.colorButtonNormal))
        return a.getColor(0, Color.LTGRAY).also { a.recycle() }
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
        private const val REQ_SEARCH = 2
        private const val REQ_SCAN = 3
        private const val LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK"
    }
}
