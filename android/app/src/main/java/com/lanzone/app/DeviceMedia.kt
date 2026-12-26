package com.lanzone.app

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.ImageFormat
import android.graphics.PixelFormat
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import kotlin.math.max

private const val TAG = "LanZoneMedia"

/** 将摄像头/屏幕帧编码为 JPEG 并同时回调本地预览与网络发送。 */
private fun jpegOf(bitmap: Bitmap, maxSide: Int = 640): ByteArray {
    val scale = minOf(1f, maxSide.toFloat() / max(bitmap.width, bitmap.height))
    val out = if (scale < 1f) {
        Bitmap.createScaledBitmap(
            bitmap, (bitmap.width * scale).toInt().coerceAtLeast(1),
            (bitmap.height * scale).toInt().coerceAtLeast(1), true,
        )
    } else bitmap
    val stream = ByteArrayOutputStream()
    out.compress(Bitmap.CompressFormat.JPEG, 62, stream)
    return stream.toByteArray()
}

fun jpegToBase64(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.NO_WRAP)

/** Android 前后摄像头采集：Camera2 + JPEG ImageReader，尺寸按设备能力自适应。 */
class CameraStream(
    private val context: Context,
    private val onFrame: (ByteArray) -> Unit,
    private val onError: (String) -> Unit = {},
) {
    private val handler = Handler(Looper.getMainLooper())
    private val manager = context.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
    var facing: String = "front"
        private set
    private var reader: ImageReader? = null
    private var device: android.hardware.camera2.CameraDevice? = null
    private var session: android.hardware.camera2.CameraCaptureSession? = null
    private var running = false

    fun available(): Boolean = manager?.cameraIdList?.isNotEmpty() == true

    private fun pickSize(camId: String): android.util.Size {
        val fallback = android.util.Size(640, 480)
        val sizes = runCatching {
            manager?.getCameraCharacteristics(camId)
                ?.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(ImageFormat.JPEG)
        }.getOrNull() ?: return fallback
        // 优先选不超过 640x480 的最大尺寸，避免部分机型前置摄像头不支持 640x480
        return sizes.filter { it.width <= 640 && it.height <= 480 }
            .maxByOrNull { it.width.toLong() * it.height.toLong() }
            ?: sizes.minByOrNull { it.width.toLong() * it.height.toLong() }
            ?: fallback
    }

    fun start(facing: String = this.facing) {
        this.facing = facing
        stop()
        if (ContextCompat.checkSelfPermission(context, android.Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED
        ) {
            onError("尚未获得相机权限，请在「设置 → 权限管理」中开启后重试")
            return
        }
        val mgr = manager
        if (mgr == null) {
            onError("设备不支持摄像头服务")
            return
        }
        val id = mgr.cameraIdList.firstOrNull { camId ->
            runCatching {
                val c = mgr.getCameraCharacteristics(camId)
                val lens = c.get(CameraCharacteristics.LENS_FACING)
                if (facing == "front") lens == CameraCharacteristics.LENS_FACING_FRONT
                else lens == CameraCharacteristics.LENS_FACING_BACK
            }.getOrDefault(false)
        } ?: mgr.cameraIdList.firstOrNull()
        if (id == null) {
            onError("未找到可用摄像头")
            return
        }
        val size = pickSize(id)
        val r = ImageReader.newInstance(size.width, size.height, ImageFormat.JPEG, 2)
        r.setOnImageAvailableListener({ imgReader ->
            val image = imgReader.acquireLatestImage() ?: return@setOnImageAvailableListener
            runCatching {
                val buffer = image.planes[0].buffer
                val bytes = ByteArray(buffer.remaining())
                buffer.get(bytes)
                if (bytes.isNotEmpty()) onFrame(bytes)
            }.onFailure { Log.w(TAG, "读取摄像头帧失败", it) }
            image.close()
        }, handler)
        reader = r
        running = true

        runCatching {
            mgr.openCamera(id, object : android.hardware.camera2.CameraDevice.StateCallback() {
                override fun onOpened(cam: android.hardware.camera2.CameraDevice) {
                    if (!running) { cam.close(); return }
                    device = cam
                    runCatching {
                        val req = cam.createCaptureRequest(android.hardware.camera2.CameraDevice.TEMPLATE_PREVIEW)
                            .apply {
                                addTarget(r.surface)
                                set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
                            }
                        cam.createCaptureSession(listOf(r.surface), object : android.hardware.camera2.CameraCaptureSession.StateCallback() {
                            override fun onConfigured(s: android.hardware.camera2.CameraCaptureSession) {
                                session = s
                                runCatching {
                                    s.setRepeatingRequest(req.build(), null, handler)
                                }.onFailure { onError("启动摄像头预览失败：${it.message}") }
                            }
                            override fun onConfigureFailed(s: android.hardware.camera2.CameraCaptureSession) {
                                onError("摄像头配置失败（$facing），请检查相机权限或换个摄像头")
                            }
                        }, handler)
                    }.onFailure { onError("打开摄像头失败：${it.message}") }
                }
                override fun onDisconnected(cam: android.hardware.camera2.CameraDevice) {
                    cam.close()
                    onError("摄像头已断开")
                }
                override fun onError(cam: android.hardware.camera2.CameraDevice, error: Int) {
                    cam.close()
                    onError("摄像头错误（$error）")
                }
            }, handler)
        }.onFailure { onError("摄像头被系统拒绝：${it.message}") }
    }

    fun switchFacing() {
        start(if (facing == "front") "back" else "front")
    }

    fun stop() {
        running = false
        runCatching { session?.close() }
        runCatching { device?.close() }
        runCatching { reader?.close() }
        session = null
        device = null
        reader = null
    }
}

/**
 * Android 手机屏幕共享：MediaProjection + VirtualDisplay + RGBA8888 ImageReader。
 * 使用 RGBA_8888 并按 rowStride 安全拷贝，避免 RGB_565 在部分机型上导致的崩溃与花屏；
 * Android 14+ 启动前先以前台服务 mediaProjection 类型运行。
 */
class ScreenStream(
    private val activity: ComponentActivity,
    private val onFrame: (ByteArray) -> Unit,
    private val onError: (String) -> Unit = {},
) {
    private val handler = Handler(Looper.getMainLooper())
    private val projectionManager = activity.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
    private var projection: MediaProjection? = null
    private var reader: ImageReader? = null
    private var display: android.hardware.display.VirtualDisplay? = null
    var active: Boolean = false
        private set

    /**
     * Android 14+ 要求在 createVirtualDisplay 之前必须注册 MediaProjection.Callback，
     * 否则 getMediaProjection 后一启动采集就抛 IllegalStateException（表现为选完手机即退出/共享失败）。
     * 同时在系统或用户结束投屏（停止按钮/锁屏收回）时清理资源并通知上层停发帧。
     */
    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            active = false
            runCatching { display?.release() }
            display = null
            runCatching { reader?.close() }
            reader = null
            projection = null
            onFrame(ByteArray(0))
        }
    }

    val requestPermission: ActivityResultLauncher<Intent> =
        activity.registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            if (result.resultCode == Activity.RESULT_OK && result.data != null) {
                runCatching { startWithResult(result.data!!) }
                    .onFailure {
                        Log.e(TAG, "屏幕共享启动失败", it)
                        active = false
                        onError("屏幕共享启动失败：${it.message}")
                        onFrame(ByteArray(0))
                    }
            } else {
                active = false
                onFrame(ByteArray(0))
            }
        }

    fun requestStart() {
        val intent = runCatching { projectionManager?.createScreenCaptureIntent() }.getOrNull()
        if (intent == null) {
            onError("当前系统不支持屏幕共享")
            return
        }
        runCatching { LanZoneForegroundService.startForMediaProjection(activity) }
            .onFailure { Log.w(TAG, "前台服务类型切换失败", it) }
        runCatching { requestPermission.launch(intent) }
            .onFailure { onError("无法打开屏幕共享授权：${it.message}") }
    }

    private fun startWithResult(data: Intent) {
        stop()
        val metrics = activity.resources.displayMetrics
        val p = projectionManager?.getMediaProjection(Activity.RESULT_OK, data)
        if (p == null) {
            onError("屏幕共享授权失败")
            return
        }
        projection = p
        // 必须先注册回调再创建 VirtualDisplay（Android 14+ 强制要求）
        runCatching { p.registerCallback(projectionCallback, handler) }
            .onFailure { Log.w(TAG, "注册 MediaProjection 回调失败", it) }
        // 限制到 480p 以内，兼顾流畅度与加密控制帧体积
        val scale = minOf(1f, 480f / max(metrics.widthPixels, metrics.heightPixels))
        val w = (metrics.widthPixels * scale).toInt().coerceAtLeast(2)
        val h = (metrics.heightPixels * scale).toInt().coerceAtLeast(2)
        val r = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2)
        r.setOnImageAvailableListener({ imgReader ->
            val image = imgReader.acquireLatestImage() ?: return@setOnImageAvailableListener
            runCatching {
                val plane = image.planes[0]
                val rowStride = plane.rowStride
                val pixelStride = plane.pixelStride
                val bytes = ByteArray(plane.buffer.remaining())
                plane.buffer.get(bytes)
                val bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                if (pixelStride == 4 && rowStride == w * 4 && bytes.size >= w * h * 4) {
                    bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(bytes))
                } else {
                    // 逐行按 rowStride / pixelStride 解包，避免 stride padding 导致崩溃或花屏
                    val pixels = IntArray(w * h)
                    for (y in 0 until h) {
                        val rowStart = y * rowStride
                        if (rowStart + w * pixelStride > bytes.size) break
                        var x = 0
                        var off = rowStart
                        while (x < w) {
                            val a = bytes[off + 3].toInt() and 0xff
                            val r = bytes[off].toInt() and 0xff
                            val g = bytes[off + 1].toInt() and 0xff
                            val b = bytes[off + 2].toInt() and 0xff
                            pixels[y * w + x] = (a shl 24) or (r shl 16) or (g shl 8) or b
                            off += pixelStride
                            x++
                        }
                    }
                    bitmap.setPixels(pixels, 0, w, 0, 0, w, h)
                }
                onFrame(jpegOf(bitmap, 640))
                bitmap.recycle()
            }.onFailure { Log.w(TAG, "读取屏幕帧失败", it) }
            image.close()
        }, handler)
        reader = r
        display = p.createVirtualDisplay(
            "LanZoneScreen", w, h, metrics.densityDpi,
            android.hardware.display.DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            r.surface, null, handler,
        )
        active = display != null
    }

    fun stop() {
        active = false
        runCatching { display?.release() }
        runCatching { reader?.close() }
        runCatching { projection?.stop() }
        display = null
        reader = null
        projection = null
    }
}
