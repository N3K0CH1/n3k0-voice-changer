// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Shader
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.Settings
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.abs

/**
 * Lightweight native Android Canvas Floating Mini-Orb (`< 2 MB` RAM, 0 GPU) that floats
 * cleanly on the screen edge over Discord/Games and expands into a compact preset/control pill
 * oriented away from the screen edge so it never clips off-screen.
 */
class FloatingOrbService : Service() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private var wm: WindowManager? = null
    private var rootView: LinearLayout? = null
    private var params: WindowManager.LayoutParams? = null
    private var expanded: Boolean = false
    private var snappedRight: Boolean = false
    private var orbView: OrbDotView? = null
    private var menuContainer: HorizontalScrollView? = null
    private var menuLayout: LinearLayout? = null
    private var powerBtn: TextView? = null
    private var bypassBtn: TextView? = null
    private var muteBtn: TextView? = null
    private var dotSizePx: Int = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (!Settings.canDrawOverlays(this)) {
            stopSelf()
            return START_NOT_STICKY
        }
        return START_NOT_STICKY
    }

    override fun onCreate() {
        super.onCreate()
        activeInstance = this
        if (!Settings.canDrawOverlays(this)) {
            stopSelf()
            return
        }
        wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
        attachOverlay()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val container = rootView ?: return
        val lp = params ?: return
        clampAndSnap(lp)
        runCatching { wm?.updateViewLayout(container, lp) }
    }

    override fun onDestroy() {
        if (activeInstance === this) activeInstance = null
        mainHandler.removeCallbacksAndMessages(null)
        rootView?.let { v -> runCatching { wm?.removeView(v) } }
        rootView = null
        orbView = null
        menuLayout = null
        params = null
        wm = null
        com.n3k0.voicechanger.adb.AdbBridgeManager.probeAndEmitState()
        super.onDestroy()
    }

    private fun attachOverlay() {
        val density = resources.displayMetrics.density
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        dotSizePx = (52 * density).toInt()
        val orb = OrbDotView(this).apply {
            layoutParams = LinearLayout.LayoutParams(dotSizePx, dotSizePx)
        }
        orbView = orb

        val menu = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding((6 * density).toInt(), (5 * density).toInt(), (6 * density).toInt(), (5 * density).toInt())
        }
        menuLayout = menu

        val menuScroll = HorizontalScrollView(this).apply {
            visibility = View.GONE
            isHorizontalScrollBarEnabled = false
            overScrollMode = View.OVER_SCROLL_NEVER
            background = GradientDrawable().apply {
                cornerRadius = 18 * density
                setColor(0xEE10131C.toInt())
                setStroke((1.5f * density).toInt(), 0x66A855F7)
            }
            addView(menu)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply {
                marginStart = (6 * density).toInt()
                marginEnd = (6 * density).toInt()
            }
        }
        menuContainer = menuScroll

        val actions = listOf(
            "Light" to "preset:Light",
            "Med" to "preset:Medium",
            "Strong" to "preset:Strong",
            "A/B" to "toggle_bypass",
            "Mute" to "toggle_mute",
            "Go Live" to "toggle_live"
        )
        for ((label, action) in actions) {
            val btn = TextView(this).apply {
                text = label
                setTextSize(TypedValue.COMPLEX_UNIT_DIP, 11.5f)
                maxLines = 1
                gravity = Gravity.CENTER
                minHeight = (40 * density).toInt()
                setTextColor(Color.WHITE)
                setPadding((8 * density).toInt(), (8 * density).toInt(), (8 * density).toInt(), (8 * density).toInt())
                setOnClickListener {
                    N3k0PlatformBridge.performHaptic(0)
                    val needsActivity = !N3k0PlatformBridge.isNativeReady() ||
                        (action == "toggle_live" &&
                            !N3k0PlatformBridge.lastLiveState &&
                            android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S)
                    if (needsActivity) {
                        // Queue strictly for N3k0MainActivity.onResume()/onRustReady() so Android 12-16
                        // sees a foreground Activity before starting any Foreground Service.
                        N3k0PlatformBridge.queueExternalActionForResume(action)
                        runCatching {
                            val launch = Intent(this@FloatingOrbService, N3k0MainActivity::class.java)
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                            startActivity(launch)
                        }
                    } else {
                        N3k0PlatformBridge.emitExternalAction(action)
                    }
                    toggleMenu(false)
                }
            }
            when (action) {
                "toggle_bypass" -> bypassBtn = btn
                "toggle_mute" -> muteBtn = btn
                "toggle_live" -> powerBtn = btn
            }
            menu.addView(btn)
        }
        syncMenuTints(
            N3k0PlatformBridge.lastLiveState,
            N3k0PlatformBridge.lastBypassedState,
            N3k0PlatformBridge.lastMutedState
        )

        container.layoutDirection = View.LAYOUT_DIRECTION_LTR
        container.addView(orb)
        container.addView(menuScroll)

        val lp = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT
        ).apply {
            gravity = Gravity.TOP or Gravity.LEFT
            x = (12 * density).toInt()
            y = (220 * density).toInt()
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.P) {
                layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        params = lp

        var startX = 0
        var startY = 0
        var touchX = 0f
        var touchY = 0f
        var moved = false
        var longPressed = false
        val longPressRunnable = Runnable {
            longPressed = true
            N3k0PlatformBridge.performHaptic(1)
            runCatching {
                val launch = Intent(this@FloatingOrbService, N3k0MainActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                startActivity(launch)
            }
        }

        orb.setOnTouchListener { _, ev ->
            when (ev.action) {
                MotionEvent.ACTION_DOWN -> {
                    startX = lp.x
                    startY = lp.y
                    touchX = ev.rawX
                    touchY = ev.rawY
                    moved = false
                    longPressed = false
                    mainHandler.removeCallbacks(longPressRunnable)
                    mainHandler.postDelayed(longPressRunnable, 480L)
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    if (longPressed) return@setOnTouchListener true
                    val dx = (ev.rawX - touchX).toInt()
                    val dy = (ev.rawY - touchY).toInt()
                    if (!moved && (abs(dx) > 10 || abs(dy) > 10)) {
                        moved = true
                        mainHandler.removeCallbacks(longPressRunnable)
                        if (expanded) toggleMenu(false)
                    }
                    val (screenW, screenH) = displayBounds()
                    val (topInset, botInset) = safeVerticalInsets()
                    val (leftInset, rightInset) = safeHorizontalInsets()
                    val minX = if (snappedRight) rightInset else leftInset
                    val maxX = (screenW - dotSizePx - if (snappedRight) leftInset else rightInset).coerceAtLeast(minX)
                    lp.x = if (snappedRight) {
                        (startX - dx).coerceIn(minX, maxX)
                    } else {
                        (startX + dx).coerceIn(minX, maxX)
                    }
                    lp.y = (startY + dy).coerceIn(topInset, (screenH - dotSizePx - botInset).coerceAtLeast(topInset))
                    runCatching { wm?.updateViewLayout(container, lp) }
                    true
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    mainHandler.removeCallbacks(longPressRunnable)
                    if (ev.action == MotionEvent.ACTION_UP && !moved && !longPressed) {
                        toggleMenu(!expanded)
                    } else if (!longPressed) {
                        val (screenW, _) = displayBounds()
                        val leftX = if (snappedRight) (screenW - dotSizePx - lp.x) else lp.x
                        snappedRight = (leftX + dotSizePx / 2 >= screenW / 2)
                        clampAndSnap(lp)
                        runCatching { wm?.updateViewLayout(container, lp) }
                    }
                    true
                }
                else -> false
            }
        }

        rootView = container
        clampAndSnap(lp)
        val added = runCatching {
            wm?.addView(container, lp)
            true
        }.getOrDefault(false)
        if (!added) {
            rootView = null
            stopSelf()
        } else {
            com.n3k0.voicechanger.adb.AdbBridgeManager.probeAndEmitState()
        }
    }

    private fun displayBounds(): Pair<Int, Int> {
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            val bounds = wm?.currentWindowMetrics?.bounds
            if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                return bounds.width() to bounds.height()
            }
        }
        val dm = resources.displayMetrics
        return dm.widthPixels to dm.heightPixels
    }

    private fun safeVerticalInsets(): Pair<Int, Int> {
        val density = resources.displayMetrics.density
        val basePad = (24 * density).toInt()
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            val metrics = wm?.currentWindowMetrics
            val insets = metrics?.windowInsets?.getInsetsIgnoringVisibility(
                android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout()
            )
            if (insets != null) {
                return maxOf(basePad, insets.top + (8 * density).toInt()) to
                    maxOf(basePad, insets.bottom + (8 * density).toInt())
            }
        }
        return basePad to basePad
    }

    private fun safeHorizontalInsets(): Pair<Int, Int> {
        val density = resources.displayMetrics.density
        val basePad = (12 * density).toInt()
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            val metrics = wm?.currentWindowMetrics
            val insets = metrics?.windowInsets?.getInsetsIgnoringVisibility(
                android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout()
            )
            if (insets != null) {
                return maxOf(basePad, insets.left + (6 * density).toInt()) to
                    maxOf(basePad, insets.right + (6 * density).toInt())
            }
        }
        return basePad to basePad
    }

    private fun clampAndSnap(lp: WindowManager.LayoutParams) {
        val density = resources.displayMetrics.density
        val (screenW, screenH) = displayBounds()
        val (topInset, botInset) = safeVerticalInsets()
        val (leftInset, rightInset) = safeHorizontalInsets()
        lp.y = lp.y.coerceIn(topInset, (screenH - dotSizePx - botInset).coerceAtLeast(topInset))

        if (snappedRight) {
            lp.gravity = Gravity.TOP or Gravity.RIGHT
            lp.x = rightInset
        } else {
            lp.gravity = Gravity.TOP or Gravity.LEFT
            lp.x = leftInset
        }
        // Clamp expanded menu width strictly within safe horizontal viewport (prevents 360dp / font-scale overflow)
        menuContainer?.let { mc ->
            val maxMenuW = (screenW - dotSizePx - leftInset - rightInset - (16 * density).toInt())
                .coerceAtLeast((120 * density).toInt())
            menuLayout?.measure(
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED)
            )
            val wantW = menuLayout?.measuredWidth ?: 0
            val mlp = mc.layoutParams
            mlp.width = if (wantW > maxMenuW) maxMenuW else LinearLayout.LayoutParams.WRAP_CONTENT
            mc.layoutParams = mlp
        }
        applyMenuOrdering()
    }

    private fun applyMenuOrdering() {
        val container = rootView ?: return
        val orb = orbView ?: return
        val menu = menuContainer ?: return
        val wantFirst: View = if (snappedRight) menu else orb
        if (container.childCount == 2 && container.getChildAt(0) === wantFirst) {
            return
        }
        container.removeAllViews()
        if (snappedRight) {
            // Expand menu to the LEFT of the orb when anchored on the right edge
            container.addView(menu)
            container.addView(orb)
        } else {
            container.addView(orb)
            container.addView(menu)
        }
    }

    private fun toggleMenu(show: Boolean) {
        expanded = show
        params?.let { clampAndSnap(it) } ?: applyMenuOrdering()
        menuContainer?.visibility = if (show) View.VISIBLE else View.GONE
        rootView?.let { v -> params?.let { lp -> runCatching { wm?.updateViewLayout(v, lp) } } }
    }

    private fun syncMenuTints(live: Boolean, bypassed: Boolean, muted: Boolean) {
        powerBtn?.apply {
            text = if (live) "Stop" else "Go Live"
            setTextColor(if (live) 0xFFFCA5A5.toInt() else 0xFF6EE7B7.toInt())
        }
        bypassBtn?.setTextColor(if (bypassed) 0xFFFBBF24.toInt() else Color.WHITE)
        muteBtn?.setTextColor(if (muted) 0xFFF43F5E.toInt() else Color.WHITE)
    }

    private fun redraw(live: Boolean, bypassed: Boolean, muted: Boolean) {
        mainHandler.post {
            orbView?.updateStatus(live, bypassed, muted)
            syncMenuTints(live, bypassed, muted)
            if (expanded) {
                params?.let { lp ->
                    clampAndSnap(lp)
                    rootView?.let { v -> runCatching { wm?.updateViewLayout(v, lp) } }
                }
            }
        }
    }

    private class OrbDotView(ctx: Context) : View(ctx) {
        private var live = N3k0PlatformBridge.lastLiveState
        private var bypassed = N3k0PlatformBridge.lastBypassedState
        private var muted = N3k0PlatformBridge.lastMutedState

        private var cachedW = -1
        private var cachedH = -1
        private var cachedStateKey = -1
        private var cachedRingCol = 0xFF8B5CF6.toInt()
        private var cachedGlyph = "N3K0"

        private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 3f * resources.displayMetrics.density
        }
        private val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.WHITE
            textAlign = Paint.Align.CENTER
            textSize = 11f * resources.displayMetrics.density
            isFakeBoldText = true
        }

        fun updateStatus(live: Boolean, bypassed: Boolean, muted: Boolean) {
            this.live = live
            this.bypassed = bypassed
            this.muted = muted
            invalidate()
        }

        private fun ensureShader() {
            val summary = N3k0PlatformBridge.lastSummary
            val isMasc = summary.contains("Masculine", ignoreCase = true)
            val isPersona = summary.contains("Persona", ignoreCase = true)
            val stateKey = when {
                !live -> if (isMasc) -1 else 0
                muted -> 3
                bypassed -> 2
                isPersona -> 5
                isMasc -> 4
                else -> 1
            }
            if (width == cachedW && height == cachedH && stateKey == cachedStateKey && fillPaint.shader != null) {
                return
            }
            cachedW = width
            cachedH = height
            cachedStateKey = stateKey
            val c0: Int
            val c1: Int
            when (stateKey) {
                3 -> {
                    c0 = 0xFF3F1D2B.toInt(); c1 = 0xFF7F1D1D.toInt()
                    cachedRingCol = 0xFFF43F5E.toInt(); cachedGlyph = "MUTE"
                }
                2 -> {
                    c0 = 0xFF3B280D.toInt(); c1 = 0xFF78350F.toInt()
                    cachedRingCol = 0xFFF59E0B.toInt(); cachedGlyph = "A/B"
                }
                5 -> {
                    c0 = 0xFF6366F1.toInt(); c1 = 0xFFD946EF.toInt()
                    cachedRingCol = 0xFF34D399.toInt(); cachedGlyph = "LIVE"
                }
                4 -> {
                    c0 = 0xFF0EA5E9.toInt(); c1 = 0xFF2563EB.toInt()
                    cachedRingCol = 0xFF34D399.toInt(); cachedGlyph = "LIVE"
                }
                1 -> {
                    c0 = 0xFF7C3AED.toInt(); c1 = 0xFFEC4899.toInt()
                    cachedRingCol = 0xFF34D399.toInt(); cachedGlyph = "LIVE"
                }
                else -> {
                    c0 = 0xFF181C2A.toInt(); c1 = 0xFF282E42.toInt()
                    cachedRingCol = if (isMasc) 0xFF38BDF8.toInt() else 0xFF8B5CF6.toInt()
                    cachedGlyph = "N3K0"
                }
            }
            fillPaint.shader = LinearGradient(
                0f, 0f, width.toFloat(), height.toFloat(),
                c0, c1, Shader.TileMode.CLAMP
            )
            ringPaint.color = cachedRingCol
        }

        override fun onDraw(canvas: Canvas) {
            ensureShader()
            val cx = width / 2f
            val cy = height / 2f
            val r = (minOf(width, height) / 2f) - ringPaint.strokeWidth

            canvas.drawCircle(cx, cy, r, fillPaint)
            canvas.drawCircle(cx, cy, r, ringPaint)

            val fm = textPaint.fontMetrics
            canvas.drawText(cachedGlyph, cx, cy - (fm.ascent + fm.descent) / 2f, textPaint)
        }
    }

    companion object {
        @Volatile
        private var activeInstance: FloatingOrbService? = null

        fun isRunning(): Boolean = activeInstance != null

        fun start(ctx: Context) {
            runCatching { ctx.startService(Intent(ctx, FloatingOrbService::class.java)) }
        }

        fun stop(ctx: Context) {
            runCatching { ctx.stopService(Intent(ctx, FloatingOrbService::class.java)) }
        }

        fun syncState(live: Boolean, bypassed: Boolean, muted: Boolean) {
            activeInstance?.redraw(live, bypassed, muted)
        }
    }
}
