package app.plumo

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.background
import androidx.compose.foundation.verticalScroll
import com.composables.icons.lucide.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.viewmodel.compose.viewModel
import java.text.DateFormat
import java.util.Date

private tailrec fun Context.hostActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.hostActivity()
    else -> null
}

@Composable
fun SyncScreen(root: String, onBack: () -> Unit) {
    val model: SyncViewModel = viewModel(key = "plumo-sync:$root")
    val window = LocalContext.current.hostActivity()?.window
    DisposableEffect(window) {
        val flag = WindowManager.LayoutParams.FLAG_SECURE
        val added = window != null && (window.attributes.flags and flag) == 0
        if (added) window?.addFlags(flag)
        onDispose { if (added) window?.clearFlags(flag) }
    }
    LaunchedEffect(model) { model.open(root) }
    BackHandler { model.leave(onBack) }
    // Keep credentials and recovery material out of the Activity's saved state.
    CompositionLocalProvider(LocalSaveableStateRegistry provides null) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.safeDrawingPadding().imePadding(), horizontalAlignment = Alignment.CenterHorizontally) {
                PageHeader("加密同步", model.canLeave) { model.leave(onBack) }
                val busy = model.busy.isNotEmpty()
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                val scroll = rememberScrollState()
                val focus = LocalFocusManager.current
                val profile = model.profile
                LaunchedEffect(busy, model.error, model.message, profile?.vault) {
                    if (busy) focus.clearFocus(force = true)
                    if (busy || model.error.isNotEmpty() || model.message.isNotEmpty() || profile != null) {
                        scroll.scrollTo(0)
                    }
                }
                Column(
                    Modifier.weight(1f).widthIn(max = 560.dp).fillMaxWidth().verticalScroll(scroll)
                        .padding(horizontal = 20.dp, vertical = 16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    val notice = model.busy.ifEmpty { model.error.ifEmpty { model.message } }
                    if (notice.isNotEmpty()) {
                        Text(notice, Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.shapes.small)
                            .padding(12.dp).semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyMedium,
                            color = if (model.error.isNotEmpty()) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary)
                    }
                    when {
                        model.pairingId.isNotEmpty() -> {
                            SyncHeading("等待设备批准")
                            SyncHint("请在另一台设备上核对设备名称和编号：")
                            Text(model.deviceName.trim())
                            Text(model.pairingId, fontFamily = FontFamily.Monospace)
                            CommandButton("停止等待", Lucide.X, secondary = true, action = model::stopWaiting)
                        }
                        !model.ready -> if (!busy && model.error.isNotEmpty()) {
                            CommandButton("重新读取", Lucide.RefreshCw, secondary = true) { model.open(root) }
                            DisconnectAction(model)
                        }
                        profile == null -> BackendSetup(model, !busy)
                        profile.recovery.isNotEmpty() -> RecoveryStep(model, profile, !busy && !model.unsaved)
                        !model.unsaved -> ConnectedVault(model, profile, !busy)
                    }
                    if (model.unsaved && !busy) {
                        CommandButton("重新保存到本机", Lucide.Save, modifier = Modifier.fillMaxWidth(), action = model::retrySave)
                    }
                }
            }
        }
    }
}

@Composable
private fun SyncHint(text: String) {
    Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun SyncHeading(text: String) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Icon(Lucide.Lock, null, Modifier.size(18.dp), MaterialTheme.colorScheme.primary)
        Text(text, style = MaterialTheme.typography.titleMedium)
    }
}

@Composable
private fun SyncField(
    label: String,
    value: String,
    enabled: Boolean,
    keyboard: KeyboardType = KeyboardType.Text,
    onChange: (String) -> Unit
) {
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium)
        Field(value, { if (enabled) onChange(it) }, if (keyboard == KeyboardType.Uri) "https://" else "",
            Modifier.fillMaxWidth(), enabled = enabled, keyboard = keyboard,
            transformation = if (keyboard == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None)
    }
}

@Composable
private fun BackendSetup(model: SyncViewModel, enabled: Boolean) {
    val palette = MaterialTheme.colorScheme
    SyncHeading("存储服务")
    Row(Modifier.fillMaxWidth().selectableGroup().background(palette.surfaceVariant, MaterialTheme.shapes.medium).padding(3.dp)) {
        Provider.entries.forEach { service ->
            val active = model.provider == service
            Box(Modifier.weight(1f).background(if (active) palette.surface else palette.surfaceVariant, MaterialTheme.shapes.small)
                .selectable(active, enabled, Role.RadioButton) { model.select(service) }.heightIn(min = 42.dp),
                contentAlignment = Alignment.Center) {
                Text(service.label, style = MaterialTheme.typography.labelLarge, color = if (active) palette.primary else palette.onSurfaceVariant)
            }
        }
    }
    SyncHint(when (model.provider) {
        Provider.DAV -> "使用专用的 HTTPS 目录。"
        Provider.S3 -> "兼容 S3 的对象存储，端点不含路径。"
        Provider.GITHUB -> "使用专用私有仓库和已有分支，令牌需有该仓库的内容读写权限。"
    })
    model.provider.fields.forEach { (field, label) ->
        key(model.provider, field) {
            val keyboard = when (field) {
                "url", "endpoint" -> KeyboardType.Uri
                "password", "access_key", "secret_key", "token" -> KeyboardType.Password
                else -> KeyboardType.Text
            }
            SyncField(label, model.fields[field].orEmpty(), enabled, keyboard) { model.update(field, it) }
        }
    }
    CommandButton("测试连接", Lucide.Cloud, enabled, secondary = true, modifier = Modifier.fillMaxWidth(), action = model::test)
    HorizontalDivider(Modifier.padding(vertical = 8.dp), thickness = .5.dp)
    SyncHeading("端到端加密库")
    SyncField("本机名称", model.deviceName, enabled) { model.deviceName = it }
    val colors = MaterialTheme.colorScheme
    Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        JoinMode.entries.chunked(2).forEach { modes ->
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                modes.forEach { mode ->
                    val selected = model.mode == mode
                    Row(
                        Modifier.weight(1f).background(if (selected) colors.primaryContainer else colors.surfaceContainerLow,
                            MaterialTheme.shapes.small).selectable(selected, enabled, Role.RadioButton) {
                            if (!selected) {
                                model.secret = ""
                                model.mode = mode
                            }
                        }.heightIn(min = 46.dp).padding(horizontal = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        val tone = if (selected) colors.primary else colors.onSurfaceVariant
                        Icon(when (mode) {
                            JoinMode.CREATE -> Lucide.Plus
                            JoinMode.PAIR -> Lucide.Smartphone
                            JoinMode.PASSWORD -> Lucide.Lock
                            else -> Lucide.KeyRound
                        }, null, Modifier.size(16.dp), tone)
                        Text(mode.label, style = MaterialTheme.typography.titleSmall, color = if (selected) tone else colors.onSurface)
                    }
                }
            }
        }
    }
    val create = model.mode == JoinMode.CREATE
    if (create) {
        SyncHint("仅在第一台设备上使用空目录创建。请准备好离线保存恢复密钥。")
    } else {
        val label = when (model.mode) {
            JoinMode.PAIR -> "六位配对码或配对链接"
            JoinMode.PASSWORD -> "加密库主密码（非存储服务密码）"
            else -> "加密库恢复密钥"
        }
        key(model.mode) {
            SyncField(label, model.secret, enabled, KeyboardType.Password) { model.secret = it }
        }
    }
    CommandButton(if (create) "创建加密库" else "加入加密库", Lucide.ShieldCheck, enabled,
        modifier = Modifier.fillMaxWidth(), action = model::connect)
}

@Composable
private fun RecoveryStep(model: SyncViewModel, profile: SyncProfile, enabled: Boolean) {
    var saved by remember(profile.vault) { mutableStateOf(false) }
    SyncHeading("保存恢复密钥")
    SyncHint("请按顺序抄写完整密钥，离线保管。确认后本机将不再显示。丢失所有解锁方式后，无法恢复远端笔记。")
    Text(profile.recovery, Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.shapes.medium)
        .padding(16.dp), fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.titleMedium)
    Row(Modifier.fillMaxWidth().toggleable(saved, enabled, Role.Checkbox) { saved = it },
        verticalAlignment = Alignment.CenterVertically) {
        Checkbox(checked = saved, onCheckedChange = null, enabled = enabled, modifier = Modifier.padding(12.dp))
        Text("我已离线保存并核对恢复密钥")
    }
    CommandButton("确认并继续", Lucide.Check, enabled && saved, modifier = Modifier.fillMaxWidth(), action = model::acknowledge)
}

@Composable
private fun ConnectedVault(model: SyncViewModel, profile: SyncProfile, enabled: Boolean) {
    val url = remember(profile.backend) { syncLocation(profile.backend) }
    SyncHeading("已连接加密库")
    Text(url, style = MaterialTheme.typography.bodyMedium)
    SyncHint("库编号  ${profile.vault}")
    HorizontalDivider(Modifier.padding(vertical = 4.dp))
    if (profile.lastSync > 0) {
        val time = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(profile.lastSync))
        Text("上次成功同步  $time", style = MaterialTheme.typography.titleSmall)
        Text(profile.summary, style = MaterialTheme.typography.bodyMedium)
    } else {
        Text("尚未同步", style = MaterialTheme.typography.titleMedium)
        SyncHint("首次同步会合并本机与远端笔记。请先确认库编号并备份重要内容。")
    }
    CommandButton("立即同步", Lucide.RefreshCw, enabled, modifier = Modifier.fillMaxWidth()) { model.sync() }
    model.guard?.let { guard ->
        val deleting = guard == SyncGuard.DELETE
        ConfirmAction(
            label = if (deleting) "允许本次批量删除" else "重新绑定并合并",
            warning = if (deleting) "大量删除将同步到远端和其他设备。请确认删除符合预期，并且已有备份。"
                else "将当前本地目录与此远端库重新绑定，双方内容会合并。请确认两边均已备份。",
            enabled = enabled
        ) { model.sync(guard) }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        TextButton(onClick = model::test, enabled = enabled) { Text("测试连接") }
        DisconnectAction(model)
    }
}

@Composable
private fun DisconnectAction(model: SyncViewModel) {
    ConfirmAction(
        label = "断开连接",
        warning = "这会清除本机的同步凭据、设备密钥和同步进度。不会删除笔记，也不会撤销远端设备。重新加入需要恢复密钥、主密码或其他已授权设备。",
        enabled = model.canLeave,
        onConfirm = model::disconnect
    )
}

@Composable
private fun ConfirmAction(label: String, warning: String, enabled: Boolean, onConfirm: () -> Unit) {
    var show by remember(label) { mutableStateOf(false) }
    TextButton(onClick = { show = true }, enabled = enabled,
        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) { Text(label) }
    if (show) {
        AlertDialog(
            onDismissRequest = { show = false },
            title = { Text("$label？") },
            text = { Text(warning) },
            confirmButton = {
                TextButton(onClick = { show = false; onConfirm() }, enabled = enabled) {
                    Text(label, color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = { TextButton(onClick = { show = false }) { Text("取消") } }
        )
    }
}
