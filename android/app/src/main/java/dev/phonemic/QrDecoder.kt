package dev.phonemic

import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.LuminanceSource
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader

/** Busca un QR en una imagen en gris. Da igual cómo esté girado. */
class QrDecoder {
    private val reader = QRCodeReader()
    private val hints = mapOf(DecodeHintType.TRY_HARDER to true)
    private var inverted = false

    /** `gray`: un byte por píxel, con `stride` bytes por fila (la última puede venir más corta). */
    fun decode(gray: ByteArray, stride: Int, width: Int, height: Int): String? {
        val rows = if (gray.size >= stride * height) height else gray.size / stride
        val source: LuminanceSource = PlanarYUVLuminanceSource(gray, stride, rows, 0, 0, width, rows, false)
        // Una imagen sí y otra no se prueba en negativo: así se ve el QR en una terminal oscura.
        inverted = !inverted
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(if (inverted) source.invert() else source)), hints).text
        } catch (_: ReaderException) {
            null
        } finally {
            reader.reset()
        }
    }
}
