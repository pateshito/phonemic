package dev.phonemic

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.media.Image
import android.media.ImageReader
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.util.Size
import android.view.Gravity
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.Button
import android.widget.FrameLayout
import android.widget.TextView
import kotlin.math.abs

/**
 * Lee el QR que muestra el PC, sin salir de la app. Las imágenes se analizan en el
 * celular y no se guardan. Devuelve el enlace `phonemic://…` en `data`.
 */
class ScanActivity : Activity() {
    private lateinit var frame: FrameLayout
    private lateinit var preview: SurfaceView
    private lateinit var message: TextView

    // La cámara y la lectura van en su propio hilo; solo ahí se tocan estos campos.
    private var thread: HandlerThread? = null
    private var worker: Handler? = null
    private var camera: CameraDevice? = null
    private var reader: ImageReader? = null
    private val decoder = QrDecoder()

    /** La pantalla está visible: si la cámara termina de abrirse después, se cierra. */
    @Volatile private var active = false
    private var surfaceReady = false
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_scan)
        frame = findViewById(R.id.scan_frame)
        preview = findViewById(R.id.scan_preview)
        message = findViewById(R.id.scan_message)
        findViewById<Button>(R.id.scan_cancel).setOnClickListener { finish() }
        preview.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(h: SurfaceHolder) {}
            override fun surfaceChanged(h: SurfaceHolder, format: Int, w: Int, height: Int) {
                // La cámara necesita la superficie ya con el tamaño pedido.
                if (w == PREVIEW.width && height == PREVIEW.height) {
                    surfaceReady = true
                    openCamera()
                }
            }
            override fun surfaceDestroyed(h: SurfaceHolder) {
                surfaceReady = false
                closeCamera()
            }
        })
        preview.holder.setFixedSize(PREVIEW.width, PREVIEW.height)
        frame.addOnLayoutChangeListener { _, l, t, r, b, ol, ot, or, ob ->
            if (r - l != or - ol || b - t != ob - ot) frame.post { fitPreview() }
        }
        if (!granted() && savedInstanceState == null) requestPermissions(arrayOf(Manifest.permission.CAMERA), 1)
    }

    override fun onResume() {
        super.onResume()
        active = true
        openCamera()
    }

    override fun onPause() {
        active = false
        closeCamera()
        super.onPause()
    }

    override fun onRequestPermissionsResult(code: Int, perms: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, perms, results)
        if (granted()) {
            message.setText(R.string.scan_help)
            openCamera()
        } else {
            message.setText(R.string.scan_need_camera)
        }
    }

    private fun granted() = checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    private fun backCamera(manager: CameraManager): String? {
        val ids = manager.cameraIdList
        return ids.firstOrNull {
            manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) ==
                CameraMetadata.LENS_FACING_BACK
        } ?: ids.firstOrNull()
    }

    /** Llena la pantalla sin deformar la imagen (lo que sobra queda fuera). */
    private fun fitPreview() {
        val w = frame.width
        val h = frame.height
        if (w == 0 || h == 0) return
        val sensor = try {
            val m = getSystemService(CameraManager::class.java)
            backCamera(m)?.let { m.getCameraCharacteristics(it).get(CameraCharacteristics.SENSOR_ORIENTATION) }
        } catch (e: Exception) {
            null
        } ?: 90
        @Suppress("DEPRECATION")
        val screen = when (windowManager.defaultDisplay.rotation) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> 270
            else -> 0
        }
        val turned = abs(sensor - screen) % 180 == 90
        val imageW = if (turned) PREVIEW.height else PREVIEW.width
        val imageH = if (turned) PREVIEW.width else PREVIEW.height
        val scale = maxOf(w.toFloat() / imageW, h.toFloat() / imageH)
        preview.layoutParams =
            FrameLayout.LayoutParams((imageW * scale).toInt(), (imageH * scale).toInt(), Gravity.CENTER)
    }

    @SuppressLint("MissingPermission") // se comprueba en granted()
    private fun openCamera() {
        if (!active || !surfaceReady || !granted() || thread != null || done) return
        val t = HandlerThread("phonemic-scan").also { it.start() }
        val h = Handler(t.looper)
        thread = t
        worker = h
        val manager = getSystemService(CameraManager::class.java)
        try {
            val id = backCamera(manager) ?: return fail("este celular no tiene cámara")
            val sizes = manager.getCameraCharacteristics(id)
                .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(ImageFormat.YUV_420_888).orEmpty()
            val size = sizes.minByOrNull { abs(it.width * it.height - PREVIEW.width * PREVIEW.height) } ?: PREVIEW
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(c: CameraDevice) {
                    if (!active) return c.close()
                    camera = c
                    try {
                        startSession(c, size, h)
                    } catch (e: Exception) {
                        fail(e.toString())
                    }
                }
                override fun onDisconnected(c: CameraDevice) {
                    c.close()
                    fail("otra app está usando la cámara")
                }
                override fun onError(c: CameraDevice, error: Int) {
                    c.close()
                    fail("error $error")
                }
            }, h)
        } catch (e: Exception) { // CameraAccessException, o la cámara bloqueada por el sistema
            fail(e.toString())
        }
    }

    @Suppress("DEPRECATION") // la alternativa pide Android 9 y la app funciona desde el 8
    private fun startSession(c: CameraDevice, size: Size, h: Handler) {
        val images = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 2)
        reader = images
        images.setOnImageAvailableListener({ r ->
            try {
                r.acquireLatestImage()?.use(::analyze)
            } catch (e: IllegalStateException) {
                Log.d(TAG, "imagen descartada: $e") // la cámara se estaba cerrando
            }
        }, h)
        val surface = preview.holder.surface
        c.createCaptureSession(listOf(surface, images.surface), object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(s: CameraCaptureSession) {
                try {
                    val request = c.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
                    request.addTarget(surface)
                    request.addTarget(images.surface)
                    request.set(
                        CaptureRequest.CONTROL_AF_MODE,
                        CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
                    )
                    s.setRepeatingRequest(request.build(), null, h)
                } catch (e: Exception) {
                    if (active) fail(e.toString())
                }
            }
            override fun onConfigureFailed(s: CameraCaptureSession) = fail("no se pudo iniciar")
        }, h)
    }

    private fun closeCamera() {
        val t = thread ?: return
        val h = worker
        thread = null
        worker = null
        h?.post {
            camera?.close()
            camera = null
            reader?.close()
            reader = null
            t.quitSafely()
        }
        // Al girar la pantalla se vuelve a abrir enseguida: antes tiene que soltarse.
        t.join(1000)
    }

    private fun analyze(image: Image) {
        val y = image.planes[0]
        val bytes = ByteArray(y.buffer.remaining())
        y.buffer.get(bytes)
        val text = decoder.decode(bytes, y.rowStride, image.width, image.height) ?: return
        runOnUiThread { found(text) }
    }

    private fun found(text: String) {
        if (done || !active) return
        val uri = Uri.parse(text)
        if (uri.scheme != "phonemic") {
            message.setText(R.string.scan_other)
            return
        }
        done = true
        setResult(RESULT_OK, Intent().setData(uri))
        finish()
    }

    private fun fail(why: String) {
        Log.w(TAG, "cámara: $why")
        runOnUiThread { if (active) message.text = getString(R.string.scan_failed, why) }
    }

    companion object {
        private const val TAG = "PhoneMic"
        /** Tamaño que todas las cámaras ofrecen y que alcanza para leer el QR. */
        private val PREVIEW = Size(1280, 720)
    }
}
