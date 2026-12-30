package tve.engine.core

import java.io.ByteArrayOutputStream

/**
 * Parses ISO/IEC 14496-15 AVCDecoderConfigurationRecord (avcC) into Annex-B CSD buffers
 * (csd-0 = SPS, csd-1 = PPS) and converts length-prefixed AVCC access units into Annex-B
 * NAL streams expected by Android MediaCodec H.264 decoders.
 */
object TVEAvccCodecConfig {
    data class H264Config(
        val nalLengthBytes: Int,
        val csd0Sps: ByteArray,
        val csd1Pps: ByteArray,
    )

    data class HevcConfig(
        val nalLengthBytes: Int,
        val csd0VpsSpsPps: ByteArray,
    )

    private val ANNEX_B_START_CODE = byteArrayOf(0, 0, 0, 1)

    fun parseHvcc(hvcc: ByteArray): HevcConfig? {
        if (hvcc.size < 23 || (hvcc[0].toInt() and 0xff) != 1) return null
        val nalLengthBytes = (hvcc[21].toInt() and 0x03) + 1
        if (nalLengthBytes == 3) return null
        val arrays = hvcc[22].toInt() and 0xff
        var offset = 23
        val sets = Array(3) { ByteArrayOutputStream() }
        for (i in 0 until arrays) {
            if (offset + 3 > hvcc.size) return null
            val nalType = hvcc[offset].toInt() and 0x3f
            val numNalus = ((hvcc[offset + 1].toInt() and 0xff) shl 8) or (hvcc[offset + 2].toInt() and 0xff)
            offset += 3
            for (j in 0 until numNalus) {
                if (offset + 2 > hvcc.size) return null
                val len = ((hvcc[offset].toInt() and 0xff) shl 8) or (hvcc[offset + 1].toInt() and 0xff)
                offset += 2
                if (len < 2 || offset + len > hvcc.size ||
                    ((hvcc[offset].toInt() and 255) ushr 1) != nalType ||
                    (hvcc[offset + 1].toInt() and 7) == 0) return null
                if (nalType in 32..34) {
                    val set = sets[nalType - 32]
                    set.write(ANNEX_B_START_CODE)
                    set.write(hvcc, offset, len)
                }
                offset += len
            }
        }
        if (offset != hvcc.size || sets.any { it.size() == 0 }) return null
        val csdOut = ByteArrayOutputStream(hvcc.size)
        for (group in sets) group.writeTo(csdOut)
        return HevcConfig(nalLengthBytes = nalLengthBytes, csd0VpsSpsPps = csdOut.toByteArray())
    }

    fun parseAvcc(avcc: ByteArray): H264Config? {
        if (avcc.size < 7 || (avcc[0].toInt() and 0xff) != 1) return null
        val nalLengthBytes = (avcc[4].toInt() and 0x03) + 1
        if (nalLengthBytes == 3) return null

        var offset = 5
        val spsCount = avcc[offset++].toInt() and 0x1f
        if (spsCount == 0) return null
        val spsOut = ByteArrayOutputStream()
        for (i in 0 until spsCount) {
            if (offset + 2 > avcc.size) return null
            val len = ((avcc[offset].toInt() and 0xff) shl 8) or (avcc[offset + 1].toInt() and 0xff)
            offset += 2
            if (len <= 0 || offset + len > avcc.size) return null
            spsOut.write(ANNEX_B_START_CODE)
            spsOut.write(avcc, offset, len)
            offset += len
        }

        if (offset >= avcc.size) return null
        val ppsCount = avcc[offset++].toInt() and 0xff
        if (ppsCount == 0) return null
        val ppsOut = ByteArrayOutputStream()
        for (i in 0 until ppsCount) {
            if (offset + 2 > avcc.size) return null
            val len = ((avcc[offset].toInt() and 0xff) shl 8) or (avcc[offset + 1].toInt() and 0xff)
            offset += 2
            if (len <= 0 || offset + len > avcc.size) return null
            ppsOut.write(ANNEX_B_START_CODE)
            ppsOut.write(avcc, offset, len)
            offset += len
        }

        return H264Config(
            nalLengthBytes = nalLengthBytes,
            csd0Sps = spsOut.toByteArray(),
            csd1Pps = ppsOut.toByteArray(),
        )
    }

    /**
     * Converts an owned length-prefixed AVCC access unit into Annex-B.
     * Four-byte prefixes are rewritten in place. Discard the input on failure.
     */
    fun avccSampleToAnnexB(payload: ByteArray, nalLengthBytes: Int): ByteArray? =
        avccSampleToAnnexB(payload, payload.size, nalLengthBytes)?.let { (buf, len) ->
            if (buf === payload && len == payload.size) buf else buf.copyOf(len)
        }

    /**
     * Converts the first `payloadLength` bytes of an owned length-prefixed AVCC access unit
     * into Annex-B. Four-byte prefixes are rewritten in place with zero allocation.
     */
    fun avccSampleToAnnexB(payload: ByteArray, payloadLength: Int, nalLengthBytes: Int): Pair<ByteArray, Int>? {
        if (payloadLength <= 0 || payloadLength > payload.size || (nalLengthBytes != 1 && nalLengthBytes != 2 && nalLengthBytes != 4)) return null
        if (nalLengthBytes == 4) {
            val valid = forEachNal(payload, payloadLength, nalLengthBytes) { start, _ ->
                ANNEX_B_START_CODE.copyInto(payload, start - nalLengthBytes)
            }
            return if (valid) payload to payloadLength else null
        }

        var nalCount = 0
        if (!forEachNal(payload, payloadLength, nalLengthBytes) { _, _ -> nalCount++ }) return null
        val size = payloadLength.toLong() + nalCount.toLong() * (4 - nalLengthBytes)
        if (size > Int.MAX_VALUE) return null
        val out = ByteArray(size.toInt())
        var written = 0
        forEachNal(payload, payloadLength, nalLengthBytes) { start, length ->
            ANNEX_B_START_CODE.copyInto(out, written)
            written += ANNEX_B_START_CODE.size
            payload.copyInto(out, written, start, start + length)
            written += length
        }
        return out to written
    }

    private inline fun forEachNal(payload: ByteArray, payloadLength: Int, nalLengthBytes: Int, visit: (Int, Int) -> Unit): Boolean {
        var offset = 0
        while (offset < payloadLength) {
            if (nalLengthBytes > payloadLength - offset) return false
            var nalLen = 0
            for (i in 0 until nalLengthBytes) {
                nalLen = (nalLen shl 8) or (payload[offset + i].toInt() and 0xff)
            }
            offset += nalLengthBytes
            if (nalLen <= 0 || nalLen > payloadLength - offset) return false
            visit(offset, nalLen)
            offset += nalLen
        }
        return true
    }
}
