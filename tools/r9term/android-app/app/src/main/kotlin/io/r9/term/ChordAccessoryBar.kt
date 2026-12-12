package io.r9.term

import android.view.HapticFeedbackConstants
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private val RioBarBg = Color(0xFFEAF6F6)
private val RioTealBorder = Color(0xFF55AAAA)
private val AcmeArmedFill = Color(0xFF9EEEEE)
private val AcmeLockFill = Color(0xFFFFEA9F)

/**
 * The Plan 9 three-button touch strip.  `[B2]` while `[B1]` is held emits
 * `1+2` (Cut/Snarf); `[B3]` emits `1+3` (Paste); standalone taps arm
 * Exec/Plumb or, on a double tap, lock them.
 */
@Composable
fun ChordAccessoryBar(
    b1Latched: Boolean,
    b2Mode: Int,
    b3Mode: Int,
    onToggleB1Latch: () -> Unit,
    onTapB2: () -> Unit,
    onTapB3: () -> Unit,
    onSendRune: (Int) -> Unit,
    onSyncSnarf: () -> Unit,
    onScroll: (Int) -> Unit,
    onPickSaf: () -> Unit,
) {
    val view = LocalView.current
    fun tick(action: () -> Unit) {
        view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
        action()
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(RioBarBg)
            .border(width = 1.dp, color = RioTealBorder)
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        ChordPill(
            label = if (b1Latched) "B1*Hold" else "B1:Hold",
            mode = if (b1Latched) 2 else 0,
            onClick = { tick(onToggleB1Latch) },
        )
        ChordPill(
            label = when (b2Mode) {
                2 -> "B2*Exec"
                1 -> "B2.Exec"
                else -> "B2:Exec/Cut"
            },
            mode = b2Mode,
            onClick = { tick(onTapB2) },
        )
        ChordPill(
            label = when (b3Mode) {
                2 -> "B3*Look"
                1 -> "B3.Look"
                else -> "B3:Look/Paste"
            },
            mode = b3Mode,
            onClick = { tick(onTapB3) },
        )

        KeyPill("Esc") { tick { onSendRune(0x1B) } }
        KeyPill("Tab") { tick { onSendRune(0x09) } }
        KeyPill("Del") { tick { onSendRune(0x7F) } }
        KeyPill("<-") { tick { onSendRune(NativeBridge.PLAN9_KLEFT) } }
        KeyPill("^") { tick { onSendRune(NativeBridge.PLAN9_KUP) } }
        KeyPill("v") { tick { onSendRune(NativeBridge.PLAN9_KDOWN) } }
        KeyPill("->") { tick { onSendRune(NativeBridge.PLAN9_KRIGHT) } }
        KeyPill("Snarf") { tick(onSyncSnarf) }
        KeyPill("Scroll+") { tick { onScroll(1) } }
        KeyPill("Scroll-") { tick { onScroll(-1) } }
        KeyPill("SAF") { tick(onPickSaf) }
    }
}

@Composable
private fun ChordPill(label: String, mode: Int, onClick: () -> Unit) {
    val background = when (mode) {
        2 -> AcmeLockFill
        1, 3 -> AcmeArmedFill
        else -> Color.White
    }
    Box(
        modifier = Modifier
            .background(background, RoundedCornerShape(4.dp))
            .border(1.5.dp, RioTealBorder, RoundedCornerShape(4.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Bold,
            fontSize = 12.sp,
            color = Color.Black,
        )
    }
}

@Composable
private fun KeyPill(label: String, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .background(Color.White, RoundedCornerShape(4.dp))
            .border(1.dp, Color(0xFF88AAAA), RoundedCornerShape(4.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            fontFamily = FontFamily.Monospace,
            fontSize = 12.sp,
            color = Color.Black,
        )
    }
}
