package app.plumo

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.composables.icons.lucide.*

// Default palette is also available while the shared core is loading.
@Composable internal fun PlumoTheme(dark: Boolean, theme: PaperTheme?, content: @Composable () -> Unit) {
    val paper = theme?.paper ?: if (dark) Color(0xff18181b) else Color.White
    val ink = theme?.ink ?: if (dark) Color(0xfff4f4f5) else Color(0xff18181b)
    val muted = theme?.muted ?: if (dark) Color(0xffa1a1aa) else Color(0xff71717a)
    val edge = theme?.edge ?: if (dark) Color(0xff27272a) else Color(0xffe4e4e7)
    val sidebar = theme?.sidebar ?: if (dark) Color(0xff121215) else Color(0xfffafafa)
    val subtle = ink.copy(alpha = if (dark) .07f else .045f).compositeOver(paper)
    val blue = theme?.accent ?: if (dark) Color(0xff60a5fa) else Color(0xff2563eb)
    val selected = blue.copy(alpha = if (dark) .18f else .08f).compositeOver(paper)
    val palette = (if (dark) darkColorScheme() else lightColorScheme()).copy(
        primary = blue, onPrimary = if (blue.luminance() > .18f) Color.Black else Color.White,
        primaryContainer = selected, onPrimaryContainer = blue,
        secondary = ink, onSecondary = paper, secondaryContainer = subtle, onSecondaryContainer = ink,
        background = paper, onBackground = ink, surface = paper, onSurface = ink,
        surfaceVariant = subtle, onSurfaceVariant = muted, surfaceTint = Color.Transparent,
        surfaceContainerLowest = sidebar, surfaceContainerLow = sidebar, surfaceContainer = paper,
        surfaceContainerHigh = paper, surfaceContainerHighest = subtle,
        outline = muted, outlineVariant = edge, inverseSurface = ink, inverseOnSurface = paper, inversePrimary = blue
    )
    fun style(size: Int, height: Int, weight: FontWeight = FontWeight.Normal) =
        TextStyle(fontSize = size.sp, lineHeight = height.sp, fontWeight = weight, letterSpacing = 0.sp)
    val type = Typography(
        headlineSmall = style(19, 26, FontWeight.SemiBold), titleLarge = style(20, 28, FontWeight.SemiBold),
        titleMedium = style(16, 23, FontWeight.SemiBold), titleSmall = style(14, 20, FontWeight.Medium),
        bodyLarge = style(15, 23), bodyMedium = style(14, 21), bodySmall = style(12, 18),
        labelLarge = style(14, 20, FontWeight.Medium), labelMedium = style(13, 19), labelSmall = style(12, 17)
    )
    val shapes = Shapes(RoundedCornerShape(4.dp), RoundedCornerShape(6.dp), RoundedCornerShape(8.dp),
        RoundedCornerShape(8.dp), RoundedCornerShape(8.dp))
    MaterialTheme(colorScheme = palette, typography = type, shapes = shapes) {
        Surface(Modifier.fillMaxSize(), content = content)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun Ghost(
    icon: ImageVector, label: String, enabled: Boolean = true, active: Boolean = false, click: () -> Unit
) {
    val colors = MaterialTheme.colorScheme
    TooltipBox(positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(label) } }, state = rememberTooltipState()) {
        Box(Modifier.size(46.dp).clip(MaterialTheme.shapes.small).clickable(enabled = enabled, role = Role.Button, onClick = click),
            contentAlignment = Alignment.Center) {
            Icon(icon, label, Modifier.size(20.dp), tint = when {
                !enabled -> colors.onSurfaceVariant.copy(alpha = .42f)
                active -> colors.primary
                else -> colors.onSurface
            })
        }
    }
}

@Composable internal fun PageHeader(label: String, enabled: Boolean = true, back: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 3.dp), verticalAlignment = Alignment.CenterVertically) {
        Ghost(Lucide.ChevronLeft, "返回", enabled, click = back)
        Text(label, style = MaterialTheme.typography.titleMedium)
    }
    HorizontalDivider(thickness = .5.dp)
}

@Composable internal fun Field(
    value: String, onChange: (String) -> Unit, hint: String, modifier: Modifier = Modifier,
    search: Boolean = false, enabled: Boolean = true, keyboard: KeyboardType = KeyboardType.Text,
    transformation: VisualTransformation = VisualTransformation.None
) {
    var focused by remember { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    val shape = MaterialTheme.shapes.medium
    BasicTextField(value, onChange, modifier.onFocusChanged { focused = it.isFocused }, enabled = enabled,
        singleLine = true, cursorBrush = SolidColor(colors.primary), visualTransformation = transformation,
        keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = keyboard, autoCorrectEnabled = false),
        textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface), decorationBox = { input ->
            Row(Modifier.background(colors.surface, shape).border(1.dp, if (focused) colors.primary else colors.outlineVariant, shape)
                .heightIn(min = 42.dp).padding(start = 12.dp, end = if (search) 0.dp else 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                if (search) {
                    Icon(Lucide.Search, null, Modifier.size(17.dp), tint = colors.onSurfaceVariant)
                    Spacer(Modifier.width(9.dp))
                }
                Box(Modifier.weight(1f).padding(vertical = 9.dp)) {
                    if (value.isEmpty()) Text(hint, color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                    input()
                }
                if (search && value.isNotEmpty()) Box(Modifier.size(40.dp).clickable { onChange("") }, contentAlignment = Alignment.Center) {
                    Icon(Lucide.X, "清空", Modifier.size(16.dp), tint = colors.onSurfaceVariant)
                }
            }
        })
}

@Composable internal fun CommandButton(label: String, icon: ImageVector, enabled: Boolean = true,
    secondary: Boolean = false, modifier: Modifier = Modifier, action: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val shape = MaterialTheme.shapes.small
    Surface(onClick = action, enabled = enabled, modifier = modifier.heightIn(min = 42.dp), shape = shape,
        color = when { !enabled -> colors.surfaceVariant; secondary -> colors.surface; else -> colors.primary },
        contentColor = when { !enabled -> colors.onSurfaceVariant; secondary -> colors.onSurface; else -> colors.onPrimary },
        border = if (secondary) BorderStroke(1.dp, colors.outlineVariant) else null) {
        Row(Modifier.padding(horizontal = 14.dp, vertical = 10.dp), horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically) {
            Icon(icon, null, Modifier.size(17.dp))
            Text(label, style = MaterialTheme.typography.labelLarge)
        }
    }
}

@Composable internal fun ActionMenu(icon: ImageVector, label: String, enabled: Boolean = true,
    content: @Composable (() -> Unit) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    val c = MaterialTheme.colorScheme
    Box {
        Ghost(icon, label, enabled, expanded) { expanded = true }
        DropdownMenu(expanded, { expanded = false }, modifier = Modifier.widthIn(min = 172.dp),
            shape = MaterialTheme.shapes.medium, containerColor = c.surface, shadowElevation = 5.dp,
            border = BorderStroke(1.dp, c.outlineVariant)) { content { expanded = false } }
    }
}

@Composable internal fun MenuLine(label: String, icon: ImageVector?, destructive: Boolean = false, action: () -> Unit) {
    val c = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = action).heightIn(min = 44.dp)
        .padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        if (icon == null) Spacer(Modifier.width(17.dp))
        else Icon(icon, null, Modifier.size(17.dp), if (destructive) c.error else c.onSurfaceVariant)
        Text(label, Modifier.padding(start = 12.dp), color = if (destructive) c.error else c.onSurface,
            style = MaterialTheme.typography.bodyMedium)
    }
}
