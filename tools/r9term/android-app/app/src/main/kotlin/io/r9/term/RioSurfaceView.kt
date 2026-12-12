package io.r9.term

import android.content.Context
import android.os.SystemClock
import android.text.InputType
import android.util.AttributeSet
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

/**
 * The `SurfaceView` that owns the `ANativeWindow` and forwards raw pointer,
 * wheel, stylus, and key events to the Rust chord machine.
 */
class RioSurfaceView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
) : SurfaceView(context, attrs), SurfaceHolder.Callback2 {

    private var sessionId: Int = 0

    init {
        holder.addCallback(this)
        isFocusable = true
        isFocusableInTouchMode = true
        keepScreenOn = true
    }

    fun attachSession(id: Int) {
        sessionId = id
        if (id > 0 && holder.surface.isValid) {
            notifyCreated(holder)
        }
        focusTerminal()
    }

    fun detachSession() {
        if (sessionId > 0) {
            NativeBridge.nativeOnSurfaceDestroyed(sessionId)
        }
        sessionId = 0
    }

    fun viewportCenter(): Pair<Int, Int> =
        (width.coerceAtLeast(1) / 2) to (height.coerceAtLeast(1) / 2)

    fun focusTerminalForIme() {
        focusTerminal()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        notifyCreated(holder)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (sessionId <= 0 || !holder.surface.isValid) return
        NativeBridge.nativeOnSurfaceChanged(
            sessionId,
            holder.surface,
            width,
            height,
            resources.displayMetrics.densityDpi,
        )
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        if (sessionId > 0) {
            NativeBridge.nativeOnSurfaceDestroyed(sessionId)
        }
    }

    override fun surfaceRedrawNeeded(holder: SurfaceHolder) {
        surfaceChanged(holder, 0, width, height)
    }

    override fun surfaceRedrawNeededAsync(holder: SurfaceHolder, drawingFinished: Runnable) {
        try {
            surfaceRedrawNeeded(holder)
        } finally {
            drawingFinished.run()
        }
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (sessionId <= 0) return false
        val action = when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> NativeBridge.ACTION_DOWN
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> NativeBridge.ACTION_UP
            MotionEvent.ACTION_MOVE -> NativeBridge.ACTION_MOVE
            MotionEvent.ACTION_CANCEL -> NativeBridge.ACTION_CANCEL
            MotionEvent.ACTION_HOVER_MOVE -> NativeBridge.ACTION_HOVER
            else -> return super.onTouchEvent(event)
        }
        val index = event.actionIndex.coerceIn(0, event.pointerCount - 1)
        val tool = toolOf(event.getToolType(index))
        val x = event.getX(index).toInt()
        val y = event.getY(index).toInt()
        val buttons = if (tool == NativeBridge.TOOL_MOUSE || tool == NativeBridge.TOOL_STYLUS) {
            plan9Buttons(event.buttonState)
        } else {
            0
        }
        NativeBridge.nativeSendMouseMotion(
            sessionId,
            tool,
            action,
            x,
            y,
            buttons,
            0,
            event.pointerCount,
            SystemClock.uptimeMillis(),
        )
        if (action == NativeBridge.ACTION_DOWN) {
            performClick()
            focusTerminal()
        }
        return true
    }

    override fun performClick(): Boolean {
        super.performClick()
        return true
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (sessionId <= 0) return super.onGenericMotionEvent(event)
        if (event.actionMasked == MotionEvent.ACTION_HOVER_MOVE ||
            event.actionMasked == MotionEvent.ACTION_SCROLL
        ) {
            val x = event.x.toInt()
            val y = event.y.toInt()
            val now = SystemClock.uptimeMillis()
            NativeBridge.nativeSendMouseMotion(
                sessionId,
                NativeBridge.TOOL_MOUSE,
                NativeBridge.ACTION_HOVER,
                x,
                y,
                plan9Buttons(event.buttonState),
                0,
                1,
                now,
            )
            val vertical = event.getAxisValue(MotionEvent.AXIS_VSCROLL)
            val horizontal = event.getAxisValue(MotionEvent.AXIS_HSCROLL)
            val ticks = when {
                vertical > 0.1f || horizontal < -0.1f -> -1
                vertical < -0.1f || horizontal > 0.1f -> 1
                else -> 0
            }
            if (ticks != 0) {
                NativeBridge.nativeSendScroll(sessionId, x, y, ticks, now)
            }
            return true
        }
        return super.onGenericMotionEvent(event)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (sessionId <= 0 || event.repeatCount > 0) return false
        val rune = runeFor(keyCode, event)
        if (rune == 0) return super.onKeyDown(keyCode, event)
        return NativeBridge.nativeSendKeyRune(sessionId, rune)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (sessionId <= 0) return false
        return super.onKeyUp(keyCode, event)
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return object : BaseInputConnection(this, false) {
            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                text?.toString()?.codePoints()?.forEach { rune ->
                    if (rune != 0) NativeBridge.nativeSendKeyRune(sessionId, rune)
                }
                return true
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                repeat(beforeLength.coerceIn(0, 32)) {
                    NativeBridge.nativeSendKeyRune(sessionId, 0x7F)
                }
                return true
            }

            override fun sendKeyEvent(event: KeyEvent): Boolean {
                return if (event.action == KeyEvent.ACTION_DOWN) {
                    onKeyDown(event.keyCode, event)
                } else {
                    true
                }
            }
        }
    }

    private fun notifyCreated(holder: SurfaceHolder) {
        if (sessionId <= 0 || !holder.surface.isValid) return
        NativeBridge.nativeOnSurfaceCreated(
            sessionId,
            holder.surface,
            width.coerceAtLeast(1),
            height.coerceAtLeast(1),
            resources.displayMetrics.densityDpi,
        )
    }

    private fun focusTerminal() {
        requestFocusFromTouch()
    }
    private fun toolOf(toolType: Int): Int = when (toolType) {
        MotionEvent.TOOL_TYPE_STYLUS -> NativeBridge.TOOL_STYLUS
        MotionEvent.TOOL_TYPE_MOUSE -> NativeBridge.TOOL_MOUSE
        else -> NativeBridge.TOOL_FINGER
    }

    private fun plan9Buttons(buttonState: Int): Int {
        var buttons = 0
        if (buttonState and MotionEvent.BUTTON_PRIMARY != 0) buttons = buttons or NativeBridge.P9_BTN_1
        if (buttonState and MotionEvent.BUTTON_TERTIARY != 0) buttons = buttons or NativeBridge.P9_BTN_2
        if (buttonState and MotionEvent.BUTTON_SECONDARY != 0) buttons = buttons or NativeBridge.P9_BTN_3
        return buttons
    }

    private fun runeFor(keyCode: Int, event: KeyEvent): Int = when (keyCode) {
        KeyEvent.KEYCODE_ESCAPE -> 0x1B
        KeyEvent.KEYCODE_TAB -> 0x09
        KeyEvent.KEYCODE_DEL -> 0x7F
        KeyEvent.KEYCODE_FORWARD_DEL -> 0x7F
        KeyEvent.KEYCODE_ENTER -> 0x0A
        KeyEvent.KEYCODE_DPAD_UP -> NativeBridge.PLAN9_KUP
        KeyEvent.KEYCODE_DPAD_DOWN -> NativeBridge.PLAN9_KDOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> NativeBridge.PLAN9_KLEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> NativeBridge.PLAN9_KRIGHT
        KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT -> 0
        else -> event.unicodeChar
    }
}
