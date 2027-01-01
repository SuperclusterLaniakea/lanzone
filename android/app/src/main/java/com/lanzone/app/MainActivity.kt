package com.lanzone.app

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.net.Uri
import android.os.Build
import android.content.pm.PackageManager
import android.os.Bundle
import android.provider.DocumentsContract
import android.util.Base64
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.core.view.WindowCompat
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.documentfile.provider.DocumentFile
import uniffi.lanzone_uniffi.CallInviteInfo
import uniffi.lanzone_uniffi.FileOfferInfo
import uniffi.lanzone_uniffi.ReceiveModeBridge
import java.io.File
import java.io.FileOutputStream
import kotlin.math.roundToInt

// QQ 风格浅色配色：清爽蓝白、圆角气泡、底部带指示条导航栏
private val QqBlue = Color(0xFF12B7F5)
private val QqBlueDark = Color(0xFF0099E5)
private val QqBg = Color(0xFFF2F4F7)
private val QqCard = Color(0xFFFFFFFF)
private val QqText = Color(0xFF1B1F26)
private val QqMuted = Color(0xFF8A93A2)
private val QqDivider = Color(0xFFE5E9F0)
private val QqBubbleMe = Color(0xFF12B7F5)
private val QqBubbleOther = Color(0xFFFFFFFF)
private val QqDanger = Color(0xFFFF5B6B)
private val OrbColors = listOf(
    Color(0xFF12B7F5), Color(0xFF35D0A5), Color(0xFFFF8A65), Color(0xFFB085FF),
    Color(0xFFFFC857), Color(0xFF4DD0E1), Color(0xFFF472B6), Color(0xFF8BC34A),
)

/** 启动即一次性申请语音/视频所需权限，避免通话途中才弹窗导致无声或无画面。 */
private val BASE_PERMISSIONS: List<String> = buildList {
    add(Manifest.permission.ACCESS_WIFI_STATE)
    add(Manifest.permission.CHANGE_WIFI_MULTICAST_STATE)
    add(Manifest.permission.RECORD_AUDIO)
    add(Manifest.permission.CAMERA)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        add(Manifest.permission.NEARBY_WIFI_DEVICES)
    }
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        add(Manifest.permission.POST_NOTIFICATIONS)
    }
}

val AUDIO_PERMISSIONS = listOf(Manifest.permission.RECORD_AUDIO)
val VIDEO_PERMISSIONS = listOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.CAMERA)

class MainActivity : ComponentActivity() {
    private val runtime = LanZoneRuntime()
    /** 权限请求串行队列：避免多个入口同时弹窗时后一次覆盖前一次回调，导致通话动作丢失。 */
    private val pendingPermActions = ArrayDeque<() -> Unit>()
    private var permissionInFlight = false
    /** 权限结果变化后触发 Compose 刷新权限面板状态。 */
    val permRevision = androidx.compose.runtime.mutableIntStateOf(0)

    /** 与 Rust 动态库中的 Java_com_lanzone_app_MainActivity_initNativeContext 对应。 */
    private external fun initNativeContext(ctx: Context)

    private val requestPermissions = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { result ->
        permissionInFlight = false
        permRevision.value++
        val denied = result.filter { !it.value }.keys.toList()
        val actions = pendingPermActions.toList()
        pendingPermActions.clear()
        if (denied.isNotEmpty()) {
            val names = denied.map { perm ->
                when (perm) {
                    Manifest.permission.RECORD_AUDIO -> "麦克风"
                    Manifest.permission.CAMERA -> "相机"
                    Manifest.permission.POST_NOTIFICATIONS -> "通知"
                    else -> perm.substringAfterLast('.')
                }
            }
            val permanent = denied.any { !shouldShowRequestPermissionRationale(it) }
            val suffix = if (permanent) "；已被永久拒绝，请到「权限管理」或系统设置中开启" else ""
            Toast.makeText(this, "未授权：${names.joinToString("、")}，语音/视频不可用$suffix", Toast.LENGTH_LONG).show()
            runtime.permissionNotice.value = "未授权：${names.joinToString("、")}$suffix"
        } else {
            runtime.permissionNotice.value = null
            actions.forEach { it.invoke() }
        }
    }

    /** 按功能场景索取权限，授权成功后才执行对应动作，避免静默失败。 */
    fun ensurePermissions(perms: List<String>, onGranted: () -> Unit) {
        val missing = perms.filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isEmpty()) {
            onGranted()
            return
        }
        pendingPermActions.addLast(onGranted)
        if (permissionInFlight) return
        permissionInFlight = true
        requestPermissions.launch(missing.toTypedArray())
    }

    fun granted(perm: String): Boolean =
        ContextCompat.checkSelfPermission(this, perm) == PackageManager.PERMISSION_GRANTED

    /** 永久拒绝权限时引导用户去系统应用详情开启。 */
    fun openAppSettings() {
        runCatching {
            val uri = android.net.Uri.parse("package:$packageName")
            startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, uri))
        }.onFailure {
            Toast.makeText(this, "无法打开系统设置", Toast.LENGTH_SHORT).show()
        }
    }

    fun requiredPermissionsReady(video: Boolean): Boolean =
        granted(Manifest.permission.RECORD_AUDIO) && (!video || granted(Manifest.permission.CAMERA))

    override fun onCreate(savedInstanceState: Bundle?) {
        installCrashLogger()
        super.onCreate(savedInstanceState)
        runtime.appContext = applicationContext
        // 让 Compose 自己处理状态栏与导航栏 insets：否则 statusBarsPadding/navigationBarsPadding
        // 会在 decor 已预留空间的基础上再叠一层，顶栏和底栏被挤出屏幕。
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.statusBarColor = android.graphics.Color.TRANSPARENT
        window.navigationBarColor = android.graphics.Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isNavigationBarContrastEnforced = false
        }
        // JNA loadIndirect 不触发 JNI_OnLoad；显式把 JavaVM/Context 交给 ndk_context，
        // 否则 cpal/Oboe 无法打开 AudioRecord/AudioTrack，语音通话必然无声。
        runCatching { System.loadLibrary("lanzone_uniffi") }
        runCatching { initNativeContext(applicationContext) }
        runtime.initDeviceMedia(this)
        ensurePermissions(BASE_PERMISSIONS) { }
        LanZoneForegroundService.start(this)

        setContent {
            MaterialTheme(colorScheme = lightColorScheme(
                primary = QqBlue, background = QqBg, surface = QqCard,
                onBackground = QqText, onSurface = QqText,
            )) {
                LanZoneApp(runtime, this)
            }
        }
    }

    override fun onDestroy() {
        runtime.stop()
        super.onDestroy()
    }

    private fun installCrashLogger() {
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        val dir = filesDir
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            runCatching {
                val sw = java.io.StringWriter()
                error.printStackTrace(java.io.PrintWriter(sw))
                java.io.File(dir, "crash.log").writeText(
                    "LanZone v0.5.0 · " +
                        java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss", java.util.Locale.getDefault())
                            .format(java.util.Date()) +
                        "\nThread: ${thread.name}\n$sw"
                )
            }
            previous?.uncaughtException(thread, error)
        }
    }
}

/** Zone 入网参数持久化；缺失表示首次启动，需要弹出设置。 */
private data class ZoneConfig(
    val zoneName: String,
    val zoneToken: String,
    val nickname: String,
    val mode: ReceiveModeBridge,
)

private const val PREFS_NAME = "lanzone_ui"

private fun loadZoneConfig(prefs: SharedPreferences): ZoneConfig? {
    if (!prefs.contains("zone_name") || !prefs.contains("zone_token")) return null
    val mode = runCatching {
        ReceiveModeBridge.valueOf(prefs.getString("receive_mode", "ASK") ?: "ASK")
    }.getOrDefault(ReceiveModeBridge.ASK)
    return ZoneConfig(
        zoneName = prefs.getString("zone_name", "LanZone") ?: "LanZone",
        zoneToken = prefs.getString("zone_token", "lanzone-default-token") ?: "lanzone-default-token",
        nickname = prefs.getString("nickname", "Android") ?: "Android",
        mode = mode,
    )
}

private fun saveZoneConfig(prefs: SharedPreferences, cfg: ZoneConfig) {
    prefs.edit()
        .putString("zone_name", cfg.zoneName)
        .putString("zone_token", cfg.zoneToken)
        .putString("nickname", cfg.nickname)
        .putString("receive_mode", cfg.mode.name)
        .apply()
}

/** 单槽模态弹窗：任意时刻最多显示一个，避免多个 AlertDialog 互相叠加。 */
private sealed interface Modal {
    data object Settings : Modal
    data object Version : Modal
    data object Permissions : Modal
    data class FileOffer(val offer: FileOfferInfo) : Modal
}

@Composable
fun LanZoneApp(rt: LanZoneRuntime, context: Context) {
    val activity = context as MainActivity
    val prefs = remember { context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE) }
    val initialConfig = remember { loadZoneConfig(prefs) }
    var chatNewestAtBottom by remember {
        mutableStateOf(prefs.getBoolean("chat_newest_at_bottom", true))
    }
    var soundEnabled by remember {
        mutableStateOf(prefs.getBoolean("sound_enabled", true))
    }
    var soundVolume by remember {
        mutableStateOf(prefs.getFloat("sound_volume", 0.65f))
    }
    // 单槽模态，杜绝多个弹窗互相叠加；首次启动未配置时自动打开设置
    var modal by remember { mutableStateOf<Modal?>(if (initialConfig == null) Modal.Settings else null) }
    var tab by remember { mutableStateOf(0) }
    var zoneName by remember { mutableStateOf(initialConfig?.zoneName ?: "LanZone") }
    var zoneToken by remember { mutableStateOf(initialConfig?.zoneToken ?: "lanzone-default-token") }
    var nickname by remember { mutableStateOf(initialConfig?.nickname ?: "Android") }
    var mode by remember { mutableStateOf(initialConfig?.mode ?: ReceiveModeBridge.ASK) }
    var chatPeer by remember { mutableStateOf<String?>(null) }
    var pendingFilePeer by remember { mutableStateOf<String?>(null) }
    var pendingImagePeer by remember { mutableStateOf<String?>(null) }
    var canvasSize by remember { mutableStateOf(Offset(0f, 0f)) }
    var pendingSave by remember { mutableStateOf<ChatMsg?>(null) }

    val joinZone: (ZoneConfig) -> Unit = { cfg ->
        saveZoneConfig(prefs, cfg)
        LanZoneForegroundService.start(context)
        rt.start(
            cfg.zoneName, cfg.zoneToken, cfg.nickname,
            context.getExternalFilesDir("received")?.absolutePath ?: context.filesDir.absolutePath,
            cfg.mode,
        )
        rt.setReceiveMode(cfg.mode)
        modal = null
    }

    // 已有配置时自动入网，不必每次打开都重新填写；设置入口常驻顶栏
    LaunchedEffect(Unit) {
        initialConfig?.let { joinZone(it) }
    }

    // 来电改为主界面全屏接听页（QQ 式），不再占用 AlertDialog 模态槽；
    // 其余弹窗按 收文件 > 用户打开的面板 优先级合并到唯一模态槽。
    val activeModal: Modal? = rt.offers.firstOrNull()?.let { Modal.FileOffer(it) }
        ?: modal

    val pickImage = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val peer = pendingImagePeer
        if (uri != null && peer != null) {
            val path = copyUriToCache(context, uri)
            if (path != null) rt.sendImage(peer, path) else rt.toast.value = "图片读取失败"
        }
        pendingImagePeer = null
    }
    val pickFile = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val peer = pendingFilePeer
        if (uri != null && peer != null) {
            val path = copyUriToCache(context, uri)
            if (path != null) rt.sendPath(peer, path) else rt.toast.value = "文件读取失败"
        }
        pendingFilePeer = null
    }
    val saveAttachment = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("*/*")
    ) { uri ->
        val msg = pendingSave
        if (uri != null && msg != null) {
            val ok = writeAttachmentToUri(context, msg, uri)
            rt.toast.value = if (ok) "已另存为 ${msg.name}" else "另存为失败：文件尚未下载到本地"
        }
        pendingSave = null
    }
    val pickSaveOffer = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocumentTree()
    ) { uri ->
        val offer = rt.offers.firstOrNull()
        if (offer != null) {
            val path = if (uri != null) copyTreeToCache(context, uri) else null
            rt.decide(offer.transferId, uri != null && path != null, path)
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(QqBg)
            .onSizeChanged { canvasSize = Offset(it.width.toFloat(), it.height.toFloat()) }
    ) {
        Column(modifier = Modifier.fillMaxSize()) {
            // QQ 式蓝色顶栏
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(QqBlue)
                    .statusBarsPadding()
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(
                        modifier = Modifier.size(38.dp).clip(CircleShape)
                            .background(Color.White.copy(alpha = 0.22f)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text("L", color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.Bold)
                    }
                    Spacer(Modifier.width(10.dp))
                    Column {
                        Text("LanZone", color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.Bold)
                        Text(
                            if (rt.ready.value) "Zone ${rt.zoneId.value.take(6)} · 在线 ${rt.peers.size} 人"
                            else "未加入 Zone · 请点击右上角 ⚙️ 设置",
                            color = Color.White.copy(alpha = 0.85f), fontSize = 11.sp,
                        )
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    TextButton(onClick = { modal = Modal.Version }) {
                        Text("版本", color = Color.White, fontSize = 12.sp)
                    }
                    TextButton(onClick = { modal = Modal.Permissions }) {
                        Text("权限", color = Color.White, fontSize = 12.sp)
                    }
                    Button(
                        onClick = { modal = Modal.Settings },
                        colors = ButtonDefaults.buttonColors(containerColor = Color.White.copy(alpha = 0.22f)),
                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                        modifier = Modifier.height(32.dp),
                    ) {
                        Text("⚙️ 设置", color = Color.White, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }

            // 关键修复：内容区只用 fillMaxWidth().weight(1f)，不能 fillMaxSize()，否则挤出底部导航栏
            Box(modifier = Modifier.fillMaxWidth().weight(1f)) {
                when (tab) {
                    0 -> MessagesTab(rt, canvasSize, onOpenChat = { chatPeer = it }, onOpenSettings = { modal = Modal.Settings })
                    1 -> MeetingTab(rt, activity)
                    2 -> GroupChatTab(rt)
                    3 -> ShareTab(rt)
                }
            }

            // 底部导航栏（QQ 式 4 个带图标与指示条的 Tab）
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(QqCard)
                    .border(0.5.dp, QqDivider)
                    .navigationBarsPadding(),
                horizontalArrangement = Arrangement.SpaceEvenly,
            ) {
                val tabs = listOf(
                    "💬" to "消息",
                    "🎥" to "会议",
                    "👥" to "群聊",
                    "📁" to "共享",
                )
                tabs.forEachIndexed { index, (icon, label) ->
                    val active = tab == index
                    Column(
                        modifier = Modifier
                            .weight(1f)
                            .clickable { tab = index }
                            .padding(top = 7.dp, bottom = 6.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Box(
                            modifier = Modifier
                                .width(44.dp)
                                .height(26.dp)
                                .clip(RoundedCornerShape(13.dp))
                                .background(if (active) Color(0xFFE3F6FF) else Color.Transparent),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(icon, fontSize = 16.sp)
                        }
                        Text(
                            label,
                            color = if (active) QqBlue else QqMuted,
                            fontSize = 11.sp,
                            fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                        )
                        Spacer(Modifier.height(2.dp))
                        Box(
                            modifier = Modifier
                                .width(18.dp)
                                .height(2.dp)
                                .clip(CircleShape)
                                .background(if (active) QqBlue else Color.Transparent)
                        )
                    }
                }
            }
        }

        LaunchedEffect(rt.permissionNotice.value) {
            rt.permissionNotice.value?.let { rt.toast.value = it }
        }

        rt.toast.value?.let { msg ->
            Box(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 84.dp, start = 24.dp, end = 24.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(Color(0xDD1B1F26))
                    .padding(horizontal = 16.dp, vertical = 9.dp),
            ) {
                Text(msg, color = Color.White, fontSize = 12.sp)
            }
        }

        // 传输进度 HUD：发送端可暂停/继续，两端均可取消；断点续传自动从偏移恢复
        rt.transferHud.value?.let { hud ->
            val pct = if (hud.total > 0L) ((hud.received * 100L) / hud.total).toInt().coerceIn(0, 100) else 0
            Box(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 132.dp, start = 24.dp, end = 24.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(Color(0xDD1B1F26))
                    .padding(horizontal = 16.dp, vertical = 10.dp),
            ) {
                Column {
                    Text(
                        if (hud.paused) "⏸ 传输已暂停 $pct%" else "📦 传输中 $pct%",
                        color = Color.White, fontSize = 12.sp,
                    )
                    Text(
                        "${hud.received} / ${hud.total} 字节",
                        color = Color(0xFF9AA3AF), fontSize = 11.sp,
                    )
                    Row {
                        TextButton(onClick = {
                            if (hud.paused) rt.resumeTransfer(hud.id) else rt.pauseTransfer(hud.id)
                        }) {
                            Text(if (hud.paused) "▶ 继续" else "⏸ 暂停", color = Color(0xFF12B7F5), fontSize = 12.sp)
                        }
                        TextButton(onClick = {
                            rt.cancelTransfer(hud.id)
                            rt.transferHud.value = null
                        }) {
                            Text("✕ 取消", color = Color(0xFFE5484D), fontSize = 12.sp)
                        }
                    }
                }
            }
        }

        // 唯一模态槽：任意时刻最多一个 AlertDialog，杜绝窗口互相叠加
        when (val m = activeModal) {
            Modal.Version -> AlertDialog(
                onDismissRequest = { modal = null },
                title = { Text("版本与版次 · v${rt.version.value}", color = QqText) },
                text = {
                    LazyColumn(modifier = Modifier.fillMaxWidth().height(320.dp)) {
                        item { Text(rt.releaseNotes.value, color = QqMuted, fontSize = 12.sp, lineHeight = 20.sp) }
                    }
                },
                confirmButton = { TextButton(onClick = { modal = null }) { Text("关闭") } },
                containerColor = QqCard,
                titleContentColor = QqText,
                textContentColor = QqText,
            )

            Modal.Permissions -> PermissionsDialog(activity = activity, onDismiss = { modal = null })

            Modal.Settings -> SettingsPanel(
                zoneName, zoneToken, nickname, mode, rt.ready.value,
                onZoneName = { zoneName = it },
                onToken = { zoneToken = it },
                onNickname = { nickname = it },
                onMode = { mode = it },
                newestAtBottom = chatNewestAtBottom,
                onNewestAtBottom = { v ->
                    chatNewestAtBottom = v
                    prefs.edit().putBoolean("chat_newest_at_bottom", v).apply()
                },
                soundEnabled = soundEnabled,
                soundVolume = soundVolume,
                onSoundEnabled = { v ->
                    soundEnabled = v
                    prefs.edit().putBoolean("sound_enabled", v).apply()
                    if (v) rt.playSound("message") else rt.stopRingtone()
                },
                onSoundVolume = { v ->
                    soundVolume = v
                    soundEnabled = v > 0.001f
                    prefs.edit().putFloat("sound_volume", v)
                        .putBoolean("sound_enabled", soundEnabled).apply()
                    if (soundEnabled) rt.playSound("message") else rt.stopRingtone()
                },
                blacklist = rt.blacklist.toList(),
                onUnblock = { rt.unblockPeer(it) },
                onDismiss = { modal = null },
                onJoin = {
                    joinZone(ZoneConfig(zoneName.trim(), zoneToken.trim(), nickname.trim(), mode))
                },
            )

            is Modal.FileOffer -> {
                val offer = m.offer
                AlertDialog(
                    onDismissRequest = { rt.decide(offer.transferId, false) },
                    title = { Text("收到文件", color = QqText) },
                    text = {
                        Text("${offer.nickname} 发送 ${offer.fileCount} 个文件（${offer.totalSize} 字节）\n${offer.firstName}")
                    },
                    confirmButton = { TextButton(onClick = { rt.decide(offer.transferId, true) }) { Text("直接接收") } },
                    dismissButton = {
                        Row {
                            TextButton(onClick = { pickSaveOffer.launch(null) }) { Text("另存为") }
                            TextButton(onClick = { rt.decide(offer.transferId, false) }) { Text("拒绝") }
                        }
                    },
                    containerColor = QqCard,
                    titleContentColor = QqText,
                    textContentColor = QqText,
                )
            }

            null -> {}
        }

        // 全屏层与模态弹窗互斥：会议邀请 / 来电页 / 通话页 / 聊天页同一时刻只显示一个
        when {
            activeModal != null -> {}
            rt.incomingMeeting.value != null -> {
                val invite = rt.incomingMeeting.value!!
                IncomingMeetingScreen(
                    rt = rt,
                    invite = invite,
                    onAccept = { rt.acceptMeeting() },
                    onReject = { rt.declineMeeting() },
                )
            }
            rt.incomingCall.value != null -> {
                val invite = rt.incomingCall.value!!
                IncomingCallScreen(
                    rt = rt,
                    invite = invite,
                    onAccept = {
                        activity.ensurePermissions(if (invite.video) VIDEO_PERMISSIONS else AUDIO_PERMISSIONS) {
                            rt.acceptCall(invite.from, invite.sessionId, invite.video)
                        }
                    },
                    onReject = { rt.rejectCall(invite.from, invite.sessionId) },
                )
            }
            rt.activeCallPeer.value != null -> {
                val peer = rt.activeCallPeer.value!!
                CallScreen(rt = rt, activity = activity, peer = peer, onClose = { rt.endCall() })
            }
            chatPeer != null -> {
                val peer = chatPeer!!
                ChatScreen(
                    rt = rt,
                    peer = peer,
                    newestAtBottom = chatNewestAtBottom,
                    onClose = { chatPeer = null },
                    onPickImage = {
                        pendingImagePeer = peer
                        pickImage.launch(arrayOf("image/*"))
                    },
                    onPickFile = {
                        pendingFilePeer = peer
                        pickFile.launch(arrayOf("*/*"))
                    },
                    onSaveAttachment = { msg ->
                        pendingSave = msg
                        saveAttachment.launch(msg.name.ifBlank { "lanzone-file" })
                    },
                    onStartCall = { video ->
                        activity.ensurePermissions(if (video) VIDEO_PERMISSIONS else AUDIO_PERMISSIONS) {
                            rt.startCall(peer, video)
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun MessagesTab(
    rt: LanZoneRuntime,
    canvasSize: Offset,
    onOpenChat: (String) -> Unit,
    onOpenSettings: () -> Unit,
) {
    Column(modifier = Modifier.fillMaxSize()) {
        if (rt.ready.value) {
            Text(
                "在线邻居 · 双击小球打开对话，拖动可调整位置",
                color = QqMuted, fontSize = 11.sp,
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
            )
            Box(
                modifier = Modifier.fillMaxWidth().weight(0.42f)
                    .background(QqCard)
                    .border(0.5.dp, QqDivider),
            ) {
                if (rt.peers.isEmpty()) {
                    Text(
                        "等待同 Zone 邻居上线…\n请确认 PC 与手机的 Zone 名称、Token 完全一致",
                        color = QqMuted, fontSize = 13.sp,
                        modifier = Modifier.align(Alignment.Center),
                        textAlign = TextAlign.Center,
                        lineHeight = 22.sp,
                    )
                }
                rt.peers.forEachIndexed { index, peer ->
                    Orb(
                        name = peer.nickname,
                        color = OrbColors[index % OrbColors.size],
                        canvas = canvasSize,
                        index = index,
                        onClick = { onOpenChat(peer.nodeId) },
                    )
                }
            }
        } else {
            Card(
                modifier = Modifier.fillMaxWidth().padding(12.dp),
                colors = CardDefaults.cardColors(containerColor = QqCard),
            ) {
                Column(Modifier.padding(14.dp)) {
                    Text("尚未加入 Zone", color = QqText, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        "填写与 PC / NAS 端一致的 Zone 名称与 Zone Token 后加入。\n名称或 Token 任一不匹配都不会看到其他邻居。",
                        color = QqMuted, fontSize = 12.sp, lineHeight = 20.sp,
                        modifier = Modifier.padding(top = 6.dp),
                    )
                    Button(
                        onClick = onOpenSettings,
                        modifier = Modifier.padding(top = 10.dp),
                    ) { Text("⚙️ 打开设置", color = Color.White, fontSize = 13.sp) }
                }
            }
        }

        // QQ 式最近会话列表
        val peersById = remember(rt.peers) { rt.peers.associateBy { it.nodeId } }
        val recent = remember(rt.messages, rt.peers) {
            (rt.messages.keys + peersById.keys).distinct().sortedByDescending { id ->
                rt.messages[id]?.maxOfOrNull { it.ts } ?: 0L
            }
        }
        Column(modifier = Modifier.fillMaxWidth().weight(0.58f)) {
            Row(
                modifier = Modifier.fillMaxWidth().background(QqBg)
                    .padding(horizontal = 14.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("最近会话", color = QqText, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                Spacer(Modifier.weight(1f))
                Text("${peersById.size} 人在线", color = QqMuted, fontSize = 11.sp)
            }
            LazyColumn(modifier = Modifier.fillMaxWidth().weight(1f)) {
                items(recent, key = { it }) { id ->
                    val peer = peersById[id]
                    val last = rt.messages[id]?.lastOrNull()
                    Row(
                        modifier = Modifier.fillMaxWidth()
                            .background(QqCard)
                            .clickable { onOpenChat(id) }
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(
                            modifier = Modifier.size(44.dp).clip(RoundedCornerShape(10.dp))
                                .background(OrbColors[(id.hashCode() and 0x7FFF) % OrbColors.size]),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                (peer?.nickname ?: id).take(1).uppercase(),
                                color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.Bold,
                            )
                        }
                        Spacer(Modifier.width(12.dp))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                peer?.nickname ?: "离线邻居 ${id.take(6)}",
                                color = QqText, fontSize = 14.sp, fontWeight = FontWeight.Medium,
                                maxLines = 1,
                            )
                            Text(
                                last?.text ?: (peer?.os ?: "点击开始对话"),
                                color = QqMuted, fontSize = 11.sp, maxLines = 1,
                            )
                        }
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            if (last != null) {
                                Text(formatTime(last.ts), color = QqMuted, fontSize = 10.sp)
                            }
                            val blocked = rt.isBlocked(id)
                            Text(
                                if (blocked) "✅" else "🚫",
                                fontSize = 14.sp,
                                modifier = Modifier
                                    .padding(top = 4.dp)
                                    .clickable {
                                        if (blocked) rt.unblockPeer(id) else rt.blockPeer(id)
                                    },
                            )
                        }
                    }
                    HorizontalDivider(color = QqDivider, thickness = 0.5.dp)
                }
            }
        }
    }
}

@Composable
private fun Orb(name: String, color: Color, canvas: Offset, index: Int, onClick: () -> Unit) {
    var offset by remember {
        mutableStateOf(Offset((0.22 + 0.06 * (index % 4)).toFloat() * 1000f, 1000f))
    }
    var initialized by remember { mutableStateOf(false) }
    LaunchedEffect(canvas) {
        if (!initialized && canvas.x > 0f && canvas.y > 0f) {
            val angle = index * 2.39996
            val r = 0.24 + 0.03 * kotlin.math.sqrt(index.toFloat())
            offset = Offset(
                (0.5 + r * kotlin.math.cos(angle)).toFloat().coerceIn(0.12f, 0.82f) * canvas.x,
                (0.5 + r * kotlin.math.sin(angle)).toFloat().coerceIn(0.12f, 0.78f) * (canvas.y * 0.38f),
            )
            initialized = true
        }
    }
    Column(
        modifier = Modifier
            .offset { IntOffset(offset.x.roundToInt(), offset.y.roundToInt()) }
            .pointerInput(Unit) {
                detectDragGestures(onDrag = { change, dragAmount ->
                    change.consume()
                    offset = Offset(
                        (offset.x + dragAmount.x).coerceIn(0f, (canvas.x - 96f).coerceAtLeast(0f)),
                        (offset.y + dragAmount.y).coerceIn(0f, (canvas.y * 0.38f - 110f).coerceAtLeast(0f)),
                    )
                })
            }
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = { onClick() })
            },
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            modifier = Modifier.size(66.dp).clip(CircleShape)
                .background(color)
                .border(2.dp, Color.White, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(name.take(1).uppercase(), color = Color.White, fontSize = 24.sp, fontWeight = FontWeight.Bold)
        }
        Text(name, color = QqText, fontSize = 11.sp, maxLines = 1,
            modifier = Modifier.background(Color.White.copy(alpha = 0.85f), RoundedCornerShape(4.dp))
                .padding(horizontal = 4.dp))
    }
}

@Composable
private fun ChatScreen(
    rt: LanZoneRuntime,
    peer: String,
    newestAtBottom: Boolean,
    onClose: () -> Unit,
    onPickImage: () -> Unit,
    onPickFile: () -> Unit,
    onSaveAttachment: (ChatMsg) -> Unit,
    onStartCall: (Boolean) -> Unit,
) {
    var text by remember { mutableStateOf("") }
    var showEmoji by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val msgs = rt.messages[peer].orEmpty()
    val display = if (newestAtBottom) msgs else msgs.reversed()
    val nick = rt.nicknameOf(peer)

    var fullscreenImage by remember { mutableStateOf<ChatMsg?>(null) }
    Box(modifier = Modifier.fillMaxSize().background(QqBg)) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding(),
    ) {
        // 聊天顶栏
        Row(
            modifier = Modifier.fillMaxWidth().background(QqCard)
                .border(0.5.dp, QqDivider)
                .padding(horizontal = 6.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(onClick = onClose) { Text("‹ 返回", color = QqBlue, fontSize = 14.sp) }
            Box(
                modifier = Modifier.size(34.dp).clip(RoundedCornerShape(8.dp))
                    .background(OrbColors[(peer.hashCode() and 0x7FFF) % OrbColors.size]),
                contentAlignment = Alignment.Center,
            ) {
                Text(nick.take(1).uppercase(), color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.Bold)
            }
            Spacer(Modifier.width(8.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(nick, color = QqText, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
                Text("局域网加密直连", color = QqMuted, fontSize = 10.sp)
            }
            TextButton(onClick = { onStartCall(false) }) { Text("🎙️", fontSize = 17.sp) }
            TextButton(onClick = { onStartCall(true) }) { Text("🎥", fontSize = 17.sp) }
        }

        LazyColumn(
            modifier = Modifier.fillMaxWidth().weight(1f)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            itemsIndexed(display, key = { idx, m -> "${m.ts}-$idx-${m.kind}" }) { _, m ->
                ChatBubble(
                    msg = m,
                    peerNick = nick,
                    onSave = { onSaveAttachment(m) },
                    onOpenFullscreen = { fullscreenImage = m },
                )
            }
        }

        // 工具栏
        Row(
            modifier = Modifier.fillMaxWidth().background(QqCard)
                .border(0.5.dp, QqDivider)
                .padding(horizontal = 8.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            listOf("🖼️ 图片" to onPickImage, "📁 文件" to onPickFile, "🎙️ 语音" to { onStartCall(false) }, "🎥 视频" to { onStartCall(true) })
                .forEach { (label, action) ->
                    TextButton(onClick = action, contentPadding = PaddingValues(horizontal = 6.dp)) {
                        Text(label, color = QqMuted, fontSize = 12.sp)
                    }
                }
        }

        Row(
            modifier = Modifier.fillMaxWidth().background(QqCard)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            OutlinedTextField(
                value = text, onValueChange = { text = it },
                modifier = Modifier.weight(1f),
                placeholder = { Text("发消息给 $nick", fontSize = 13.sp) },
                singleLine = true,
                shape = RoundedCornerShape(20.dp),
            )
            TextButton(
                onClick = { showEmoji = !showEmoji },
                contentPadding = PaddingValues(horizontal = 6.dp),
            ) { Text("😊", fontSize = 20.sp) }
            Button(
                onClick = {
                    val msg = text.trim()
                    if (msg.isNotEmpty()) {
                        rt.sendText(peer, msg)
                        text = ""
                        focus.clearFocus()
                    }
                },
                shape = RoundedCornerShape(18.dp),
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
            ) { Text("发送", fontSize = 13.sp) }
        }
        if (showEmoji) {
            val emojis = listOf(
                "😀", "😄", "😊", "😍", "🤩", "😎", "🤔", "😅", "😂", "🥹", "😭", "😡",
                "👍", "👎", "👏", "🙌", "🤝", "🙏", "💪", "🎉", "❤️", "🔥", "✨", "💡",
                "📁", "📄", "🖼️", "📷", "🎥", "🎙️", "⏰", "✅", "❌", "⚠️", "🚀", "🌈",
            )
            Column(
                modifier = Modifier.fillMaxWidth().background(QqCard)
                    .border(0.5.dp, QqDivider).padding(horizontal = 8.dp, vertical = 6.dp),
            ) {
                Text("表情", color = QqMuted, fontSize = 10.sp, modifier = Modifier.padding(bottom = 4.dp))
                LazyColumn(modifier = Modifier.height(132.dp)) {
                    items(emojis.chunked(8)) { row ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceEvenly,
                        ) {
                            row.forEach { e ->
                                Text(
                                    e, fontSize = 22.sp,
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .clickable { text += e; focus.clearFocus() }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                )
                            }
                        }
                    }
                }
                TextButton(onClick = { showEmoji = false }, modifier = Modifier.align(Alignment.End)) {
                    Text("收起", color = QqMuted, fontSize = 11.sp)
                }
            }
        }
    }
    fullscreenImage?.let { img ->
        val bmp = remember(img.dataB64) {
            if (img.dataB64.isEmpty()) null else runCatching {
                val bytes = Base64.decode(img.dataB64, Base64.DEFAULT)
                android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            }.getOrNull()
        }
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color(0xEE0B1020))
                .statusBarsPadding()
                .navigationBarsPadding()
                .clickable { fullscreenImage = null },
            contentAlignment = Alignment.Center,
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                if (bmp != null) {
                    androidx.compose.foundation.Image(
                        bitmap = bmp,
                        contentDescription = img.name,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier.fillMaxWidth().padding(12.dp),
                    )
                } else {
                    Text("图片数据不可用", color = Color.White, fontSize = 14.sp)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    TextButton(onClick = { onSaveAttachment(img) }) {
                        Text("💾 另存为", color = Color.White)
                    }
                    TextButton(onClick = { fullscreenImage = null }) {
                        Text("✕ 关闭", color = Color.White)
                    }
                }
            }
        }
    }
    }
}

@Composable
private fun ChatBubble(
    msg: ChatMsg,
    peerNick: String,
    onSave: () -> Unit,
    onOpenFullscreen: () -> Unit,
) {
    val bubble = if (msg.outgoing) QqBubbleMe else QqBubbleOther
    val fg = if (msg.outgoing) Color.White else QqText
    val timeFg = if (msg.outgoing) Color.White.copy(alpha = 0.8f) else QqMuted
    val bitmap = remember(msg.dataB64) {
        if (msg.kind != "image" || msg.dataB64.isEmpty()) null else runCatching {
            val bytes = Base64.decode(msg.dataB64, Base64.DEFAULT)
            android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
        }.getOrNull()
    }
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = if (msg.outgoing) Alignment.End else Alignment.Start,
    ) {
        if (!msg.outgoing) {
            Text(peerNick, color = QqMuted, fontSize = 10.sp, modifier = Modifier.padding(start = 4.dp, bottom = 2.dp))
        }
        Row(
            verticalAlignment = Alignment.Top,
            horizontalArrangement = if (msg.outgoing) Arrangement.End else Arrangement.Start,
        ) {
            if (!msg.outgoing) {
                Box(
                    modifier = Modifier.size(32.dp).clip(RoundedCornerShape(8.dp))
                        .background(OrbColors[(peerNick.hashCode() and 0x7FFF) % OrbColors.size]),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(peerNick.take(1).uppercase(), color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Bold)
                }
                Spacer(Modifier.width(6.dp))
            }
            Column(horizontalAlignment = if (msg.outgoing) Alignment.End else Alignment.Start) {
                Column(
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(bubble)
                        .padding(horizontal = 11.dp, vertical = 8.dp),
                    horizontalAlignment = if (msg.outgoing) Alignment.End else Alignment.Start,
                ) {
                    when {
                        msg.kind == "image" && bitmap != null -> {
                            androidx.compose.foundation.Image(
                                bitmap = bitmap,
                                contentDescription = msg.name,
                                contentScale = ContentScale.Inside,
                                modifier = Modifier
                                    .widthIn(max = 220.dp)
                                    .heightIn(max = 220.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .pointerInput(Unit) {
                                        detectTapGestures(
                                            onDoubleTap = { onOpenFullscreen() },
                                            onLongPress = { onSave() },
                                        )
                                    },
                            )
                            Text("🖼️ ${msg.name}", color = fg, fontSize = 10.sp,
                                modifier = Modifier.padding(top = 4.dp))
                        }
                        msg.kind == "image" -> {
                            Text("🖼️ ${msg.name}（图片数据不可用）", color = fg, fontSize = 13.sp)
                        }
                        msg.kind == "file" || msg.kind == "folder" -> {
                            Text(
                                "${if (msg.kind == "folder") "📁" else "📄"} ${msg.name}",
                                color = fg, fontSize = 13.sp, fontWeight = FontWeight.Medium,
                                maxLines = 2,
                            )
                            Text(
                                listOfNotNull(
                                    formatSize(msg.size, msg.kind == "folder"),
                                    msg.status.ifBlank { null },
                                ).joinToString(" · "),
                                color = fg.copy(alpha = 0.78f), fontSize = 10.sp,
                                modifier = Modifier.padding(top = 2.dp),
                            )
                            TextButton(
                                onClick = onSave,
                                contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                                modifier = Modifier.height(24.dp),
                            ) {
                                Text("💾 另存为", color = if (msg.outgoing) Color.White else QqBlue, fontSize = 11.sp)
                            }
                        }
                        else -> Text(msg.text, color = fg, fontSize = 14.sp, lineHeight = 20.sp)
                    }
                }
                // 每条文本/图片/文件下方小字显示发送时间
                Text(
                    formatTime(msg.ts),
                    color = timeFg,
                    fontSize = 10.sp,
                    modifier = Modifier.padding(start = 4.dp, top = 2.dp),
                )
            }
        }
    }
}

@Composable
private fun PermissionsDialog(activity: MainActivity, onDismiss: () -> Unit) {
    // 读取 permRevision，权限结果回调后自动刷新各项状态
    activity.permRevision.value
    val mic = activity.granted(Manifest.permission.RECORD_AUDIO)
    val cam = activity.granted(Manifest.permission.CAMERA)
    val notif = activity.granted(Manifest.permission.POST_NOTIFICATIONS)
    val wifi = activity.granted(Manifest.permission.ACCESS_WIFI_STATE) &&
        activity.granted(Manifest.permission.CHANGE_WIFI_MULTICAST_STATE)
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("权限管理", color = QqText) },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth().heightIn(max = 420.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                PermissionRow("麦克风（语音通话）", mic) {
                    activity.ensurePermissions(AUDIO_PERMISSIONS) { }
                }
                PermissionRow("相机（视频通话）", cam) {
                    activity.ensurePermissions(listOf(Manifest.permission.CAMERA)) { }
                }
                PermissionRow("局域网发现（Wi-Fi）", wifi) {
                    activity.ensurePermissions(BASE_PERMISSIONS) { }
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    PermissionRow("通知（后台接收提醒）", notif) {
                        activity.ensurePermissions(listOf(Manifest.permission.POST_NOTIFICATIONS)) { }
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth().padding(top = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    TextButton(
                        onClick = { activity.ensurePermissions(BASE_PERMISSIONS) { } },
                        modifier = Modifier.weight(1f),
                    ) { Text("一键授权全部", color = QqBlue) }
                    TextButton(
                        onClick = { activity.openAppSettings() },
                        modifier = Modifier.weight(1f),
                    ) { Text("系统设置", color = QqBlue) }
                }
                Text(
                    "语音与视频必须开启麦克风、相机权限；若系统已勾选「不再询问」，请用「系统设置」手动开启。",
                    color = QqMuted, fontSize = 11.sp, modifier = Modifier.padding(top = 4.dp),
                )
            }
        },
        confirmButton = { TextButton(onClick = onDismiss) { Text("完成", color = QqBlue) } },
        containerColor = QqCard,
        titleContentColor = QqText,
        textContentColor = QqText,
    )
}

@Composable
private fun PermissionRow(label: String, granted: Boolean, onRequest: () -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth().clickable { if (!granted) onRequest() }
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(if (granted) "✅" else "⚪", fontSize = 14.sp)
        Spacer(Modifier.width(8.dp))
        Text(label, color = QqText, fontSize = 13.sp, modifier = Modifier.weight(1f))
        TextButton(onClick = onRequest, contentPadding = PaddingValues(horizontal = 6.dp)) {
            Text(if (granted) "已授权" else "授权", color = if (granted) QqMuted else QqBlue, fontSize = 12.sp)
        }
    }
}

/** 通话/会议页顶部权限自检条：缺少麦克风或相机时一键授权 / 跳转系统设置。 */
@Composable
private fun PermissionBanner(activity: MainActivity, video: Boolean, dark: Boolean = true) {
    activity.permRevision.value
    val mic = activity.granted(Manifest.permission.RECORD_AUDIO)
    val cam = activity.granted(Manifest.permission.CAMERA)
    if (mic && (!video || cam)) return
    val missing = buildList {
        if (!mic) add("麦克风")
        if (video && !cam) add("相机")
    }
    val bg = if (dark) Color(0xFF7C2D12) else Color(0xFFFFEDD5)
    val fg = if (dark) Color.White else Color(0xFF9A3412)
    Row(
        modifier = Modifier.fillMaxWidth()
            .background(bg)
            .padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "⚠ 未授权${missing.joinToString("、")}，对方将听不到/看不到",
            color = fg, fontSize = 11.sp, modifier = Modifier.weight(1f),
        )
        TextButton(
            onClick = { activity.ensurePermissions(if (video) VIDEO_PERMISSIONS else AUDIO_PERMISSIONS) { } },
            contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
            modifier = Modifier.height(28.dp),
        ) { Text("授权", color = fg, fontSize = 11.sp) }
        TextButton(
            onClick = { activity.openAppSettings() },
            contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
            modifier = Modifier.height(28.dp),
        ) { Text("设置", color = fg, fontSize = 11.sp) }
    }
}

private val DarkBg = Color(0xFF0F172A)
private val DarkCard = Color(0xFF1E293B)
private val DarkText = Color(0xFFF1F5F9)
private val DarkMuted = Color(0xFF94A3B8)

@Composable
private fun JpegImage(
    b64: String?,
    contentDescription: String,
    modifier: Modifier,
    contentScale: ContentScale = ContentScale.Fit,
) {
    val bitmap: ImageBitmap? = remember(b64) {
        if (b64.isNullOrEmpty()) null else runCatching {
            val bytes = Base64.decode(b64, Base64.DEFAULT)
            android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
        }.getOrNull()
    }
    if (bitmap != null) {
        androidx.compose.foundation.Image(
            bitmap = bitmap, contentDescription = contentDescription,
            contentScale = contentScale, modifier = modifier,
        )
    }
}

@Composable
private fun WhiteboardTools(rt: LanZoneRuntime, meeting: Boolean, onClose: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxWidth().background(DarkCard).padding(horizontal = 8.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text("笔色", color = DarkMuted, fontSize = 11.sp)
            WB_PALETTE.forEach { c ->
                val chosen = !rt.wbEraser.value && rt.wbColor.value == c
                Box(
                    modifier = Modifier.size(20.dp).clip(CircleShape).background(Color(c.toInt()))
                        .border(if (chosen) 2.dp else 1.dp, if (chosen) Color.White else DarkMuted, CircleShape)
                        .clickable { rt.wbEraser.value = false; rt.wbColor.value = c },
                )
            }
        }
        // 第二行工具较多，窄屏机型上不能固定一行排开（否则橡皮擦/清屏/收起被挤出屏幕外无法点击）；
        // 改用紧凑胶囊按钮并允许横向滚动。
        Row(
            modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text("粗细", color = DarkMuted, fontSize = 11.sp)
            listOf(2f, 3f, 5f, 8f).forEach { w ->
                val chosen = rt.wbWidth.value == w && !rt.wbEraser.value
                Text(
                    when (w) { 2f -> "细"; 3f -> "中"; 5f -> "粗"; else -> "特粗" },
                    color = if (chosen) Color.White else DarkMuted,
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(if (chosen) QqBlue else Color(0xFF1B2740))
                        .clickable { rt.wbWidth.value = w; rt.wbEraser.value = false }
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                )
            }
            WbToolChip(
                label = if (rt.wbEraser.value) "🧽 橡皮擦 ✓" else "🧽 橡皮擦",
                active = rt.wbEraser.value,
            ) { rt.wbEraser.value = !rt.wbEraser.value }
            WbToolChip("清屏", danger = true) { rt.clearWhiteboard(meeting) }
            WbToolChip("收起") { onClose() }
        }
    }
}

@Composable
private fun WbToolChip(label: String, active: Boolean = false, danger: Boolean = false, onClick: () -> Unit) {
    val bg = when {
        danger -> Color(0xFF3B1D24)
        active -> QqBlue
        else -> Color(0xFF1B2740)
    }
    val fg = when {
        danger -> Color(0xFFF87171)
        active -> Color.White
        else -> DarkText
    }
    Text(
        label, color = fg, fontSize = 11.sp,
        modifier = Modifier
            .clip(RoundedCornerShape(12.dp))
            .background(bg)
            .clickable { onClick() }
            .padding(horizontal = 10.dp, vertical = 5.dp),
    )
}

@Composable
private fun WhiteboardCanvas(rt: LanZoneRuntime, meeting: Boolean, modifier: Modifier) {
    val strokes = if (meeting) rt.meetingWbStrokes else rt.strokes
    Box(modifier = modifier.clip(RoundedCornerShape(10.dp)).background(Color.White)) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            strokes.forEach { s ->
                drawLine(
                    color = Color(s.color.toInt()),
                    start = Offset(s.fromX * size.width, s.fromY * size.height),
                    end = Offset(s.toX * size.width, s.toY * size.height),
                    strokeWidth = s.width,
                    cap = androidx.compose.ui.graphics.StrokeCap.Round,
                )
            }
        }
        Box(modifier = Modifier.fillMaxSize().pointerInput(meeting) {
            var last: Stroke? = null
            fun pos(p: Offset): Stroke {
                val w = size.width.toFloat().coerceAtLeast(1f)
                val h = size.height.toFloat().coerceAtLeast(1f)
                val x = (p.x / w).coerceIn(0f, 1f)
                val y = (p.y / h).coerceIn(0f, 1f)
                return Stroke(x, y, x, y)
            }
            detectDragGestures(
                onDragStart = { offset ->
                    val st = pos(offset)
                    last = st
                    rt.sendStroke(st, st, meeting)
                },
                onDrag = { change, _ ->
                    val st = pos(change.position)
                    last?.let { rt.sendStroke(it, st, meeting) }
                    last = st
                },
                onDragEnd = { last = null },
                onDragCancel = { last = null },
            )
        })
    }
}

@Composable
private fun MeetingTile(rt: LanZoneRuntime, memberId: String, state: MeetingState, modifier: Modifier) {
    val isSelf = memberId == rt.myId.value
    val b64 = if (isSelf) rt.localCameraFrame.value else rt.meetingCameraFrames[memberId]
    val nick = if (isSelf) "${rt.nicknameOf(memberId)}（我）" else rt.nicknameOf(memberId)
    Column(modifier = modifier.clip(RoundedCornerShape(10.dp)).background(DarkCard)) {
        Box(
            modifier = Modifier.fillMaxWidth().height(112.dp).background(Color(0xFF111C33)),
            contentAlignment = Alignment.Center,
        ) {
            if (!b64.isNullOrEmpty()) {
                JpegImage(b64, "摄像头画面", Modifier.fillMaxSize(), ContentScale.Crop)
            } else {
                Box(
                    modifier = Modifier.size(44.dp).clip(CircleShape)
                        .background(OrbColors[(memberId.hashCode() and 0x7FFF) % OrbColors.size]),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(nick.take(1).uppercase(), color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.Bold)
                }
            }
            if (memberId == state.activeSpeaker) {
                Text("🔊", fontSize = 12.sp, modifier = Modifier.align(Alignment.TopEnd).padding(6.dp))
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(if (rt.meetingMuted[memberId] == true) "🔇" else "🎙️", fontSize = 11.sp)
            Spacer(Modifier.width(4.dp))
            Text(nick, color = DarkText, fontSize = 11.sp, maxLines = 1, modifier = Modifier.weight(1f))
            if (memberId == state.screenSharer) Text("共享中", color = QqBlue, fontSize = 10.sp)
        }
    }
}

@Composable
private fun MeetingTab(rt: LanZoneRuntime, activity: MainActivity) {
    val state = rt.meeting.value
    var title by remember { mutableStateOf("") }
    val selected = remember { mutableStateListOf<String>() }

    if (state == null) {
        Column(modifier = Modifier.fillMaxSize().padding(14.dp)) {
            Text("多人会议", color = QqText, fontSize = 17.sp, fontWeight = FontWeight.Bold)
            Text(
                "勾选在线邻居发起音视频会议，会议中任一成员可共享屏幕给所有人。",
                color = QqMuted, fontSize = 12.sp, modifier = Modifier.padding(top = 4.dp),
            )
            OutlinedTextField(
                value = title, onValueChange = { title = it },
                label = { Text("会议主题") }, singleLine = true,
                modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
            )
            Text("参会成员", color = QqMuted, fontSize = 12.sp, modifier = Modifier.padding(top = 12.dp))
            LazyColumn(modifier = Modifier.weight(1f)) {
                items(rt.peers, key = { it.nodeId }) { peer ->
                    val checked = selected.contains(peer.nodeId)
                    FilterChip(
                        selected = checked,
                        onClick = {
                            if (checked) selected.remove(peer.nodeId) else selected.add(peer.nodeId)
                        },
                        label = { Text(peer.nickname) },
                        modifier = Modifier.padding(end = 6.dp),
                    )
                }
            }
            Button(
                onClick = {
                    if (selected.isNotEmpty()) {
                        activity.ensurePermissions(VIDEO_PERMISSIONS) {
                            rt.createMeeting(title.ifBlank { "多人会议" }, selected.toList())
                        }
                    } else {
                        rt.toast.value = "请至少勾选一位在线邻居"
                    }
                },
                modifier = Modifier.fillMaxWidth(),
            ) { Text("＋ 发起多人会议", color = Color.White) }
        }
    } else {
        // Teams / 腾讯会议式会议界面：成员摄像头网格 + 共享屏幕 + 协同白板。
        // 外层脚手架已处理状态栏/导航栏安全区，会议区只铺满内容区，
        // 避免再次叠加 insets 与 14dp 内边距造成四周露浅色边框、挤占画面空间。
        Column(modifier = Modifier.fillMaxSize().background(DarkBg)) {
                PermissionBanner(activity, video = true, dark = true)
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "${state.title} · ${state.members.size} 人",
                            color = DarkText, fontSize = 16.sp, fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            "主持人: ${rt.nicknameOf(state.host)} · 发言人: ${rt.nicknameOf(state.activeSpeaker)}",
                            color = DarkMuted, fontSize = 11.sp,
                        )
                    }
                }
                if (rt.meetingWbVisible.value) {
                    WhiteboardTools(rt, meeting = true, onClose = { rt.meetingWbVisible.value = false })
                    WhiteboardCanvas(
                        rt, meeting = true,
                        modifier = Modifier.fillMaxWidth().weight(1f).padding(8.dp),
                    )
                } else {
                    val frame = rt.meetingScreenFrame.value
                    if (!frame.isNullOrEmpty()) {
                        Box(
                            modifier = Modifier.fillMaxWidth().weight(1f).padding(8.dp)
                                .clip(RoundedCornerShape(10.dp)).background(Color(0xFF0B1020)),
                            contentAlignment = Alignment.Center,
                        ) {
                            JpegImage(frame, "会议共享屏幕", Modifier.fillMaxSize(), ContentScale.Fit)
                        }
                        Text(
                            if (state.screenSharer == null) "共享屏幕"
                            else "${rt.nicknameOf(state.screenSharer!!)} 正在共享屏幕",
                            color = DarkMuted, fontSize = 11.sp,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 2.dp),
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth().height(104.dp)
                                .horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            state.members.forEach { id -> MeetingTile(rt, id, state, Modifier.width(124.dp)) }
                        }
                    } else {
                        Column(
                            modifier = Modifier.fillMaxWidth().weight(1f)
                                .verticalScroll(rememberScrollState()).padding(horizontal = 8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            state.members.chunked(2).forEach { row ->
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    row.forEach { id -> MeetingTile(rt, id, state, Modifier.weight(1f)) }
                                    if (row.size == 1) Spacer(Modifier.weight(1f))
                                }
                            }
                        }
                    }
                }
                Column(
                    modifier = Modifier.fillMaxWidth().background(DarkCard).padding(horizontal = 8.dp, vertical = 8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(horizontalArrangement = Arrangement.SpaceEvenly, modifier = Modifier.fillMaxWidth()) {
                        ActionChip(
                            if (rt.meetingSelfMuted.value) "🔊 取消静音" else "🔇 静音",
                            rt.meetingSelfMuted.value,
                        ) { rt.meetingSetMute(!rt.meetingSelfMuted.value) }
                        ActionChip(
                            if (rt.meetingCameraOn.value) "📷 关摄像头" else "📷 摄像头",
                            rt.meetingCameraOn.value,
                        ) { rt.meetingSetCamera(!rt.meetingCameraOn.value) }
                        ActionChip(
                            if (rt.meetingSharing.value) "⏹ 停共享" else "🖥️ 共享手机屏幕",
                            rt.meetingSharing.value,
                        ) {
                            if (rt.meetingSharing.value || rt.screenSharingCall.value) {
                                rt.stopScreenShare()
                                rt.meetingSetShare(false)
                            } else {
                                rt.startScreenShare(state.id, state.members.filter { it != rt.myId.value })
                                rt.meetingSetShare(true)
                            }
                        }
                    }
                    Row(horizontalArrangement = Arrangement.SpaceEvenly, modifier = Modifier.fillMaxWidth()) {
                        ActionChip("📝 白板", rt.meetingWbVisible.value) {
                            rt.meetingWbVisible.value = !rt.meetingWbVisible.value
                        }
                        ActionChip("✋ 举手", rt.handRaised.value) { rt.toggleHand() }
                        ActionChip("离开会议", false, danger = true) { rt.leaveMeeting() }
                    }
                }
            }
    }
}

@Composable
private fun GroupChatTab(rt: LanZoneRuntime) {
    var text by remember { mutableStateOf("") }
    val selected = remember { mutableStateListOf<String>() }
    Column(modifier = Modifier.fillMaxSize().padding(14.dp)) {
        Text("群聊与全员广播", color = QqText, fontSize = 17.sp, fontWeight = FontWeight.Bold)
        Text(
            "不勾选成员=全员广播；勾选成员=仅向这些人发送群聊消息。",
            color = QqMuted, fontSize = 12.sp, modifier = Modifier.padding(top = 4.dp),
        )
        LazyColumn(modifier = Modifier.weight(1f).fillMaxWidth()) {
            items(rt.groupMessages) { m ->
                Row(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 3.dp),
                    horizontalArrangement = if (m.outgoing) Arrangement.End else Arrangement.Start,
                ) {
                    Column(
                        modifier = Modifier.clip(RoundedCornerShape(10.dp))
                            .background(if (m.outgoing) QqBubbleMe else QqBubbleOther)
                            .padding(horizontal = 12.dp, vertical = 6.dp),
                        horizontalAlignment = if (m.outgoing) Alignment.End else Alignment.Start,
                    ) {
                        Text(m.text, color = if (m.outgoing) Color.White else QqText, fontSize = 13.sp)
                        Text(formatTime(m.ts), color = if (m.outgoing) Color.White.copy(alpha = 0.8f) else QqMuted, fontSize = 10.sp)
                    }
                }
            }
        }
        LazyColumn(modifier = Modifier.height(72.dp)) {
            items(rt.peers, key = { it.nodeId }) { peer ->
                val checked = selected.contains(peer.nodeId)
                FilterChip(
                    selected = checked,
                    onClick = {
                        if (checked) selected.remove(peer.nodeId) else selected.add(peer.nodeId)
                    },
                    label = { Text(peer.nickname, fontSize = 11.sp) },
                    modifier = Modifier.padding(end = 6.dp),
                )
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            OutlinedTextField(
                value = text, onValueChange = { text = it },
                modifier = Modifier.weight(1f), singleLine = true,
                placeholder = { Text("输入消息") },
            )
            Button(onClick = {
                val msg = text.trim()
                if (msg.isNotEmpty()) {
                    if (selected.isEmpty()) rt.sendGroupText(msg)
                    else {
                        val gid = "grp-" + selected.sorted().joinToString("-")
                        rt.sendGroupChat(gid, "群聊(${selected.size}人)", selected.toList(), msg)
                    }
                    text = ""
                }
            }) { Text("发送", color = Color.White) }
        }
    }
}

@Composable
private fun SettingsPanel(
    zoneName: String, zoneToken: String, nickname: String, mode: ReceiveModeBridge, ready: Boolean,
    newestAtBottom: Boolean, soundEnabled: Boolean, soundVolume: Float,
    blacklist: List<String>, onUnblock: (String) -> Unit,
    onZoneName: (String) -> Unit, onToken: (String) -> Unit, onNickname: (String) -> Unit,
    onMode: (ReceiveModeBridge) -> Unit, onNewestAtBottom: (Boolean) -> Unit,
    onSoundEnabled: (Boolean) -> Unit, onSoundVolume: (Float) -> Unit,
    onDismiss: () -> Unit, onJoin: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("⚙️ Zone 设置", color = QqText) },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth().heightIn(max = 420.dp)
                    .verticalScroll(rememberScrollState()),
            ) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(zoneName, onZoneName, label = { Text("Zone 名称") }, singleLine = true)
                OutlinedTextField(zoneToken, onToken, label = { Text("Zone Token") }, singleLine = true)
                OutlinedTextField(nickname, onNickname, label = { Text("我的昵称") }, singleLine = true)
                Text(
                    "名称与 Token 必须与 PC 端完全一致；任一不匹配都无法看到彼此。",
                    color = QqMuted, fontSize = 11.sp, lineHeight = 16.sp,
                )
                Text("接收策略", color = QqMuted, fontSize = 12.sp)
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    listOf(
                        "直接接收" to ReceiveModeBridge.AUTO_ACCEPT,
                        "询问" to ReceiveModeBridge.ASK,
                        "另存为" to ReceiveModeBridge.SAVE_AS_DIALOG,
                        "拒绝" to ReceiveModeBridge.REJECT_ALL,
                    ).forEach { (label, value) ->
                        FilterChip(
                            selected = mode == value,
                            onClick = { onMode(value) },
                            label = { Text(label, fontSize = 11.sp) },
                        )
                    }
                }
                Text("聊天消息顺序", color = QqMuted, fontSize = 12.sp)
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    FilterChip(
                        selected = newestAtBottom,
                        onClick = { onNewestAtBottom(true) },
                        label = { Text("下方最新（默认）", fontSize = 11.sp) },
                    )
                    FilterChip(
                        selected = !newestAtBottom,
                        onClick = { onNewestAtBottom(false) },
                        label = { Text("上方最新", fontSize = 11.sp) },
                    )
                }
                Text("提示音（来消息 / 来电 / 来视频 / 传输完成）", color = QqMuted, fontSize = 12.sp)
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    FilterChip(
                        selected = soundEnabled,
                        onClick = { onSoundEnabled(!soundEnabled) },
                        label = { Text(if (soundEnabled) "🔔 已开启" else "🔇 已静音", fontSize = 11.sp) },
                    )
                    listOf("🔇 静音" to 0f, "🌱 轻柔" to 0.3f, "🔔 标准" to 0.65f, "📢 响亮" to 1f)
                        .forEach { (label, vol) ->
                            val active = if (vol == 0f) !soundEnabled
                            else soundEnabled && kotlin.math.abs(soundVolume - vol) < 0.05f
                            FilterChip(
                                selected = active,
                                onClick = { onSoundVolume(vol) },
                                label = { Text(label, fontSize = 11.sp) },
                            )
                        }
                }
                if (blacklist.isNotEmpty()) {
                    Text("🚫 黑名单（对方发起的对话/语音/视频均不提示）", color = QqMuted, fontSize = 12.sp)
                    blacklist.forEach { id ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(id.take(12), color = QqText, fontSize = 11.sp, modifier = Modifier.weight(1f))
                            TextButton(onClick = { onUnblock(id) }) { Text("解除拉黑", fontSize = 11.sp) }
                        }
                    }
                }
            }
            }
        },
        confirmButton = { TextButton(onClick = onJoin) { Text(if (ready) "保存并重新加入" else "保存并加入", color = QqBlue) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("取消") } },
        containerColor = QqCard,
        titleContentColor = QqText,
        textContentColor = QqText,
    )
}

/** QQ 式全屏来电接听页：拒绝后立即消失，无残留窗口或提示。 */
@Composable
private fun IncomingMeetingScreen(
    rt: LanZoneRuntime,
    invite: MeetingState,
    onAccept: () -> Unit,
    onReject: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF0F172A))
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(top = 48.dp)) {
            Text("多人会议邀请", color = Color(0xFF93C5FD), fontSize = 14.sp)
            Spacer(Modifier.height(20.dp))
            Box(
                modifier = Modifier.size(92.dp).clip(RoundedCornerShape(24.dp))
                    .background(QqBlue),
                contentAlignment = Alignment.Center,
            ) {
                Text("📞", color = Color.White, fontSize = 40.sp)
            }
            Spacer(Modifier.height(18.dp))
            Text(invite.title, color = Color.White, fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.height(8.dp))
            Text(
                "${rt.nicknameOf(invite.host)} 邀请你加入 · ${invite.members.size} 人",
                color = Color(0xFFCBD5E1), fontSize = 13.sp,
            )
            Spacer(Modifier.height(6.dp))
            Text("会议默认自带语音、屏幕共享与协同白板", color = Color(0xFF94A3B8), fontSize = 12.sp)
        }
        Row(
            modifier = Modifier.fillMaxWidth().padding(bottom = 36.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    modifier = Modifier.size(64.dp).clip(CircleShape)
                        .background(Color(0xFFEF4444)).clickable(onClick = onReject),
                    contentAlignment = Alignment.Center,
                ) { Text("✕", color = Color.White, fontSize = 26.sp) }
                Spacer(Modifier.height(8.dp))
                Text("拒绝", color = Color(0xFFCBD5E1), fontSize = 12.sp)
            }
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    modifier = Modifier.size(64.dp).clip(CircleShape)
                        .background(Color(0xFF22C55E)).clickable(onClick = onAccept),
                    contentAlignment = Alignment.Center,
                ) { Text("✓", color = Color.White, fontSize = 26.sp) }
                Spacer(Modifier.height(8.dp))
                Text("同意加入", color = Color(0xFFCBD5E1), fontSize = 12.sp)
            }
        }
    }
}

@Composable
private fun IncomingCallScreen(
    rt: LanZoneRuntime,
    invite: CallInviteInfo,
    onAccept: () -> Unit,
    onReject: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF0F172A))
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(top = 48.dp)) {
            Text(
                if (invite.video) "视频通话邀请" else "语音通话邀请",
                color = Color(0xFF93C5FD), fontSize = 14.sp,
            )
            Spacer(Modifier.height(20.dp))
            Box(
                modifier = Modifier.size(92.dp).clip(RoundedCornerShape(24.dp))
                    .background(QqBlue),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    rt.nicknameOf(invite.from).take(1).uppercase(),
                    color = Color.White, fontSize = 38.sp, fontWeight = FontWeight.Bold,
                )
            }
            Spacer(Modifier.height(18.dp))
            Text(rt.nicknameOf(invite.from), color = Color.White, fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.height(8.dp))
            Text("来自局域网 Zone 的端到端加密来电", color = Color(0xFF94A3B8), fontSize = 12.sp)
        }
        Row(
            modifier = Modifier.fillMaxWidth().padding(bottom = 36.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    modifier = Modifier.size(64.dp).clip(RoundedCornerShape(32.dp))
                        .background(Color(0xFFEF4444)).clickable(onClick = onReject),
                    contentAlignment = Alignment.Center,
                ) { Text("✕", color = Color.White, fontSize = 26.sp) }
                Spacer(Modifier.height(8.dp))
                Text("拒绝", color = Color(0xFFCBD5E1), fontSize = 12.sp)
            }
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    modifier = Modifier.size(64.dp).clip(RoundedCornerShape(32.dp))
                        .background(Color(0xFF22C55E)).clickable(onClick = onAccept),
                    contentAlignment = Alignment.Center,
                ) { Text("✓", color = Color.White, fontSize = 26.sp) }
                Spacer(Modifier.height(8.dp))
                Text("接听", color = Color(0xFFCBD5E1), fontSize = 12.sp)
            }
        }
    }
}

@Composable
private fun CallScreen(rt: LanZoneRuntime, activity: MainActivity, peer: String, onClose: () -> Unit) {
    val nick = rt.nicknameOf(peer)
    var showWhiteboard by remember { mutableStateOf(false) }
    val remoteFrame = rt.remoteCameraFrames[peer] ?: rt.screenFrames[peer]
    val sid = rt.activeSessionId.value ?: ""

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(DarkBg)
            .statusBarsPadding()
            .navigationBarsPadding(),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "‹ 返回", color = Color.White, fontSize = 14.sp,
                modifier = Modifier.clickable { onClose() }.padding(end = 12.dp),
            )
            Column(modifier = Modifier.weight(1f)) {
                Text(nick, color = DarkText, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
                Text(
                    if (rt.activeSessionId.value != null) "已连接 · 端到端加密"
                    else if (rt.activeCallVideo.value) "正在接通视频…" else "正在接通语音…",
                    color = Color(0xFF8ED9FF), fontSize = 11.sp,
                )
            }
            Text(if (rt.activeCallVideo.value) "🎥" else "🎙️", fontSize = 20.sp)
        }
        PermissionBanner(activity, video = rt.activeCallVideo.value, dark = true)

        if (showWhiteboard) {
            WhiteboardTools(rt, meeting = false, onClose = { showWhiteboard = false })
            WhiteboardCanvas(
                rt, meeting = false,
                modifier = Modifier.fillMaxWidth().weight(1f).padding(8.dp),
            )
        } else {
            Box(
                modifier = Modifier.fillMaxWidth().weight(1f).padding(12.dp),
                contentAlignment = Alignment.Center,
            ) {
                if (!remoteFrame.isNullOrEmpty()) {
                    JpegImage(remoteFrame, "对方画面", Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)))
                } else {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Box(
                            modifier = Modifier.size(96.dp).clip(CircleShape)
                                .background(OrbColors[(peer.hashCode() and 0x7FFF) % OrbColors.size]),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(nick.take(1).uppercase(), color = Color.White, fontSize = 36.sp, fontWeight = FontWeight.Bold)
                        }
                        Spacer(Modifier.height(14.dp))
                        Text(nick, color = DarkText, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
                        Text(
                            if (rt.activeCallVideo.value) "等待对方开启摄像头…" else "语音通话中 · 端到端加密",
                            color = DarkMuted, fontSize = 12.sp,
                        )
                    }
                }
                // 开启摄像头时本地小窗显示实时画面，支持前后摄切换
                Box(
                    modifier = Modifier.align(Alignment.TopEnd).padding(8.dp)
                        .size(width = 92.dp, height = 124.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .border(1.dp, Color.White.copy(alpha = 0.35f), RoundedCornerShape(10.dp))
                        .background(DarkCard),
                    contentAlignment = Alignment.Center,
                ) {
                    val local = rt.localCameraFrame.value
                    if (!local.isNullOrEmpty() && rt.cameraEnabled.value) {
                        JpegImage(local, "本地摄像头", Modifier.fillMaxSize(), ContentScale.Crop)
                    } else {
                        Text("本地预览", color = DarkMuted, fontSize = 10.sp)
                    }
                    Text(
                        if (rt.cameraFacing.value == "front") "前置" else "后置",
                        color = Color.White, fontSize = 9.sp,
                        modifier = Modifier.align(Alignment.BottomStart).padding(4.dp),
                    )
                }
            }
        }

        // 微信/QQ 式底部操作栏，不再弹任何对话框
        Column(
            modifier = Modifier.fillMaxWidth().background(DarkCard)
                .padding(horizontal = 10.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(horizontalArrangement = Arrangement.SpaceEvenly, modifier = Modifier.fillMaxWidth()) {
                ActionChip(
                    if (rt.audioMuted.value) "🔇 取消静音" else "🎙️ 静音",
                    rt.audioMuted.value,
                ) { rt.toggleMute() }
                ActionChip(
                    if (rt.cameraEnabled.value) "📷 关闭摄像头" else "📷 开摄像头",
                    rt.cameraEnabled.value,
                ) {
                    if (rt.cameraEnabled.value) rt.stopCamera()
                    else rt.startCamera(peer, sid)
                }
                ActionChip("🔄 切换前后", false) { rt.switchCamera() }
            }
            Row(horizontalArrangement = Arrangement.SpaceEvenly, modifier = Modifier.fillMaxWidth()) {
                ActionChip(
                    if (rt.screenSharingCall.value) "⏹ 停共享" else "🖥️ 共享屏幕",
                    rt.screenSharingCall.value,
                ) { rt.toggleScreenShare(null, listOf(peer)) }
                ActionChip("📝 白板", showWhiteboard || rt.strokes.isNotEmpty()) {
                    showWhiteboard = !showWhiteboard
                }
                ActionChip("📵 挂断", false, danger = true, onClick = onClose)
            }
        }
    }
}

@Composable
private fun ActionChip(
    label: String,
    active: Boolean,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    val bg = when {
        danger -> QqDanger
        active -> QqBlue
        else -> Color(0xFF263454)
    }
    Text(
        label,
        color = Color.White,
        fontSize = 12.sp,
        fontWeight = FontWeight.Medium,
        modifier = Modifier
            .clip(RoundedCornerShape(18.dp))
            .background(bg)
            .clickable { onClick() }
            .padding(horizontal = 14.dp, vertical = 9.dp),
    )
}

@Composable
private fun ShareTab(rt: LanZoneRuntime) {
    val browsing = rt.browsePath.value.isNotBlank()
    Column(modifier = Modifier.fillMaxSize().padding(12.dp)) {
        if (browsing) {
            val peerName = rt.peers.find { it.nodeId == rt.browsePeer.value }?.nickname
                ?: rt.browsePeer.value.take(8)
            val dirName = File(rt.browsePath.value).name.ifEmpty { rt.browsePath.value }
            Row(verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = { rt.browseBack() }) { Text("⬆️ 返回", color = QqBlue) }
                Text(
                    "$peerName / $dirName（${rt.browseEntries.size} 项）",
                    color = QqText, fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                    maxLines = 1, modifier = Modifier.weight(1f),
                )
            }
            LazyColumn(
                modifier = Modifier.fillMaxWidth().weight(1f),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                items(rt.browseEntries, key = { it.path }) { entry ->
                    ShareEntryRow(
                        entry = entry,
                        onBrowse = if (entry.category == "文件夹") {
                            { rt.listDir(rt.browsePeer.value, entry.path) }
                        } else null,
                        onDownload = { rt.requestFile(rt.browsePeer.value, entry.path) },
                    )
                }
            }
        } else {
            Text("📥 邻居共享", color = QqBlue, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
            if (rt.neighborShares.isEmpty()) {
                Text(
                    "暂无邻居共享内容；邻居在桌面端「媒体库 → 共享文件/文件夹」发布后即可浏览下载",
                    color = QqMuted, fontSize = 12.sp, modifier = Modifier.padding(top = 8.dp),
                )
            }
            LazyColumn(
                modifier = Modifier.fillMaxWidth().weight(1f),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                items(rt.neighborShares.keys.toList(), key = { it }) { peer ->
                    val (nick, items) = rt.neighborShares[peer] ?: return@items
                    Text("👤 $nick", color = QqText, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                    items.forEach { entry ->
                        ShareEntryRow(
                            entry = entry,
                            onBrowse = if (entry.category == "文件夹") {
                                { rt.browseStack.clear(); rt.listDir(peer, entry.path, push = false) }
                            } else null,
                            onDownload = { rt.requestFile(peer, entry.path) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ShareEntryRow(
    entry: SharedEntry,
    onBrowse: (() -> Unit)?,
    onDownload: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth()
            .background(QqCard, RoundedCornerShape(10.dp))
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                "${if (entry.category == "文件夹") "📁" else "📄"} ${entry.name}",
                color = QqText, fontSize = 13.sp, maxLines = 1,
            )
            Text(
                "${entry.category} · ${entry.size / 1024} KB",
                color = QqMuted, fontSize = 11.sp,
            )
        }
        if (onBrowse != null) {
            TextButton(onClick = onBrowse) { Text("📂 浏览", color = QqBlue, fontSize = 11.sp) }
        }
        TextButton(onClick = onDownload) { Text("⬇️ 下载", color = QqBlue, fontSize = 11.sp) }
    }
}

private fun formatTime(ts: Long): String {
    if (ts <= 0L) return ""
    return java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault())
        .format(java.util.Date(ts * 1000L))
}

private fun formatSize(size: Long, isDir: Boolean): String = when {
    isDir -> "文件夹"
    size < 1024 -> "$size B"
    size < 1024 * 1024 -> String.format("%.1f KB", size / 1024.0)
    else -> String.format("%.1f MB", size / (1024.0 * 1024.0))
}

private val IMAGE_EXT = Regex("(?i)\\.(png|jpe?g|gif|webp|bmp)$")

private fun copyUriToCache(context: Context, uri: Uri): String? {
    var displayName: String? = null
    var mimeType: String? = null
    runCatching {
        context.contentResolver.query(uri, null, null, null, null)?.use { c ->
            val ni = c.getColumnIndex(android.provider.MediaStore.MediaColumns.DISPLAY_NAME)
            val mi = c.getColumnIndex(android.provider.MediaStore.MediaColumns.MIME_TYPE)
            if (c.moveToFirst()) {
                if (ni >= 0) displayName = c.getString(ni)
                if (mi >= 0) mimeType = c.getString(mi)
            }
        }
    }
    if (displayName.isNullOrBlank()) displayName = DocumentFile.fromSingleUri(context, uri)?.name
    if (displayName.isNullOrBlank()) displayName = "share-${System.currentTimeMillis()}"
    val isImage = mimeType?.startsWith("image/") == true || displayName!!.contains(IMAGE_EXT)
    if (!displayName!!.contains(IMAGE_EXT)) {
        val ext = when (mimeType) {
            "image/png" -> ".png"
            "image/gif" -> ".gif"
            "image/webp" -> ".webp"
            "image/bmp" -> ".bmp"
            else -> if (mimeType?.startsWith("image/") == true) ".jpg" else ""
        }
        displayName += ext
    }
    val dir = File(context.cacheDir, "share").apply { mkdirs() }
    val out = File(dir, displayName!!)
    return try {
        context.contentResolver.openInputStream(uri)?.use { input ->
            FileOutputStream(out).use { output -> input.copyTo(output) }
        } ?: return null
        if (isImage) compressImageIfNeeded(out) else out.absolutePath
    } catch (_: Exception) {
        null
    }
}

/** 超过 3MB 或缺少合法扩展名的图片压缩/转码为 JPEG，确保走内联图片通道而非文件卡片。 */
private fun compressImageIfNeeded(file: File): String {
    if (file.length() <= 3 * 1024 * 1024 && file.name.contains(IMAGE_EXT)) return file.absolutePath
    val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
    android.graphics.BitmapFactory.decodeFile(file.absolutePath, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return file.absolutePath
    var sample = 1
    while (maxOf(bounds.outWidth, bounds.outHeight) / sample > 1600) sample *= 2
    val bmp = android.graphics.BitmapFactory.decodeFile(
        file.absolutePath, android.graphics.BitmapFactory.Options().apply { inSampleSize = sample }
    ) ?: return file.absolutePath
    val out = File(file.parentFile, file.nameWithoutExtension + "-lz.jpg")
    runCatching {
        FileOutputStream(out).use { bmp.compress(android.graphics.Bitmap.CompressFormat.JPEG, 82, it) }
    }
    bmp.recycle()
    return if (out.isFile && out.length() > 0) out.absolutePath else file.absolutePath
}

private fun copyTreeToCache(context: Context, uri: Uri): String? {
    val tree = DocumentFile.fromTreeUri(context, uri) ?: return null
    val root = File(context.cacheDir, "save/${tree.name ?: "download"}").apply { mkdirs() }
    return try {
        fun copyDir(src: DocumentFile, dst: File) {
            dst.mkdirs()
            src.listFiles().forEach { child ->
                val target = File(dst, child.name ?: return@forEach)
                if (child.isDirectory) copyDir(child, target)
                else if (child.isFile) {
                    context.contentResolver.openInputStream(child.uri)?.use { input ->
                        FileOutputStream(target).use { output -> input.copyTo(output) }
                    }
                }
            }
        }
        copyDir(tree, root)
        root.absolutePath
    } catch (_: Exception) {
        null
    }
}

private fun findReceivedFile(context: Context, name: String): File? {
    val root = context.getExternalFilesDir("received") ?: context.filesDir
    fun search(dir: File, depth: Int): File? {
        if (depth > 2 || !dir.isDirectory) return null
        val direct = File(dir, name)
        if (direct.isFile) return direct
        dir.listFiles()?.filter { it.isDirectory }?.forEach { sub ->
            search(sub, depth + 1)?.let { return it }
        }
        return null
    }
    return search(root, 0)
}

private fun writeAttachmentToUri(context: Context, msg: ChatMsg, uri: Uri): Boolean {
    return try {
        if (msg.kind == "image" && msg.dataB64.isNotEmpty()) {
            val bytes = Base64.decode(msg.dataB64, Base64.DEFAULT)
            context.contentResolver.openOutputStream(uri)?.use { it.write(bytes) } ?: return false
        } else {
            val src = File(msg.path).takeIf { it.isFile() } ?: findReceivedFile(context, msg.name)
                ?: return false
            context.contentResolver.openOutputStream(uri)?.use { out ->
                src.inputStream().use { inp -> inp.copyTo(out) }
            } ?: return false
        }
        true
    } catch (_: Exception) {
        false
    }
}
