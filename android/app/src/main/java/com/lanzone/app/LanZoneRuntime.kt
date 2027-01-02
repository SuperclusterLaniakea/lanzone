package com.lanzone.app

import android.Manifest
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import org.json.JSONObject
import uniffi.lanzone_uniffi.CallInviteInfo
import uniffi.lanzone_uniffi.FileOfferInfo
import uniffi.lanzone_uniffi.LanZoneClient
import uniffi.lanzone_uniffi.LanZoneListener
import uniffi.lanzone_uniffi.PeerInfo
import uniffi.lanzone_uniffi.ReceiveModeBridge
import uniffi.lanzone_uniffi.appVersion
import uniffi.lanzone_uniffi.versionNotes

data class ChatMsg(
    val text: String,
    val outgoing: Boolean,
    val ts: Long,
    val kind: String = "text",      // text | image | file | folder
    val name: String = "",
    val path: String = "",
    val size: Long = 0L,
    val dataB64: String = "",
    val mime: String = "",
    val status: String = "",
)
val WB_PALETTE: List<Long> = listOf(
    0xFF1E293BL, 0xFFEF4444L, 0xFF3B82F6L, 0xFF10B981L,
    0xFFF59E0BL, 0xFF8B5CF6L, 0xFFEC4899L, 0xFF06B6D4L,
)

data class Stroke(
    val fromX: Float,
    val fromY: Float,
    val toX: Float,
    val toY: Float,
    val color: Long = 0xFF12B7F5L,
    val width: Float = 3f,
)
data class MeetingState(
    val id: String,
    val title: String,
    val host: String,
    val members: List<String>,
    val screenSharer: String?,
    val activeSpeaker: String,
)

data class SharedEntry(
    val name: String,
    val path: String,
    val size: Long,
    val category: String,
)

/** 传输进度 HUD 状态：paused 仅对本机为发送端的传输生效。 */
data class TransferHud(val id: String, val received: Long, val total: Long, val paused: Boolean)

/** 持有 UniFFI 客户端并把事件转换为 Compose 可观察状态。 */
class LanZoneRuntime : LanZoneListener {
    companion object {
        @Volatile
        var nativeLoaded: Boolean = false
            private set
        var nativeLoadError: String? = null
            private set

        // UniFFI Kotlin 绑定通过 JNA loadIndirect 自动加载 liblanzone_uniffi.so，
        // 不是 JNI System.loadLibrary。这里用一次 appVersion() 触发 JNA 加载与
        // checksum 校验，并捕获 Throwable（含 UnsatisfiedLinkError / LinkageError），
        // 避免原生库缺失或校验失败时 Activity 构造阶段直接闪退。
        init {
            runCatching { uniffi.lanzone_uniffi.appVersion() }
                .onSuccess { nativeLoaded = true }
                .onFailure {
                    nativeLoadError = it.message ?: it.toString()
                    android.util.Log.e("LanZone", "原生库加载失败", it)
                }
        }

    }

    private var client: LanZoneClient? = null
    // UniFFI 回调全部在后台线程执行，Compose 状态必须在主线程修改，
    // 否则邻居上线/收消息/来电时会 ConcurrentModificationException 闪退。
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())

    /** 已在主线程返回 false 继续执行；否则派发到主线程并返回 true 让调用方 return。 */
    private fun onUi(block: () -> Unit): Boolean {
        if (android.os.Looper.myLooper() == android.os.Looper.getMainLooper()) return false
        mainHandler.post(block)
        return true
    }

    val ready = mutableStateOf(false)
    val myId = mutableStateOf("")
    val zoneId = mutableStateOf("")
    val peers = mutableStateListOf<PeerInfo>()
    /** 黑名单 node_id：拉黑后对方发起的对话、语音、视频与会议全部静默。 */
    val blacklist = mutableStateListOf<String>()
    val messages = mutableStateMapOf<String, MutableList<ChatMsg>>()
    val offers = mutableStateListOf<FileOfferInfo>()
    /** 当前传输进度 HUD（发送端可暂停/恢复，两端均可取消） */
    val transferHud = mutableStateOf<TransferHud?>(null)
    val incomingCall = mutableStateOf<CallInviteInfo?>(null)
    val activeCallPeer = mutableStateOf<String?>(null)
    val activeSessionId = mutableStateOf<String?>(null)
    val activeCallVideo = mutableStateOf(false)
    val audioMuted = mutableStateOf(false)
    val handRaised = mutableStateOf(false)
    val screenFrames = mutableStateMapOf<String, String>()
    val remoteCameraFrames = mutableStateMapOf<String, String>()
    val localCameraFrame = mutableStateOf<String?>(null)
    val cameraFacing = mutableStateOf("front")
    val cameraEnabled = mutableStateOf(false)
    val screenSharingCall = mutableStateOf(false)
    val strokes = mutableStateListOf<Stroke>()
    val wbColor = mutableStateOf(0xFF12B7F5L)
    val wbWidth = mutableStateOf(3f)
    val wbEraser = mutableStateOf(false)
    private var cameraStream: CameraStream? = null
    private var screenStream: ScreenStream? = null
    private var cameraTargetPeer: String? = null
    private var cameraSessionId: String? = null
    private var cameraMeetingId: String? = null
    private var cameraMeetingPeers: List<String> = emptyList()
    private var activityRef: MainActivity? = null
    private var screenShareTargets: List<String> = emptyList()
    private var screenShareMeetingId: String? = null
    private var frameSeq: Long = 0
    val toast = mutableStateOf<String?>(null)
    /** 麦克风/相机权限缺失或被拒时的显式提示，避免无声/黑屏且用户不知道原因。 */
    val permissionNotice = mutableStateOf<String?>(null)
    val guestQrSvg = mutableStateOf<String?>(null)
    val diagnosticsJson = mutableStateOf<String?>(null)
    val version = mutableStateOf(if (nativeLoaded) runCatching { appVersion() }.getOrDefault("0.5.0") else "0.5.0")
    val releaseNotes = mutableStateOf(
        if (nativeLoaded) runCatching { versionNotes() }.getOrDefault("版本信息不可用")
        else "原生库未加载：${nativeLoadError ?: "未知错误"}"
    )
    val meeting = mutableStateOf<MeetingState?>(null)
    val incomingMeeting = mutableStateOf<MeetingState?>(null)
    private val meetingDeclined = mutableSetOf<String>()
    val meetingScreenFrame = mutableStateOf<String?>(null)
    val meetingCameraFrames = mutableStateMapOf<String, String>()
    val meetingMuted = mutableStateMapOf<String, Boolean>()
    val meetingSelfMuted = mutableStateOf(false)
    val meetingSharing = mutableStateOf(false)
    val meetingCameraOn = mutableStateOf(false)
    val meetingWbStrokes = mutableStateListOf<Stroke>()
    val meetingWbVisible = mutableStateOf(false)
    val groupMessages = mutableStateListOf<ChatMsg>()
    val neighborShares = mutableStateMapOf<String, Pair<String, List<SharedEntry>>>()
    val browsePeer = mutableStateOf("")
    val browsePath = mutableStateOf("")
    val browseEntries = mutableStateListOf<SharedEntry>()
    val browseStack = mutableStateListOf<Pair<String, String>>()

    fun isBlocked(nodeId: String): Boolean = blacklist.contains(nodeId)

    fun loadBlacklist(context: android.content.Context) {
        val prefs = context.getSharedPreferences("lanzone_ui", android.content.Context.MODE_PRIVATE)
        val saved = prefs.getStringSet("blacklist", emptySet()).orEmpty().toList()
        blacklist.clear()
        blacklist.addAll(saved)
    }

    private fun saveBlacklist() {
        val ctx = appContext ?: return
        ctx.getSharedPreferences("lanzone_ui", android.content.Context.MODE_PRIVATE)
            .edit().putStringSet("blacklist", blacklist.toSet()).apply()
    }

    fun blockPeer(nodeId: String) {
        if (!blacklist.contains(nodeId)) blacklist.add(nodeId)
        saveBlacklist()
        peers.removeAll { it.nodeId == nodeId }
        client?.blockPeer(nodeId)
        if (incomingCall.value?.from == nodeId) incomingCall.value = null
        if (activeCallPeer.value == nodeId) endCall()
        stopRingtone()
        toast.value = "已拉入黑名单，不再接收其消息与通话"
    }

    fun unblockPeer(nodeId: String) {
        blacklist.remove(nodeId)
        saveBlacklist()
        client?.unblockPeer(nodeId)
        toast.value = "已解除拉黑"
    }

    fun start(zoneName: String, token: String, nickname: String, saveRoot: String, mode: ReceiveModeBridge) {
        if (!nativeLoaded) {
            toast.value = "原生库加载失败：${nativeLoadError ?: "未知错误"}（请确认安装 arm64-v8a 版本）"
            return
        }
        // 修改 Zone 名称/Token 后需要真正重启核心服务，不能因 client 非空而忽略
        stop()
        appContext?.let { loadBlacklist(it) }
        try {
            client = LanZoneClient.start(zoneName, token, nickname, saveRoot, mode, this)
            client?.setBlacklist(blacklist.toList())
            // 手动添加的邻居：启动即单播 HELLO（广播被禁时的兜底发现）
            appContext?.let { applyManualPeers(it) }
        } catch (e: Exception) {
            toast.value = "启动失败: ${e.message}"
        }
    }

    /** 应用持久化的手动邻居列表（逗号/空白分隔的 IP[:端口]）。 */
    fun applyManualPeers(context: android.content.Context) {
        val prefs = context.getSharedPreferences("lanzone_ui", android.content.Context.MODE_PRIVATE)
        prefs.getString("manual_peers", "").orEmpty()
            .split(Regex("[,;，\\s]+"))
            .filter { it.isNotBlank() }
            .forEach { client?.addManualPeer(it.trim()) }
    }

    /** 添加并持久化手动邻居。 */
    fun addManualPeer(context: android.content.Context, addr: String) {
        val prefs = context.getSharedPreferences("lanzone_ui", android.content.Context.MODE_PRIVATE)
        val existing = prefs.getString("manual_peers", "").orEmpty()
            .split(Regex("[,;，\\s]+")).filter { it.isNotBlank() }.toMutableList()
        if (!existing.contains(addr)) {
            existing.add(addr)
            prefs.edit().putString("manual_peers", existing.joinToString(",")).apply()
        }
        client?.addManualPeer(addr)
    }

    fun stop() {
        stopRingtone()
        stopCamera()
        stopScreenShare()
        setCallAudioMode(false)
        client?.shutdown()
        client = null
        ready.value = false
        myId.value = ""
        zoneId.value = ""
        peers.clear()
        offers.clear()
        incomingCall.value = null
        activeCallPeer.value = null
        activeSessionId.value = null
        screenFrames.clear()
        strokes.clear()
        meeting.value = null
        incomingMeeting.value = null
        meetingScreenFrame.value = null
        meetingCameraFrames.clear()
        meetingMuted.clear()
        meetingWbStrokes.clear()
        meetingWbVisible.value = false
        browsePath.value = ""
        browseEntries.clear()
        browseStack.clear()
    }

    /** 请求对端发送共享范围内的文件或文件夹；到达后由底层自动接收。 */
    fun requestFile(peer: String, path: String) {
        client?.requestFile(peer, path)
        toast.value = "已请求对端发送，文件到达后自动接收"
    }

    /** 浏览对端共享文件夹的直接子项。 */
    fun listDir(peer: String, path: String, push: Boolean = true) {
        if (push && browsePath.value.isNotBlank()) {
            browseStack.add(browsePeer.value to browsePath.value)
        }
        browsePeer.value = peer
        browsePath.value = path
        browseEntries.clear()
        client?.listDir(peer, path)
    }

    fun browseBack(): Boolean {
        if (browseStack.isEmpty()) {
            browsePath.value = ""
            browseEntries.clear()
            return false
        }
        val prev = browseStack.removeAt(browseStack.size - 1)
        listDir(prev.first, prev.second, push = false)
        return true
    }

    fun setRateLimit(kbps: Long?) = client?.setRateLimit(kbps?.toULong())
    fun startGuestChannel(ttlSecs: Long = 300L, maxBytes: Long = 100L * 1024 * 1024) =
        client?.startGuestChannel(ttlSecs.toULong(), maxBytes.toULong())
    fun stopGuestChannel() = client?.stopGuestChannel()
    fun rescanMedia() = client?.rescanMedia()
    fun openMedia(path: String) = client?.openMedia(path)
    fun requestDiagnostics() = client?.requestDiagnostics()
    fun startRecording(path: String) = client?.startRecording(path)
    fun stopRecording() = client?.stopRecording()
    fun publishUpgrade(peer: String, manifestPath: String, packagePath: String) =
        client?.publishUpgrade(peer, manifestPath, packagePath)

    fun sendText(peer: String, text: String) {
        client?.sendText(peer, text)
        messages.getOrPut(peer) { mutableStateListOf() }.add(ChatMsg(text, true, System.currentTimeMillis() / 1000))
    }

    fun sendPath(peer: String, path: String) {
        client?.sendPath(peer, path)
        toast.value = "正在发送文件…"
    }

    fun sendImage(peer: String, path: String) {
        client?.sendImage(peer, path)
        toast.value = "正在发送图片…"
    }

    private var audioFocusRequest: android.media.AudioFocusRequest? = null

    /** 通话时切换为通信音频模式并申请音频焦点，保证外放/听筒与麦克风正常工作。 */
    fun setCallAudioMode(active: Boolean) {
        runCatching {
            val mgr = appContext?.getSystemService(android.content.Context.AUDIO_SERVICE)
                as? android.media.AudioManager ?: return
            if (active) {
                val attrs = android.media.AudioAttributes.Builder()
                    .setUsage(android.media.AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build()
                val req = android.media.AudioFocusRequest.Builder(
                    android.media.AudioManager.AUDIOFOCUS_GAIN_TRANSIENT
                ).setAudioAttributes(attrs).build()
                audioFocusRequest = req
                mgr.requestAudioFocus(req)
                mgr.mode = android.media.AudioManager.MODE_IN_COMMUNICATION
                @Suppress("DEPRECATION")
                mgr.isSpeakerphoneOn = true
            } else {
                audioFocusRequest?.let { mgr.abandonAudioFocusRequest(it) }
                audioFocusRequest = null
                mgr.mode = android.media.AudioManager.MODE_NORMAL
            }
        }
    }

    var appContext: android.content.Context? = null

    fun decide(transferId: String, accept: Boolean, saveAs: String? = null) {
        client?.decide(transferId, accept, saveAs)
        offers.removeAll { it.transferId == transferId }
    }

    /** 暂停本机为发送端的传输（分片循环挂起，接收端保留已写入内容）。 */
    fun pauseTransfer(transferId: String) {
        transferHud.value = transferHud.value?.copy(paused = true)
        client?.pauseTransfer(transferId)
    }

    /** 恢复已暂停的传输：从断点继续推送剩余分片。 */
    fun resumeTransfer(transferId: String) {
        transferHud.value = transferHud.value?.copy(paused = false)
        client?.resumeTransfer(transferId)
    }

    /** 取消传输：通知对端并停止后续分片读写。 */
    fun cancelTransfer(transferId: String) {
        client?.cancelTransfer(transferId)
    }

    fun setReceiveMode(mode: ReceiveModeBridge) = client?.setReceiveMode(mode)

    fun startCall(peer: String, video: Boolean) {
        val need = if (video) VIDEO_PERMISSIONS else AUDIO_PERMISSIONS
        val act = activityRef
        if (act != null && need.any { !act.granted(it) }) {
            permissionNotice.value = "需要麦克风${if (video) "与相机" else ""}权限才能通话"
            act.ensurePermissions(need) { startCallInternal(peer, video) }
            return
        }
        startCallInternal(peer, video)
    }

    private fun startCallInternal(peer: String, video: Boolean) {
        permissionNotice.value = null
        setCallAudioMode(true)
        activeCallPeer.value = peer
        activeCallVideo.value = video
        client?.startCall(peer, video)
    }

    fun acceptCall(peer: String, sessionId: String, video: Boolean = false) {
        val need = if (video) VIDEO_PERMISSIONS else AUDIO_PERMISSIONS
        val act = activityRef
        if (act != null && need.any { !act.granted(it) }) {
            permissionNotice.value = "需要麦克风${if (video) "与相机" else ""}权限才能接听"
            act.ensurePermissions(need) { acceptCallInternal(peer, sessionId, video) }
            return
        }
        acceptCallInternal(peer, sessionId, video)
    }

    private fun acceptCallInternal(peer: String, sessionId: String, video: Boolean) {
        permissionNotice.value = null
        setCallAudioMode(true)
        client?.acceptCall(peer, sessionId)
        activeCallPeer.value = peer
        activeSessionId.value = sessionId
        activeCallVideo.value = video
        incomingCall.value = null
        stopRingtone()
    }

    fun rejectCall(peer: String, sessionId: String) {
        client?.rejectCall(peer, sessionId, "用户拒绝")
        incomingCall.value = null
        stopRingtone()
        stopCamera()
        stopScreenShare()
        if (activeCallPeer.value == null) setCallAudioMode(false)
    }

    fun endCall() {
        val peer = activeCallPeer.value ?: return
        val sid = activeSessionId.value ?: ""
        client?.endCall(peer, sid)
        incomingCall.value = null
        activeCallPeer.value = null
        activeSessionId.value = null
        activeCallVideo.value = false
        screenFrames.remove(peer)
        remoteCameraFrames.remove(peer)
        strokes.clear()
        stopRingtone()
        stopCamera()
        stopScreenShare()
        setCallAudioMode(false)
    }

    /** 由 MainActivity 在 onCreate 中初始化前后摄像头与屏幕共享采集器。 */
    fun initDeviceMedia(activity: MainActivity) {
        loadBlacklist(activity.applicationContext)
        activityRef = activity
        if (cameraStream != null) return
        cameraStream = CameraStream(
            activity.applicationContext,
            onFrame = { jpeg ->
                val b64 = jpegToBase64(jpeg)
                onUi {
                    localCameraFrame.value = b64
                    frameSeq++
                    val mid = cameraMeetingId
                    val peer = cameraTargetPeer
                    val sid = cameraSessionId
                    if (mid != null && cameraMeetingPeers.isNotEmpty()) {
                        val json = """{"kind":"meeting_camera_frame","meeting_id":"$mid","from":"${myId.value}","seq":$frameSeq,"jpeg_b64":"$b64"}"""
                        cameraMeetingPeers.forEach { runCatching { client?.sendMediaSignalJson(it, json) } }
                    } else if (peer != null && sid != null) {
                        val json = """{"kind":"camera_frame","session_id":"$sid","seq":$frameSeq,"jpeg_b64":"$b64"}"""
                        runCatching { client?.sendMediaSignalJson(peer, json) }
                    }
                }
            },
            onError = { msg -> onUi { toast.value = msg } },
        )
        screenStream = ScreenStream(
            activity,
            onFrame = { jpeg ->
                if (jpeg.isEmpty()) {
                    onUi {
                        // 用户取消授权或系统结束投屏：清理本地状态并通知会议主持人停止共享
                        val mid = screenShareMeetingId
                        stopScreenShare()
                        if (mid != null) {
                            meetingSharing.value = false
                            runCatching { client?.meetingSetScreenShare(mid, false) }
                        }
                    }
                    return@ScreenStream
                }
                val b64 = jpegToBase64(jpeg)
                onUi {
                    frameSeq++
                    val mid = screenShareMeetingId
                    val json = if (mid != null) {
                        """{"kind":"meeting_screen_frame","meeting_id":"$mid","from":"${myId.value}","seq":$frameSeq,"jpeg_b64":"$b64"}"""
                    } else {
                        val sid = activeSessionId.value.orEmpty()
                        """{"kind":"screen_frame","session_id":"$sid","seq":$frameSeq,"jpeg_b64":"$b64"}"""
                    }
                    val targets = if (mid != null) screenShareTargets
                    else activeCallPeer.value?.let { listOf(it) } ?: emptyList()
                    targets.forEach { t -> runCatching { client?.sendMediaSignalJson(t, json) } }
                }
            },
            onError = { msg -> onUi { toast.value = msg } },
        )
    }

    fun startCamera(peer: String, sessionId: String) {
        cameraMeetingId = null
        cameraMeetingPeers = emptyList()
        startCameraInternal(peer, sessionId)
    }

    private fun startCameraInternal(peer: String, sessionId: String) {
        val cam = cameraStream ?: return
        if (!cam.available()) {
            toast.value = "当前设备没有可用摄像头"
            return
        }
        val act = activityRef
        val begin = {
            cameraTargetPeer = peer
            cameraSessionId = sessionId
            cameraEnabled.value = true
            cam.start(cameraFacing.value)
        }
        if (act != null && !act.granted(Manifest.permission.CAMERA)) {
            permissionNotice.value = "需要相机权限才能开启视频"
            act.ensurePermissions(listOf(Manifest.permission.CAMERA)) {
                permissionNotice.value = null
                begin()
            }
        } else {
            permissionNotice.value = null
            begin()
        }
    }

    fun switchCamera() {
        val cam = cameraStream ?: return
        cam.switchFacing()
        cameraFacing.value = cam.facing
        toast.value = if (cam.facing == "front") "已切换到前置摄像头" else "已切换到后置摄像头"
    }

    fun stopCamera() {
        cameraStream?.stop()
        cameraEnabled.value = false
        cameraTargetPeer = null
        cameraSessionId = null
        cameraMeetingId = null
        cameraMeetingPeers = emptyList()
        localCameraFrame.value = null
        meetingCameraOn.value = false
    }

    fun startScreenShare(meetingId: String?, peers: List<String>) {
        val stream = screenStream ?: return
        screenShareMeetingId = meetingId
        screenShareTargets = peers
        if (meetingId == null) screenSharingCall.value = true
        else meetingSharing.value = true
        stream.requestStart()
    }

    fun toggleScreenShare(meetingId: String?, peers: List<String>) {
        val stream = screenStream ?: return
        if (stream.active || meetingSharing.value || screenSharingCall.value) {
            stopScreenShare()
        } else {
            startScreenShare(meetingId, peers)
        }
    }

    fun stopScreenShare() {
        screenStream?.stop()
        screenShareMeetingId = null
        screenShareTargets = emptyList()
        screenSharingCall.value = false
        meetingSharing.value = false
    }

    fun toggleMute() {
        val peer = activeCallPeer.value ?: return
        val sid = activeSessionId.value ?: return
        audioMuted.value = !audioMuted.value
        val json = """{"kind":"mute_state","session_id":"$sid","audio_muted":${audioMuted.value},"video_muted":false}"""
        client?.sendMediaSignalJson(peer, json)
    }

    fun toggleHand() {
        val peer = activeCallPeer.value ?: return
        val sid = activeSessionId.value ?: return
        handRaised.value = !handRaised.value
        val json = """{"kind":"hand_raise","session_id":"$sid","raised":${handRaised.value}}"""
        client?.sendMediaSignalJson(peer, json)
    }

    fun sendStroke(from: Stroke, to: Stroke, isMeeting: Boolean = false) {
        val color = (if (wbEraser.value) 0xFFFFFFL else wbColor.value).toInt() and 0xFFFFFF
        val width = (if (wbEraser.value) wbWidth.value * 3f else wbWidth.value) / 640f
        val body = """"from_x":${from.fromX},"from_y":${from.fromY},"to_x":${to.toX},"to_y":${to.toY},"color":$color,"width":$width,"end":true"""
        val local = Stroke(from.fromX, from.fromY, to.toX, to.toY, 0xFF000000L or color.toLong(), (width * 640f).coerceIn(1f, 24f))
        if (isMeeting) {
            val m = meeting.value ?: return
            meetingWbStrokes.add(local)
            if (meetingWbStrokes.size > 3000) meetingWbStrokes.removeAt(0)
            meetingWbVisible.value = true
            val json = """{"kind":"whiteboard_stroke","session_id":"${m.id}",$body}"""
            m.members.filter { it != myId.value }.forEach { p ->
                runCatching { client?.sendMediaSignalJson(p, json) }
            }
        } else {
            val peer = activeCallPeer.value ?: return
            val sid = activeSessionId.value ?: return
            strokes.add(local)
            if (strokes.size > 3000) strokes.removeAt(0)
            val json = """{"kind":"whiteboard_stroke","session_id":"$sid",$body}"""
            runCatching { client?.sendMediaSignalJson(peer, json) }
        }
    }

    fun clearWhiteboard(isMeeting: Boolean = false) {
        if (isMeeting) {
            val m = meeting.value ?: return
            meetingWbStrokes.clear()
            val json = """{"kind":"whiteboard_clear","session_id":"${m.id}"}"""
            m.members.filter { it != myId.value }.forEach { p ->
                runCatching { client?.sendMediaSignalJson(p, json) }
            }
        } else {
            val peer = activeCallPeer.value ?: return
            val sid = activeSessionId.value ?: return
            strokes.clear()
            runCatching { client?.sendMediaSignalJson(peer, """{"kind":"whiteboard_clear","session_id":"$sid"}""") }
        }
    }

    fun sendGroupText(text: String) {
        client?.sendGroupText(text)
        groupMessages.add(ChatMsg(text, true, System.currentTimeMillis() / 1000))
    }

    fun sendGroupChat(groupId: String, groupName: String, members: List<String>, text: String) {
        client?.sendGroupChat(groupId, groupName, members, text)
        groupMessages.add(ChatMsg("[$groupName] $text", true, System.currentTimeMillis() / 1000))
    }

    fun createMeeting(title: String, members: List<String>, video: Boolean = true) {
        client?.createMeeting(title, members, video)
    }

    fun joinMeeting(meetingId: String) {
        val invite = incomingMeeting.value
        if (meeting.value?.id != meetingId) {
            meeting.value = invite?.takeIf { it.id == meetingId }
                ?: MeetingState(meetingId, "多人会议", "", emptyList(), null, "")
            setCallAudioMode(true)
        }
        client?.joinMeeting(meetingId)
        incomingMeeting.value = null
        stopRingtone()
    }

    fun acceptMeeting() {
        val m = incomingMeeting.value ?: return
        activityRef?.ensurePermissions(VIDEO_PERMISSIONS) {
            joinMeeting(m.id)
            setCallAudioMode(true)
        } ?: joinMeeting(m.id)
    }

    fun declineMeeting() {
        val m = incomingMeeting.value ?: return
        incomingMeeting.value = null
        meetingDeclined.add(m.id)
        stopRingtone()
        client?.declineMeeting(m.id, "用户拒绝")
    }

    fun leaveMeeting() {
        meeting.value?.let { client?.leaveMeeting(it.id) }
        meeting.value = null
        incomingMeeting.value = null
        meetingScreenFrame.value = null
        meetingCameraFrames.clear()
        meetingMuted.clear()
        meetingSelfMuted.value = false
        meetingWbStrokes.clear()
        meetingWbVisible.value = false
        stopCamera()
        stopScreenShare()
        setCallAudioMode(false)
    }
    fun meetingSetMute(muted: Boolean) {
        meetingSelfMuted.value = muted
        meeting.value?.let { client?.meetingSetMute(it.id, muted) }
    }
    fun meetingSetShare(active: Boolean) {
        meetingSharing.value = active
        meeting.value?.let { client?.meetingSetScreenShare(it.id, active) }
    }
    fun meetingSetCamera(active: Boolean) {
        val m = meeting.value ?: return
        meetingCameraOn.value = active
        if (active) {
            activityRef?.ensurePermissions(VIDEO_PERMISSIONS) {
                cameraMeetingId = m.id
                cameraMeetingPeers = m.members.filter { it != myId.value }
                cameraTargetPeer = null
                cameraSessionId = null
                val cam = cameraStream
                if (cam == null || !cam.available()) {
                    toast.value = "当前设备没有可用摄像头"
                    meetingCameraOn.value = false
                    return@ensurePermissions
                }
                cameraEnabled.value = true
                cam.start(cameraFacing.value)
            }
        } else {
            stopCamera()
            frameSeq++
            val json = """{"kind":"meeting_camera_frame","meeting_id":"${m.id}","from":"${myId.value}","seq":$frameSeq,"jpeg_b64":""}"""
            m.members.filter { it != myId.value }.forEach { runCatching { client?.sendMediaSignalJson(it, json) } }
        }
    }

    fun nicknameOf(peer: String): String =
        peers.find { it.nodeId == peer }?.nickname ?: peer.take(8)

    override fun onReady(nodeId: String, zoneId: String) {
        if (onUi { onReady(nodeId, zoneId) }) return
        ready.value = true
        myId.value = nodeId
        this.zoneId.value = zoneId
        // 双方按设备身份取不同默认笔色，避免叠色看不清
        wbColor.value = WB_PALETTE[(nodeId.hashCode() and 0x7FFF) % WB_PALETTE.size]
    }

    override fun onPeerJoined(peer: PeerInfo) {
        if (onUi { onPeerJoined(peer) }) return
        if (isBlocked(peer.nodeId)) return
        if (peers.none { it.nodeId == peer.nodeId }) peers.add(peer)
        toast.value = "${peer.nickname} 已加入"
    }

    override fun onPeerLeft(nodeId: String) {
        if (onUi { onPeerLeft(nodeId) }) return
        peers.removeAll { it.nodeId == nodeId }
        if (activeCallPeer.value == nodeId) endCall()
    }

    override fun onTextReceived(from: String, nickname: String, text: String, ts: Long) {
        if (onUi { onTextReceived(from, nickname, text, ts) }) return
        if (isBlocked(from)) return
        messages.getOrPut(from) { mutableStateListOf() }.add(ChatMsg(text, false, ts))
    }

    override fun onChatAttachment(
        from: String,
        nickname: String,
        outgoing: Boolean,
        kind: String,
        name: String,
        path: String,
        size: ULong,
        dataB64: String,
        ts: Long,
    ) {
        if (onUi { onChatAttachment(from, nickname, outgoing, kind, name, path, size, dataB64, ts) }) return
        if (isBlocked(from)) return
        val label = when (kind) {
            "image" -> "[图片] $name"
            "folder" -> "[文件夹] $name"
            else -> "[文件] $name"
        }
        messages.getOrPut(from) { mutableStateListOf() }.add(
            ChatMsg(label, outgoing, ts, kind, name, path, size.toLong(), dataB64)
        )
        if (!outgoing) {
            val entry = peers.find { it.nodeId == from }
            toast.value = "${entry?.nickname ?: nickname} 发来 $label"
        }
    }

    override fun onIncomingOffer(offer: FileOfferInfo) {
        if (onUi { onIncomingOffer(offer) }) return
        if (isBlocked(offer.from)) return
        offers.add(offer)
        val count = offer.fileCount.toInt()
        val label = if (count > 1) {
            "[文件] ${offer.firstName} 等 $count 项"
        } else "[文件] ${offer.firstName}"
        messages.getOrPut(offer.from) { mutableStateListOf() }.add(
            ChatMsg(label, false, System.currentTimeMillis() / 1000,
                "file", offer.firstName, "", offer.totalSize.toLong(), status = "等待接收")
        )
    }

    override fun onTransferProgress(transferId: String, received: ULong, total: ULong) {
        if (onUi { onTransferProgress(transferId, received, total) }) return
        val prev = transferHud.value
        transferHud.value = TransferHud(
            transferId, received.toLong(), total.toLong(),
            paused = prev?.id == transferId && prev.paused,
        )
    }

    /** 文件传输方式收到的图片同样在对话框内联显示（兼容旧版发送方与超限图片）。 */
    private fun inlineImageB64(path: String): String? = runCatching {
        val file = java.io.File(path)
        if (!file.isFile || file.length() > 12L * 1024 * 1024) return@runCatching null
        val raw = file.readBytes()
        val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
        android.graphics.BitmapFactory.decodeByteArray(raw, 0, raw.size, bounds)
        val mime = bounds.outMimeType.orEmpty()
        if (!mime.startsWith("image/") || mime.contains("svg")) return@runCatching null
        var sample = 1
        while (bounds.outWidth / sample > 1280 || bounds.outHeight / sample > 1280) sample *= 2
        val bmp = android.graphics.BitmapFactory.decodeByteArray(
            raw, 0, raw.size, android.graphics.BitmapFactory.Options().apply { inSampleSize = sample }
        ) ?: return@runCatching null
        val out = java.io.ByteArrayOutputStream()
        val ok = bmp.compress(android.graphics.Bitmap.CompressFormat.JPEG, 82, out)
        bmp.recycle()
        if (!ok) return@runCatching null
        val bytes = out.toByteArray()
        if (bytes.size > 3 * 1024 * 1024) return@runCatching null
        android.util.Base64.encodeToString(bytes, android.util.Base64.DEFAULT)
    }.getOrNull()

    override fun onTransferCompleted(transferId: String, savedPaths: List<String>) {
        if (onUi { onTransferCompleted(transferId, savedPaths) }) return
        transferHud.value = null
        var targetPeer: String? = null
        for ((peer, list) in messages) {
            val idx = list.indexOfLast {
                it.kind == "file" && (it.status == "等待接收" || it.status == "接收中")
            }
            if (idx >= 0) {
                targetPeer = peer
                val saved = savedPaths.firstOrNull().orEmpty()
                val b64 = if (saved.isNotEmpty()) inlineImageB64(saved) else null
                val m = list[idx]
                list[idx] = if (!b64.isNullOrEmpty()) {
                    m.copy(kind = "image", path = saved, status = "已接收", dataB64 = b64)
                } else {
                    m.copy(path = saved, status = "已接收")
                }
                break
            }
        }
        val peer = targetPeer
        if (peer != null && savedPaths.size > 1) {
            val list = messages.getOrPut(peer) { mutableStateListOf() }
            savedPaths.drop(1).forEach { p ->
                val b64 = inlineImageB64(p)
                val name = java.io.File(p).name
                if (!b64.isNullOrEmpty()) {
                    list.add(ChatMsg(
                        "[图片] $name", false, System.currentTimeMillis() / 1000,
                        "image", name, p, java.io.File(p).length(), b64,
                    ))
                }
            }
        }
        toast.value = "已接收 ${savedPaths.size} 个文件"
    }

    override fun onTransferFailed(transferId: String, reason: String) {
        if (onUi { onTransferFailed(transferId, reason) }) return
        transferHud.value = null
        toast.value = "传输失败: $reason"
    }

    override fun onCallInvite(invite: CallInviteInfo) {
        if (onUi { onCallInvite(invite) }) return
        if (isBlocked(invite.from)) return
        incomingCall.value = invite
    }

    override fun onCallStarted(peer: String, sessionId: String, video: Boolean) {
        if (onUi { onCallStarted(peer, sessionId, video) }) return
        setCallAudioMode(true)
        activeCallPeer.value = peer
        activeSessionId.value = sessionId
        activeCallVideo.value = video
        incomingCall.value = null
        stopRingtone()
        if (video) startCamera(peer, sessionId)
        messages.getOrPut(peer) { mutableStateListOf() }.add(
            ChatMsg("已${if (video) "视频" else "语音"}接通（端到端加密）", true, System.currentTimeMillis() / 1000)
        )
    }

    override fun onCallAccepted(peer: String, sessionId: String) {
        if (onUi { onCallAccepted(peer, sessionId) }) return
        activeSessionId.value = sessionId
        stopRingtone()
        toast.value = "${nicknameOf(peer)} 已接听"
    }

    override fun onCallRejected(from: String, reason: String) {
        if (onUi { onCallRejected(from, reason) }) return
        stopRingtone()
        val nick = nicknameOf(from)
        val tip = "$nick 拒绝了通话${if (reason.isBlank()) "" else "：$reason"}"
        val peer = activeCallPeer.value ?: from
        messages.getOrPut(peer) { mutableStateListOf() }.add(
            ChatMsg(tip, false, System.currentTimeMillis() / 1000)
        )
        incomingCall.value = null
        activeCallPeer.value = null
        activeSessionId.value = null
        activeCallVideo.value = false
        screenFrames.remove(peer)
        remoteCameraFrames.remove(peer)
        stopCamera()
        stopScreenShare()
        setCallAudioMode(false)
        toast.value = tip
    }

    override fun onCallEnded(from: String, sessionId: String) {
        if (onUi { onCallEnded(from, sessionId) }) return
        stopRingtone()
        incomingCall.value = null
        if (activeCallPeer.value == from) {
            activeCallPeer.value = null
            activeSessionId.value = null
            activeCallVideo.value = false
            screenFrames.remove(from)
            remoteCameraFrames.remove(from)
            stopCamera()
            stopScreenShare()
            setCallAudioMode(false)
            messages.getOrPut(from) { mutableStateListOf() }.add(
                ChatMsg("对方已挂断通话", false, System.currentTimeMillis() / 1000)
            )
        }
        toast.value = "${nicknameOf(from)} 已挂断通话"
    }

    override fun onMediaSignal(from: String, nickname: String, json: String) {
        if (onUi { onMediaSignal(from, nickname, json) }) return
        if (isBlocked(from)) return
        when {
            json.contains("\"kind\":\"whiteboard_clear\"") -> {
                val sid = runCatching { JSONObject(json).optString("session_id", "") }.getOrDefault("")
                if (sid.isNotEmpty() && sid == meeting.value?.id) {
                    meetingWbStrokes.clear()
                    meetingWbVisible.value = true
                } else {
                    strokes.clear()
                }
            }
            json.contains("\"kind\":\"whiteboard_stroke\"") -> runCatching {
                val obj = JSONObject(json)
                val sid = obj.optString("session_id", "")
                val isMeeting = sid.isNotEmpty() && sid == meeting.value?.id
                val color = 0xFF000000L or (obj.optLong("color", 0x12B7F5L) and 0xFFFFFFL)
                val width = (obj.optDouble("width", 3.0 / 640.0) * 640.0).toFloat().coerceIn(1f, 24f)
                val st = Stroke(
                    obj.optDouble("from_x", 0.0).toFloat(),
                    obj.optDouble("from_y", 0.0).toFloat(),
                    obj.optDouble("to_x", 0.0).toFloat(),
                    obj.optDouble("to_y", 0.0).toFloat(),
                    color,
                    width,
                )
                val target = if (isMeeting) meetingWbStrokes else strokes
                target.add(st)
                if (target.size > 3000) target.removeAt(0)
                if (isMeeting) meetingWbVisible.value = true
            }
            json.contains("\"kind\":\"hand_raise\"") ->
                toast.value = "$nickname ${if (json.contains("\"raised\":true")) "举手" else "放下手"}"
        }
    }

    override fun onMediaEvent(json: String) {
        if (onUi { onMediaEvent(json) }) return
        if (json.contains("\"type\":\"disconnected\"") || json.contains("Disconnected")) {
            toast.value = "通话已断开"
            if (activeCallPeer.value == null) setCallAudioMode(false)
        }
    }

    override fun onScreenFrame(from: String, jpegB64: String) {
        if (onUi { onScreenFrame(from, jpegB64) }) return
        if (jpegB64.isEmpty()) screenFrames.remove(from) else screenFrames[from] = jpegB64
    }

    override fun onError(message: String) {
        if (onUi { onError(message) }) return
        toast.value = "错误: $message"
    }

    override fun onPlaySound(kind: String) {
        if (onUi { playSound(kind) }) return
        playSound(kind)
    }

    override fun onStopRingtone() {
        if (onUi { stopRingtone() }) return
        stopRingtone()
    }

    override fun onExtensionEvent(kind: String, json: String) {
        if (onUi { onExtensionEvent(kind, json) }) return
        when (kind) {
            "camera_frame" -> runCatching {
                val obj = org.json.JSONObject(json)
                val from = obj.optString("from", "")
                val b64 = obj.optString("jpeg_b64", "")
                if (from.isNotEmpty() && b64.isNotEmpty()) remoteCameraFrames[from] = b64
            }
            "guest_channel_started" -> runCatching {
                val obj = org.json.JSONObject(json)
                guestQrSvg.value = obj.optString("qr_svg").ifBlank { null }
                toast.value = "访客上传通道已开启：${obj.optString("qr_url")}"
            }.onFailure { toast.value = "访客上传通道已开启" }
            "guest_channel_closed" -> {
                guestQrSvg.value = null
                toast.value = "访客上传通道已关闭"
            }
            "guest_uploaded" -> toast.value = "访客上传了一件文件"
            "media_library_updated" -> toast.value = "媒体库已更新"
            "rate_limit_changed" -> toast.value = "限速设置已更新"
            "recording_started" -> toast.value = "会议录制已开始"
            "recording_stopped" -> toast.value = "会议录制已保存"
            "upgrade_notice" -> toast.value = "收到 zone 内升级通知"
            "audio_notice" -> runCatching {
                val text = JSONObject(json).optString("text", "")
                if (text.isNotBlank()) toast.value = "音频: $text"
            }
            "diagnostics_report" -> diagnosticsJson.value = json
            "share_list_received" -> runCatching {
                val obj = JSONObject(json)
                val items = parseSharedEntries(obj.optJSONArray("items"))
                neighborShares[obj.optString("from")] = obj.optString("nickname", "邻居") to items
                toast.value = "${obj.optString("nickname", "邻居")} 共享了 ${items.size} 项内容"
            }.onFailure { android.util.Log.w("LanZone", "解析共享清单失败", it) }
            "dir_listing_received" -> runCatching {
                val obj = JSONObject(json)
                val err = obj.optString("error", "")
                if (err.isNotBlank()) {
                    toast.value = "浏览共享目录失败: $err"
                } else {
                    browsePeer.value = obj.optString("from")
                    browsePath.value = obj.optString("path")
                    browseEntries.clear()
                    browseEntries.addAll(parseSharedEntries(obj.optJSONArray("entries")))
                }
            }.onFailure { android.util.Log.w("LanZone", "解析目录列表失败", it) }
            "file_request_result" -> runCatching {
                val obj = JSONObject(json)
                if (!obj.optBoolean("ok", false)) {
                    toast.value = "下载请求失败: ${obj.optString("message", "未知原因")}"
                }
            }
            "group_text" -> runCatching {
                val obj = JSONObject(json)
                val nick = obj.optString("nickname", "邻居")
                val msg = obj.optString("text", "")
                groupMessages.add(ChatMsg("[$nick] $msg", false, obj.optLong("ts", 0L)))
            }
            "group_chat_text" -> runCatching {
                val obj = JSONObject(json)
                val gname = obj.optString("group_name", "群聊")
                val nick = obj.optString("nickname", "成员")
                val msg = obj.optString("text", "")
                groupMessages.add(ChatMsg("[$gname·$nick] $msg", false, obj.optLong("ts", 0L)))
            }
            "meeting_invite" -> runCatching {
                val obj = JSONObject(json)
                val id = obj.getString("meeting_id")
                val title = obj.optString("title", "多人会议")
                val host = obj.optString("host", "")
                val members = obj.optJSONArray("members")?.let { arr ->
                    (0 until arr.length()).map { arr.getString(it) }
                } ?: emptyList()
                if (meetingDeclined.contains(id)) return@runCatching
                // 会议邀请同样必须显式「同意 / 拒绝」，不自动加入
                incomingMeeting.value = MeetingState(id, title, host, members, null, host)
                playSound("call")
            }
            "meeting_invite_declined" -> runCatching {
                val obj = JSONObject(json)
                toast.value = "${nicknameOf(obj.optString("from", ""))} 拒绝了会议邀请"
            }
            "meeting_state" -> runCatching {
                val obj = JSONObject(json)
                val id = obj.getString("meeting_id")
                // 未同意加入前忽略会议状态广播，避免自动进入会议页
                if (meeting.value?.id != id) return@runCatching
                val title = obj.optString("title", "多人会议")
                val host = obj.optString("host", "")
                val members = obj.optJSONArray("members")?.let { arr ->
                    (0 until arr.length()).map { arr.getString(it) }
                } ?: emptyList()
                val sharer = obj.optString("screen_sharer", "")
                meeting.value = MeetingState(
                    id, title, host, members,
                    sharer.ifEmpty { null },
                    obj.optString("active_speaker", host),
                )
                if (sharer.isEmpty()) meetingScreenFrame.value = null
                if (meeting.value?.members?.contains(myId.value) != true) {
                    leaveMeeting()
                }
            }
            "meeting_screen_frame" -> runCatching {
                val obj = JSONObject(json)
                meetingScreenFrame.value = obj.optString("jpeg_b64", "").ifEmpty { null }
            }
            "meeting_camera_frame" -> runCatching {
                val obj = JSONObject(json)
                val from = obj.optString("from", "")
                val b64 = obj.optString("jpeg_b64", "")
                if (b64.isEmpty()) meetingCameraFrames.remove(from)
                else if (from.isNotEmpty()) meetingCameraFrames[from] = b64
            }
            "meeting_mute" -> runCatching {
                val obj = JSONObject(json)
                meetingMuted[obj.optString("from", "")] = obj.optBoolean("muted", false)
            }
        }
    }

    private var ringPlayer: android.media.MediaPlayer? = null
    private var ringKind: String = ""
    private var effectPlayer: android.media.MediaPlayer? = null

    /** 播放提示音；来电/视频铃声循环直到 stopRingtone()。资源与桌面端同源。 */
    @Synchronized
    fun playSound(kind: String) {
        val ctx = appContext ?: return
        val prefs = ctx.getSharedPreferences("lanzone_ui", android.content.Context.MODE_PRIVATE)
        if (!prefs.getBoolean("sound_enabled", true)) return
        val volume = prefs.getFloat("sound_volume", 0.65f).coerceIn(0f, 1f)
        if (volume <= 0.001f) return
        val isRing = kind == "call" || kind == "video"
        if (isRing && ringPlayer?.isPlaying == true && ringKind == kind) return
        val rawId = when (kind) {
            "message" -> R.raw.lz_message
            "call" -> R.raw.lz_call
            "video" -> R.raw.lz_video
            "transfer" -> R.raw.lz_transfer
            else -> return
        }
        runCatching {
            if (isRing) {
                stopRingtone()
                val mp = android.media.MediaPlayer.create(ctx, rawId) ?: return
                mp.isLooping = true
                mp.setVolume(volume, volume)
                mp.start()
                ringPlayer = mp
                ringKind = kind
            } else {
                effectPlayer?.release()
                val mp = android.media.MediaPlayer.create(ctx, rawId) ?: return
                mp.isLooping = false
                mp.setVolume(volume, volume)
                mp.setOnCompletionListener { it.release() }
                mp.start()
                effectPlayer = mp
            }
        }
    }

    @Synchronized
    fun stopRingtone() {
        runCatching { ringPlayer?.stop() }
        runCatching { ringPlayer?.release() }
        ringPlayer = null
        ringKind = ""
    }

    private fun parseSharedEntries(arr: org.json.JSONArray?): List<SharedEntry> {
        if (arr == null) return emptyList()
        return (0 until arr.length()).mapNotNull { i ->
            runCatching {
                val o = arr.getJSONObject(i)
                SharedEntry(
                    name = o.optString("name", ""),
                    path = o.optString("path", ""),
                    size = o.optLong("size", 0L),
                    category = o.optString("category", "其他"),
                )
            }.getOrNull()
        }
    }
}
