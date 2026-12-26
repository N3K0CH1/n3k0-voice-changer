# N3K0 Voice Changer — Visual & UX Revamp Masterplan: "VOCAL PRISM — Optical Kinetic Studio"
### Precision acoustic instrument craft meets living human voice energy

> [!IMPORTANT]
> **Plan only — nothing is implemented yet.** Grounded in [AetherDL v3's Optical Kinetic philosophy](https://github.com/N3K0CH1/AetherDL) and refined directly against AetherDL's shipped `v3.0.1` 60fps OpenGL dGPU showcase renders (`01`–`14` + 19s reel) and N3K0 Voice Changer's installed `Rust` + `Slint 1.19` (`backend-winit`, `renderer-femtovg`, `renderer-software`, `accessibility`) + `tiny-skia` + C11 lock-free seqlock architecture (`v4.3.0` baseline). Every workflow — **Live Stage**, **Voice Studio**, **Persona / Neural (RVC v2)**, **Voice Coach**, **Test & Audition Lab**, **System**, **Calibration**, **Compact Mode**, **Simple Mode**, and **Mini-HUD** — is accounted for.

---

## 0. The North Star

**Your voice is physical energy moving through a precision optical instrument.**

Most voice changers fall into one of two traps: clunky 2012 utility dashboards full of raw sliders, or loud "gamer-RGB" soundboards drowning in muddy purple glow. **N3K0 v5 (*Vocal Prism — Optical Kinetic Studio*)** takes a third, genuinely unrivaled path — the exact sibling design lineage to **AetherDL v3**, reimagined from first principles for real-time human sound:

- **Apple VisionOS & Leica optical craft** — true GPU frosted glass (`backdrop-blur`) reserved strictly for floating planes, crisp `1px` overhead specular light catches, physical blown-glass refraction, zero muddy gradients.
- **Teenage Engineering & Linear instrument precision** — iconic `Space Grotesk` + `Inter` + `JetBrains Mono` hierarchy, ultra-clean neutral surfaces, spectrum-rimmed 60-tick graduated acoustic rings, radial lock gauges, honest zero-BS pitch/formant/EQ telemetry.
- **Hades / Balatro / Arc tactile "juice"** — real Rust second-order spring physics, GPU squash-and-stretch (`transform-scale`), neon corner-grasping selection calipers, magnetic drag-and-drop, 4-point star comets, and scarce, unforgettable celebration moments.

And here is the secret advantage N3K0 has over any other desktop app: **we don't have to fake living motion.** Every few milliseconds, our lock-free C11 seqlock (`n3k0_host_poll_telemetry`) already streams live human voice physics — **fundamental pitch (`F0`)**, **loudness (`RMS dB`)**, **voiced vs. breath/fricative balance**, **vocal-tract formants (`F1/F2/VTL`)**, **vocal weight (`H1*−H2*`)**, **active DSP stages**, and **Coach target-zone accuracy**.

| Pillar | What the user feels | How it stays tasteful & audio-first |
|---|---|---|
| **OPTICAL & ALIVE** | *"My voice is literally moving light through obsidian and blown glass."* | Raymarched iridescent **Vocal Core**, voice-reactive caustics, `1.5%` editorial film grain, glowing Catmull-Rom pitch ribbon, 3D orbiting DSP satellites tethered by luminous energy filaments. |
| **TACTILE & PHYSICAL** | *"Every preset click, slider drag, and mode toggle has real machined weight."* | Deterministic Rust springs, `transform-scale` micro-overshoot, neon corner-grasping caliper on active presets/voices, magnetic `.onnx`/audio drop portal, smooth liquid mode/theme dissolves. |
| **SCARCE & REWARDING** | *"Practicing my voice actually feels calming, empowering, and addictive."* | **Focus Mode (`F`)** acoustic aquarium, scarce **Champagne Gold** dual-refraction shockwaves on Coach records & streaks, explorable **Vocal Sky** observatory star map, 4-vowel Calibration lock flare. |

**The Golden Taste Rule:** *Serene at rest, kinetic while you speak, unforgettable at vocal milestones.* Never flashing, never distracting during a live Discord/VRChat call, and **`0 FPS` (`<0.2% CPU`, `0% GPU`)** the moment you stop or minimize to tray.

---

## 1. Visual Language: Escaping "Gamer-RGB Voice Changer"

### 1.1 The 3-Layer Optical Lighting Model
Every pixel sits on one of three disciplined depth planes so live acoustic energy pops cleanly against calm, readable structure:

1. **Z0 — Ambient Floor (Living Acoustic Atmosphere):**
   - **Obsidian Studio (Dark — Default):** Deep neutral obsidian (`#08090D` → `#0E1118` — *never* muddy violet-navy) with slow, voice-modulated **optical caustics** and **`1.5%` monochromatic film grain** (eliminates 8-bit gradient banding and gives surfaces an anodized hardware finish).
   - **Porcelain Paper (Light — Replaces Flat Gray *Daylight*):** Warm archival alabaster (`#F6F4EE` → `#EFECE4`) with **sunlight-through-prism caustics & delicate watercolor wash** gently blooming as you speak. Designed natively from first principles — never inverted from dark.
   - **Pure OLED:** True `#000000` canvas for OLED side monitors with crisp hairline card definition.
2. **Z1 — Structural Surfaces (Crisp, Matte, Non-Glowing):**
   - Translucent ceramic/anodized containers (`rgba(255,255,255,0.032)` dark / `rgba(255,255,253,0.88)` porcelain) with **zero per-card `backdrop-blur`** (saving ~80% of FemtoVG GPU blur passes) and zero decorative glow behind body text.
   - **Overhead Directional Lighting:** `1px` top-edge specular catch (`inner-shadow` + center-weighted specular hairline) and vertical top sheen (`rgba(255,255,255,0.04)` → transparent) in dark mode; soft dual-layer directional shadows (`blur: 18px, y: 4px, rgba(20,22,34,0.065)`) in Porcelain Light.
   - **Icon-Badged Card Headers:** Every settings & workspace card opens with a crisp `28×28` tinted rounded-square icon badge (`border-radius: 8px`, matching hairline rim) beside its bold title for effortless visual scanning.
   - Soft squircle geometry (`20px` floating chrome, `14px` cards, `9px` controls, `999px` pills).
3. **Z2 — Luminous Acoustic Energy & True Frosted Glass:**
   - **Only living sound emits light:** the Vocal Core orb, 3D tethered DSP satellites, live Pitch Ribbon, 32-band EQ spectrum, `F1×F2` vowel trail, 3-stop luminous capsule meter tracks (with bright leading tip), active Signal Chain flow, and brief transient optical bursts.
   - **Only floating chrome & overlays use real GPU `backdrop-blur` (`18–22px`):** Frameless Titlebar, Floating `68px` Rail, Slim Acoustic Dock, `Ctrl+K` Spotlight Palette, Monitor/Share Popovers, Floating Tooltips, Modals, Drag-Drop Portal, Toasts, and the Floating Mini-HUD.

### 1.2 Acoustic-Mapped Spectral Palette, Orthogonal WCAG AAA & Scarce Gold
Color encodes **vocal identity, acoustic register, and system state** — never arbitrary decoration:

- **Orthogonal Accessibility — *High Contrast Mode (WCAG AAA)*:**
  - Rather than a single dark-only theme, **High Contrast Mode (WCAG AAA)** is an **orthogonal toggle** working seamlessly on top of BOTH **Obsidian Studio (Dark AAA: `#040507` + crisp white chrome hairlines + deep cobalt CTAs `#0369a1 → #1d4ed8`)** AND **Porcelain Paper (Light AAA: `#FFFFFF` pure paper + `#000000` ink & borders)**. Zero translucency, zero blur, zero glow, `2px` crisp focus rings, Okabe-Ito colorblind-safe chart bands (`>= 7:1` contrast).
- **Default Spectrum — *Auto Vocal Prism* (Smooth Liquid `mode_blend` Crossfade):**
  - **♀ Feminine Voice Mode:** Radiant Violet `#8B5CF6` → Luminous Orchid `#EC4899` → Soft Rose-Pearl `#F472B6` (deepened to `#6D28D9 → #BE185D → #9D174D` on Porcelain Light).
  - **♂ Masculine Voice Mode:** Ice Cyan `#22D3EE` → Deep Cobalt `#3B82F6` → Spectral Indigo `#6366F1` (deepened to `#0369A1 → #1D4ED8 → #4338CA` on Porcelain Light).
  - Switching `♀ ↔ ♂` dissolves the entire atmosphere, Vocal Core, bezel gradient, pitch ribbon, and active controls smoothly over `~320ms` via Rust spring `mode_blend` instead of snapping harshly!
- **Optional Curated Energy Spectra** (rendered as color-dot pills in System → Appearance, propagating globally across CTAs, active rail, Core, bezel, waveform, sliders, and watercolor wash):
  - **Auto Vocal** *(default Fem ↔ Masc)* · **Prism** *(AetherDL signature `#22D3EE → #6366F1 → #E879F9`)* · **Aurora** *(Emerald → Cyan → Indigo)* · **Ember** *(Coral → Magenta → Amber-Orange)* · **Mint** *(Teal → Sky → Emerald)* · **Mono** *(Machined Silver/Slate)* · **Custom HSV** *(retaining our interactive HSV Accent Picker)*.
- **Full-Chrome Fault Mood Wash (`err-tint`):**
  - When a critical audio fault occurs (mic unplugged, feedback loop blocked, severe continuous clipping, or missing VB-Cable on live start), every surface, chrome border, hero horizon, pitch ribbon, and rail mini-orb smoothly picks up a **restrained crimson-rose mood wash (`err-tint`)** while the Vocal Core shifts red and darts hectically inside its bezel — dissolving peacefully back to your spectrum the instant audio recovers!
- **Scarce Reward Accent — Champagne Gold (`#F5B942` → `#FFF0B3` dark · `#B47B09` → `#FDE68A` light):**
  - **Sacred & strictly reserved** for: (1) **Voice Coach Personal Best** records, (2) **10s+ Continuous In-Zone Target Streaks** during practice, and (3) **4/4 Vowel Lock Completion** in Calibration. Never diluted into ordinary chrome.
- **Semantic State & Colorblind-Safe Module Coding (Hues + Distinct Shapes):**
  - Live / In-Zone / AEC: Emerald `#34D399` (`●`) · Bypass / Reconnect / Warning: Amber `#F59E0B` (`▲`) · Clip / Mute / Fault: Coral Rose `#FB7185` (`■`) · GTCRN Denoiser: Cyan `#22D3EE` (`◆`) · HNM-PSOLA / Cepstral: Violet `#A78BFA` (`⬟`) · FlashSR Polish: Orchid `#F472B6` (`✦`) · Persona RVC v2: Vivid Iris `#C084FC` (`◉`).

### 1.3 Bundled Precision Typography (SIL OFL 1.1 · ~1.17 MB Total · Zero Bloat)
Embed the exact same typographic trio as AetherDL (`assets/fonts/` + full `OFL-*.txt` licenses documented in `THIRD_PARTY_LICENSES.md`):
- **Display — `Space Grotesk`** (~134 KB): Brand wordmark, monumental live pitch (`185 Hz`), applied shift (`+8.0 st`), Focus Mode readout, Coach KPI trophies, workspace headings.
- **UI — `Inter`** (~857 KB): Controls, preset cards, descriptions, tooltips, Command Palette, modals.
- **Acoustic Telemetry — `JetBrains Mono`** (~183 KB): Tabular dB levels (`-23 dB`), latency (`≈85 ms`), formants (`F1 575 · F2 2002 Hz`), EQ frequencies, slider readouts, `KeyCap` badges, OBS/OSC endpoints.
- **Unified Chart + Chrome Typography (`rust/src/charts.rs`):** Feed the exact embedded `Inter.ttf` and `JetBrainsMono.ttf` bytes directly into `ab_glyph` (retaining `fontdb` solely as fallback for IPA vowel symbols `/i/ /æ/ /ɑ/ /u/` and OS CJK fallback — **0 MB CJK bloat**).

### 1.4 App Icon Redesign — *"Crystal Harmonic Wave"* (Sibling to AetherDL's *Prism Monogram*)
To make **N3K0 Voice Changer** and **AetherDL** look like flagship sibling instruments sitting side by side on a taskbar or dock:
- **Chassis:** Identical sculpted deep blown-obsidian squircle (`#0A0C16` → `#13172A`), curved top specular dome reflection, soft internal rim catch, and crisp contour so it pops against both dark and light wallpapers/panels.
- **Centerpiece — 5 Sculpted Faceted Crystal Harmonic Bars:**
  - Refined from 6 thin white lines to **5 beveled, faceted refractive crystal bars** arranged in an asymmetrical harmonic voice-envelope crest (higher upper-mid formant peak for instant vocal personality + superior `16×16` legibility).
  - Left-to-right prismatic gradient: **Ice Cyan (`#22D3EE`) → Spectral Indigo (`#6366F1`) → Electric Violet (`#A855F7`) → Luminous Orchid (`#EC4899`) → Soft Rose-Pearl (`#FBCFE8`)**.
  - Crisp diagonal glass facet highlights inside each crystal bar, a whisper-thin white-luminous harmonic pitch filament threading cleanly across their centers, and **soft dual-hue caustic light pooled onto the dark obsidian floor** beneath the bars (directly echoing the floor glow under AetherDL's prism `A`!).
- **Complete Deliverable Icon Suite:**
  - `assets/icons/{16,32,48,64,96,128,256,512}.png` (including a dedicated high-contrast `16px`/`32px` master for crisp taskbar/tray rendering)
  - Multi-frame PNG-compressed `assets/icon.ico` (Windows `winres` + Inno Setup) & scalable `assets/icon.svg` (Linux `.desktop` / AppImage / Flatpak / AUR)
  - **Pre-rendered Badged Tray Sprite Strips** (`stopped`, `live` emerald dot, `bypass` amber ring, `muted` rose slash, `error` crimson pulse — zero live GPU cost in the tray!)
  - Refreshed `docs/banner.svg` + `1280×640` GitHub social-preview card.

---

## 2. Signature Hero: The **Vocal Core Horizon**

Instead of isolating a flat `88px` power button on the left away from the Pitch Graph on the right, **Live Stage** opens with one breathtaking, cinema-wide **Vocal Core Horizon** (`168px` tall, auto-collapsing smoothly to `64px` on short windows or via `H` toggle, and expanding into a serene centered **Living Sanctuary** when stopped in Simple Mode):

```
┌─────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [◉] N3K0  [Pure DSP|Hybrid|Persona] [♀ Fem|♂ Masc]   [🛡 N3K0 Mic·Discord] [● 185Hz·85ms] ◐ _□×│
├────┬────────────────────────────────────────────────────────────────────────────────────────────┤
│[🎤]│ ╭──────────────────────── VOCAL CORE HORIZON (168px · collapses to 64px) ────────────────╮ │
│ 🎚 │ │    · ˚ ◉  ← raymarched blown-glass Core    185 Hz  +8.0 st         [ 5s | 10s | 30s ]  │ │
│ ✦  │ │  ✦──( ○ )──◆ + spectrum 60-tick bezel   ~▁▂▃▅▇█▇▆▅▃▅▇▆▅~~~ ← glowing pitch horizon     │ │
│ 🎓 │ │    ·  tethered DSP satellites           ● LIVE · HNM-PSOLA · F2 2002 Hz       [ ⤢ ][ ∧ ]│ │
│ 〰 │ ╰────────────────────────────────────────────────────────────────────────────────────────╯ │
│ ⚙  │ ┌─ VOICE PRESETS & SHAPING ──────────────┐ ┌─ YOUR VOICE PROFILE ────────────────────────┐ │
│    │ │  Light   ╭────────╮   Strong           │ │  (92%) 112 Hz base · (4/4) 1239 Hz · +8.0st │ │
│ ⌘  │ │          │ Medium │ ← neon caliper     │ │  ━━━━━━━━━━━━━●━━━━━━━━━━━  male ↔ female   │ │
│ ◉  │ │          ╰────────╯                    │ │  [●] Adapt to my voice    Calibrate · Relearn│ │
│    │ │  [Custom presets… ▾] [Save] [×] [Share]│ ├─ ALIVE SIGNAL CHAIN ────────────────────────┤ │
│    │ │  [ Auto · speech | Fixed | Singing ]   │ │  ●Mic → ○AEC → ●GTCRN → ●PSOLA → ●Out       │ │
│    │ │  Timbre ──────────●────── 1.19×        │ │  click any stage to jump · FlashSR toggles  │ │
│    │ │  Target ───────────●───── 185 Hz       │ └─────────────────────────────────────────────┘ │
│    │ │  Denoiser [Off][Bark][GTCRN]    Tune → │                                                 │
│    │ └────────────────────────────────────────┘                                                 │
├────┴────────────────────────────────────────────────────────────────────────────────────────────┤
│  Mic ▓▓▓▓▓▓▓▏░░ -23 dB    Out ▓▓▓▓▓▓▓▓▓░░ -19 dB    ● voice · noise -63 dB · GR -1.8 dB    ↺ ↻  │
└─────────────────────────────────────────────────────────────────────────────────────────────────┘
```

*(Notice the top-right micro-controls inside the Horizon card mirroring AetherDL: `[ ⤢ ]` zooms into Focus Mode `F`, `[ ∧ ]` collapses/expands the Horizon `H`!)*

### 2.1 What the Vocal Core Looks Like (Precision Blown Glass + Tethered Satellites)
- **Obsidian Dark:** An ACES-filmic raymarched **blown-glass & ferrofluid-plasma sphere** encased in a razor-thin **spectrum-gradient 60-tick graduated optical bezel** (major ticks every 5th mark + dynamic RMS/Coach radial sweep arc).
- **Porcelain Light:** A **crystalline blown-glass paperweight lens** resting over sunlit paper, casting a delicate prism caustic underneath while silky ink-like pigment threads swirl inside with your voice — rendered with **straight-RGBA FBO compositing** for **zero dark halo fringe** on light paper!
- **3D Orbiting DSP Satellites with Luminous Radial Energy Tethers:**
  - Directly inspired by AetherDL's Focus Mode orbital beams (`05/06`), each active non-bypassed stage orbits the Core in tilted 3D ellipses (with true front/back depth occlusion behind the glass sphere) AND connects straight into the Core via a **delicate luminous radial energy filament** that brightens with real-time stage activity:
    - **WebRTC AEC:** Emerald (`●`) — filament brightens during speaker-echo suppression
    - **Bark / GTCRN Neural Denoiser:** Ice Cyan (`◆`) — filament brightens as noise/keyboard suppression works
    - **HNM-PSOLA / Cepstral Engine:** Mode Accent (`⬟`) — steady luminous core anchor
    - **FlashSR Hybrid Air Polish:** Orchid-Pink (`✦`) — shimmers on bright `8–24 kHz` vocal air
    - **Persona RVC v2 (GPU/CPU):** Vivid Iris (`◉`) — orbits with rich violet halo when active
- **Direct Manipulation:**
  - **Single-click Core:** Start / Stop live engine (crisp power emblem glides smoothly into view on hover or while stopped).
  - **Double-click Core (while live):** Instant A/B Bypass freeze/thaw toggle!
  - **Drag directly on the Horizon Pitch Ribbon:** Drags the dashed target pitch line smoothly in real time (`185 Hz` floating glass pill), emerging seamlessly right out of the Vocal Core!

### 2.2 Vocal Core Complete Reactive State Matrix

| Studio State | Vocal Core, Atmosphere & Chrome Response |
|---|---|
| **Stopped / Idle** | Tranquil sleeping blown-glass sphere with crisp power mark; settles smoothly to **`0 FPS` (`<0.2% CPU`, `0% GPU`)** after `3 s`. Hover gently warms the Fresnel rim. |
| **Starting / Loading ONNX** | Calm concentric emerald-cyan sweep arc rotates around the 60-tick bezel while GTCRN/FlashSR/RVC warms up asynchronously. |
| **Live & Silent (Gate Closed)** | Gentle low-energy breath; bezel marks ambient noise floor; tethered satellites glide slowly in orbit. |
| **Live & Speaking** | Volumetric plasma luminance & swirl scale with `RMS dB`; spectral temperature glides with `F0` & `F2` brightness; unvoiced breath/fricatives spark crisp high-frequency filaments; Pitch Ribbon flows live from the orb. |
| **A/B Bypass (`B`)** | **Crystalline Frost Sweep (`bypass_frost`):** Plasma decelerates into translucent frosted ice glass and the horizon cools to calm silver-blue so you *feel* raw passthrough instantly. |
| **Virtual Mic Muted (`U`)** | Core dims softly into matte obsidian with a crisp coral mute ring on the bezel; `Out` meter freezes cleanly at `−∞`. |
| **Hotplug / Reconnecting** | Calm pulsing amber orbital beacon + inline recovery mission card (*"Reconnecting USB Mic… [Cancel]"*) — zero alarm spam. |
| **Audio Fault / Hard Clip / Feedback / Missing VB-Cable** | **Full-Chrome Crimson Alert (`error_blend` + bounded 8 s `error_agitation`):** Subtle crimson-rose `err-tint` washes softly across chrome, borders, horizon, waveform, and mini-orb while the red-shifted Vocal Core physically darts off-center inside its 60-tick bezel with a kinetic wake and warning sonar pulse, paired with a 1-click inline recovery banner (*Reconnect* / *Install VB-Cable* / *Reduce Gain*) — then dissolves peacefully back on recovery! |
| **Calibration Locking Vowels** | Four radial optical vowel rings (`/i/ /æ/ /ɑ/ /u/`) fill smoothly; locking the 4th fires a clean **Champagne Gold completion bloom**! |
| **Voice Coach 10s+ Streak & Personal Best** | Sustaining target pitch & resonance smoothly gilds the corridor and Core rim in **Champagne Gold**; beating your personal accuracy record triggers a **molten-gold dual optical refraction shockwave (`< 0.5px` dead-center on `orb_center`)**, golden hero card border, 32 golden star sparks, and a **`⚡ NEW PERSONAL BEST`** badge! |

---

## 3. Navigation, Input & Layout Ergonomics

### 3.1 Custom `44px` Frameless Liquid-Glass Titlebar (`ui/titlebar.slint`)
Replaces the mismatched native OS titlebar by default (`no-frame: true`), with a 1-click **`Use native window titlebar`** toggle in System for tiling-WM users (Hyprland / Sway / i3):
- **Left:** `22px` *Crystal Harmonic Wave* icon + `N3K0` (`Space Grotesk` 700) + sliding glass **`Pure DSP | Hybrid | Persona`** selector + **`♀ Fem | ♂ Masc`** liquid pill.
- **Center:** Frameless drag bar (`ww.drag_window()` + double-click maximize + invisible `6px` 8-edge `drag_resize_window(ResizeDirection::*)` resize borders matching AetherDL's exact Wayland/X11/Windows implementation).
- **Right (Mirroring AetherDL's Iconic Status Pills):**
  - **Virtual Mic Routing Shield Pill:** Emerald shield (`🛡 N3K0 Mic · Discord` / `CABLE Output`) when routed & ready; amber shield (`⚠ Setup VB-Cable`) on Windows when virtual driver is missing (clickable to jump straight to System / Setup Wizard!).
  - **Live Acoustic Telemetry Pill:** Aurora-tinted live pill (`● 185 Hz · 85 ms` when live, `● Idle` when stopped — clicking toggles **Focus Mode (`F`)**!).
  - Compact quick controls: `Monitor (M)` (+ volume chevron popover), `A/B (B)`, `Mute (U)`, `HUD`, `Compact`
  - Circular **Obsidian 🌙 ↔ Porcelain ☀️** dissolve button
  - Floating rounded pill window controls (`_`, `□/❐`, `×` with rose hover)

### 3.2 Floating `68px` Optical Icon Rail (`ui/sidebar.slint`)
- Detached floating `GlassSurface` (`width: 68px`, `corner-radius: 20px`, `clip-content: false` for live FBO Mini-Orb safety).
- **Gliding `3px` Aurora Laser Indicator:** Animates smoothly (`240ms cubic-bezier(0.34, 1.45, 0.64, 1.0)`) along the left edge to the active workspace.
- **6 Duotone Micro-Animated Workspace Tiles (`44×44`):**
  1. **Live Stage** (`Ctrl+1`) — emerald cutout badge showing connected-apps count (`Discord`, `OBS`, `VRChat`)
  2. **Voice Studio** (`Ctrl+2`) — orchid dot when custom EQ or FlashSR is active
  3. **Persona / Neural** (`Ctrl+3`) — violet cutout badge showing imported `.onnx` voice count
  4. **Voice Coach** (`Ctrl+4`) — amber/gold dot when practicing or holding a streak
  5. **Test & Audition Lab** (`Ctrl+5`) — cyan cutout badge showing saved takes count
  6. **System** (`Ctrl+6`) — subtle badge if an update or VB-Cable setup is pending
- **Bottom Utility Stack:**
  - **`⌘` Command Palette (`Ctrl+K`)** button
  - **Simple Mode** quick toggle
  - **Live Mini Vocal Core (`42×42`):** Spins live (and reflects frost/error/gold states!) while you're in Studio/Coach/Lab/System; clicking launches **Focus Mode (`F`)**!

### 3.3 Whisper-Thin Frosted Acoustic Meter Dock (`36px`)
Aligned with both real-time audio engineering safety (Mic/Out clip indicators and draggable Noise Gate must remain visible across every workspace) AND AetherDL's shipped whisper-thin bottom telemetry restraint:
- Translucent `GlassSurface` strip (`36px` high) with **luminous 3-stop gradient capsule meters** (`cyan → indigo → orchid` with bright leading tip, peak-hold marker, draggable yellow gate threshold, click-to-clear clip latch), quiet `JetBrains Mono` noise/leveller/GR summary, tactile `↺`/`↻` Undo/Redo buttons, and `N3K0 v5.0.0` subtle stamp.

### 3.4 Kinetic Corner-Grasping Selection Caliper & Collapsible Right-Hand Inspector
- **Spring-Animated Neon Corner Caliper:** Selected **Preset Cards** (`Light / Medium / Strong`), active **Persona Voice Rows**, and selected **Test Lab Takes** are framed by crisp glowing optical corner brackets (like a Leica viewfinder / AetherDL's active transfer caliper) that smoothly spring onto the active selection!
- **Borderless Sectioned Lists + Right-Hand Inspector Pane:** In **Persona** and **Test Lab**, keep the left voice/take list airy and borderless with `1px` hairline dividers and gliding hover plates, paired with a crisp right-hand **Voice / Take Inspector** (`GlassSurface` showing circular model/take radial ring, metadata chips, per-voice sliders, and one-click actions).

---

## 4. Motion Language & Signature Acoustic Moments

### 4.1 Deterministic Spring Engine (`rust/src/motion.rs`) & Focal Odometer Rule
Second-order spring integrator with fixed `<= 1/240s` sub-steps sourced directly from `tokens.toml` (`Snappy 460/30`, `Bouncy 340/19`, `Smooth 220/28`, `Heavy 140/22/1.35`), running **only while audio is live or springs are unsettled**:
- **Controls:** Tactile press squash (`transform-scale: 0.965` → spring overshoot `1.0` on `cubic-bezier(0.34, 1.56, 0.64, 1.0)`), glossy 55% top highlight on active gradient CTAs, liquid thumb stretch on `GlassSwitch`, luminous capsule tracks + hover halo on `GlassSlider` thumbs.
- **Directional Tab Glide:** Switching workspaces applies a subtle `140ms` vertical spatial glide + crossfade following rail order (disabled in `Glow: None` / `Reduced Motion`).
- **Focal Odometer Discipline (Zero Jitter Fatigue!):**
  - Smoothly interpolated hero readouts (`Space Grotesk`) ONLY on EMA-smoothed focal metrics: **Vocal Horizon Pitch (`185 Hz`)**, **Focus Mode Pitch**, and **Coach In-Zone %**.
  - Fast-changing meters (`-23 dB`, `GR -1.8 dB`, `F1/F2 Hz`, `≈85 ms`) use razor-crisp **tabular `JetBrains Mono`** at clean 8–10 Hz cadence.
- **Hover Specular Light & Live Cursor Parallax:** `winit` cursor position feeds spring-damped `cursor_parallax` into Layer 1 caustics and subtle highlight sheen on trophy/preset cards.
- **Zero Nagging Modals:** Destructive actions (delete custom preset, delete Test Lab take, clear Coach history, Relearn voice profile) use **600ms Hold-to-Confirm radial rings** or **8-second draining Undo Toasts**!
- **Alt-Hold Shortcut KeyCap Overlay:** Holding `Alt` gently reveals translucent 3D `KeyCap` pills (`Space`, `B`, `M`, `U`, `G`, `P`, `1`, `2`, `3`, `F`, `Ctrl+K`) directly over their controls.

### 4.2 Signature Acoustic Moments (Short-Lived `≤ 1.0s`, Click-Through, Tasteful)

| Moment | Choreographed Optical Effect |
|---|---|
| **Engine Ignition (`Space` / Click Core)** | Vocal Core flares cleanly from rest; a single translucent spectrum ring expands dead-center from `orb_center` as tethered DSP satellites glide out into 3D orbit. |
| **Feminine ↔ Masculine Switch (`G`)** | Smooth `320ms` liquid `mode_blend` crossfade across Layer 1 caustics, Vocal Core plasma, 60-tick bezel, Pitch Ribbon, and active controls. |
| **Obsidian ↔ Porcelain Switch** | Smooth `360ms` `dark_blend` shader & chrome dissolve — blown-glass dark plasma morphs into a sunlit crystal paperweight over warm rag paper! |
| **A/B Bypass (`B`)** | Crisp frost glaze sweeps across the Vocal Core bezel and pauses plasma swirl; un-bypassing thaws with a clean spring bounce. |
| **Magnetic Drag & Drop (`.onnx`, `.index`, Audio, `.n3k0profile`)** | Dragging supported files over the window bends atmosphere dust toward the cursor and illuminates a frosted glass drop portal, firing a circular **portal ripple** + **warp-in streak** onto the newly imported card on drop! |
| **Take Saved / Coach Session Completed (4-Point Star Comet!)** | Directly mirroring AetherDL's iconic supernova comet: saving a **Test Lab Take** launches a luminous cyan-orchid 4-point diffraction star arcing smoothly into the **Test Lab rail badge** (which springs & increments); saving a **Coach Session** launches a star comet arcing directly into its new coordinates in **Vocal Sky**! |
| **Calibration 4/4 Vowel Lock** | Four radial optical vowel rings (`/i/ /æ/ /ɑ/ /u/`) fill smoothly; locking the 4th fires a clean **Champagne Gold completion bloom**. |
| **Voice Coach 10s+ Streak & Personal Best** | Sustained 10s+ in-zone speaking warms the pitch corridor and Core rim into **Champagne Gold**; beating your personal accuracy record triggers a **molten-gold dual optical refraction shockwave (`< 0.5px` dead-center)** + 32 golden star sparks + golden hero rim + **`⚡ NEW PERSONAL BEST`** badge! |
| **Live Mic Fault / Hard Clip / Disconnect** | Subtle full-chrome crimson `err-tint` mood wash + hectic darting red Vocal Core with kinetic wake & sonar pulse (bounded 8s), paired with a 1-click inline recovery card (*Reconnect* / *Install VB-Cable* / *Reduce Gain*). |

---

## 5. Every N3K0 Workspace Elevated

| Workspace | Optical Kinetic Studio Elevation |
|---|---|
| **1. Live Stage** | Unified cinema-wide **Vocal Core Horizon** (`168px` ↔ `64px`) uniting raymarched Core + tethered 3D DSP satellites + `Space Grotesk` pitch/shift readout + glowing draggable Pitch Ribbon + `[⤢]` Focus & `[∧]` Collapse micro-buttons; corner-caliper **Preset Cards** (`Light/Medium/Strong`); **Voice Profile** upgraded with **mini circular radial lock gauges** (Pitch Lock `%`, Vowel `4/4` ring) + luminous male↔female spectrum track; **Alive Signal Chain** where voiced speech sends luminous pulses through active stages. *(In Simple Mode when stopped, expands into a tranquil centered **Living Sanctuary**!)* |
| **2. Voice Studio** | Translucent `GlassCard` framing around **32-Band Bark FFT + Draggable 4-Band Parametric EQ** and **2D `F1×F2` Vowel Space + Vocal Weight** (locked `min-width: 0px; preferred-width: 0px;` for `≤ 0.5 px` multi-DPR stability!). Upgraded `GlassSlider`s with luminous 3-stop tracks, preset-default tick marks, `Shift`-drag `0.15×` fine precision, click-to-type values, and **plain-English acoustic `GlassTooltipOverlay`** on every parameter. |
| **3. Persona / Neural (RVC v2)** | **Living Sanctuary Empty State** when no `.onnx` model is imported yet (glowing crystal prism centerpiece, primary glow CTA + crisp capability chips: `SwiftF0 Bundled`, `DirectML / CUDA GPU`, `FAISS .index`, `Voice A↔B Morph`). Borderless library list on the left with neon corner-caliper selection + clean **Voice Inspector** panel on the right (model specs, per-voice tuning sliders, Dual-Voice Morph), plus full-window magnetic drag-drop portal. |
| **4. Voice Coach — *Vocal Sky Observatory*** | **1:1 Native-Pixel GPU Constellation Map (`VOCAL_SKY_FS`, collapsible via `Hide Sky`):** Observatory coordinate grid, folded aurora silk, pinpoint 4-point diffraction stars (every saved practice session plotted by chronology × in-zone %, sized by minutes, colored by Fem/Andro/Masc goal, Champagne Gold double-halo for Personal Best), zipping constellation energy packets, subtle counter-rotating astrolabe sweep, and **bidirectional hover sonar pings** synced to the session list below! Overlapping bottom edge: **3 floating glass KPI Trophy Cards** (`⚡ BEST IN-ZONE` in Gold border, `🎯 LONGEST STREAK`, `✦ PRACTICE TIME`). Plus 10s+ Champagne Gold target streaks & 1-click **`Practice in Focus Mode (F)`**! |
| **5. Test & Audition Lab** | **Living Sanctuary Empty State** when Take History is empty; glowing dual **Original (Cyan) vs. Changed (Orchid)** waveform capsule with silky playhead and tactile spring transport pills; borderless Take History rows with 4-point star comet on save, right-hand Take Inspector stats, and 8s Undo delete toasts. |
| **6. System — *Visual Appearance & Audio Studio*** | Top **Category Filter Pill Bar** (`All | Appearance | Audio & Routing | Hotkeys & Tray | Integrations & Backup`) + **`Search settings…`** glass input; `28×28` tinted icon-badge headers on every card; **Visual Appearance Studio** featuring a **Live Interactive Appearance Preview** (spinning mini Vocal Core + live pitch ribbon + meter), miniature-chrome **Surface Swatch Cards** (*Obsidian Studio*, *Porcelain Paper*, *Pure OLED*), orthogonal **High Contrast Mode (WCAG AAA)** toggle, **color-dot Energy Spectrum pills** (*Auto Vocal*, *Prism*, *Aurora*, *Ember*, *Mint*, *Mono*, *Custom HSV*), **Glow Intensity** (`None | Subtle | Vivid | Ultra`), **Card Density** (`Comfortable | Compact`), and **Frameless Glass Titlebar** toggle. |
| **7. Focus Mode (`F`) — *Acoustic Aquarium*** | Full-window edge-to-edge optical caustic stage centered on the **`236×236` raymarched Vocal Core** with spectrum bezel & radial satellite tethers, giant `Space Grotesk` **`185 Hz`** + `+8.0 st` + vowel resonance pill, full-width glowing **Pitch Ribbon** with target corridor (plus optional Coach reading passage overlay!), and pixel-centered floating frosted bottom dock (`Light | Med | Strong`, `A/B`, `Mute`, `Monitor`, `Practice`, `Exit (F)`). Looks equally stunning in Obsidian Dark (`05`) and sunlit Porcelain Light (`06`)! |
| **8. Overlays, `Ctrl+K` Palette & Mini-HUD** | Unified `backdrop-blur: 22px` frosted glass across **`Ctrl+K` Spotlight Command Palette** (fuzzy search across all presets, Persona voices, workspaces, themes, toggles & tools with `KeyCap` pills), **`GlassTooltipOverlay`**, **Setup Wizard**, **2-Phase Calibration Modal** (with 4 circular optical vowel lock gauges), **Diagnostics**, **HSV Accent Picker**, and a sleek **Liquid Glass Capsule Mini-HUD** (`hud.slint`). |

---

## 6. Desktop Presence, Fun & Audio-Safe Design Decisions

- **Liquid Glass Mini-HUD (`hud.slint`):** Always-on-top frosted capsule (`backdrop-blur`, `1px` top specular sheen, live glowing voice dot, `Space Grotesk` pitch badge, 1-click `Light/Med/Strong`, `A/B`, `Mute`, click-through lock).
- **Live Window Title Telemetry:** Displays `● 185 Hz · Medium — N3K0 Voice Changer` while live (`⏸ Bypass · N3K0` / `🔇 Muted · N3K0` / `N3K0 Voice Changer` when idle) so Alt-Tab and taskbar hover previews stay informative.
- **Native Taskbar / Dock State Accent:** Subtle live status indicator via existing `windows-sys` (`ITaskbarList3` green live / amber bypass / red fault bar on Windows) and Linux tray/Unity launcher metadata — zero new heavy OS crates.
- **Pre-Rendered Tray Core Sprite Strips:** Crisp multi-state tray icons (`stopped`, `live`, `bypass`, `muted`, `error`) baked at startup — **0% GPU cost** while living in the tray.
- **First-Run Coalescence & 10-Second Voice Check (Skippable):** Brief `1.1s` Vocal Core coalescence on first launch flowing straight into the Setup Wizard (with 1-Click VB-Cable on Windows), ending with a 10-second live mic check so first-time users watch their own voice ignite the Vocal Core immediately.
- **Deliberate Audio-Domain Exclusion — *No Always-On UI Sound Effects Kit*:** Unlike a download manager, playing UI clicks/chimes through desktop speakers in a live voice changer risks bleeding into an open microphone or clashing with monitor headphones. N3K0 stays **100% acoustically silent** by default so your microphone feed stays studio-pure!

---

## 7. Verified Slint 1.19 GPU Architecture & Hard Guardrails

Verified directly against N3K0's `slint = "1.19"` (`backend-winit`, `renderer-femtovg`, `renderer-software`, `accessibility`) and AetherDL v3's shipped production OpenGL renderer:

### 7.1 The 3-Layer Hybrid OpenGL Pipeline (`rust/src/gpu_renderer.rs`, `glow` crate)
1. **Layer 1 (`BeforeRendering` — `ATMOSPHERE_FS`):** Draws full-window optical caustics + `1.5%` grain right after FemtoVG clears the back buffer — naturally blurred by `backdrop-blur` chrome & overlays above it.
2. **Layer 2 (Offscreen GL FBOs → `BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture`):**
   - Zero-copy GPU `slint::Image`s for **`VOCAL_CORE_FS` (`512×512`)**, **`PITCH_RIBBON_FS` (`1024×192`)**, and **`VOCAL_SKY_FS` (exact 1:1 physical pixel size matching `sky-width × dpr`)**.
   - **Critical FemtoVG Production Rules (Proven in AetherDL v3.0.1):**
     - Output **straight-RGBA** in offscreen FBOs so Porcelain Light compositing has **zero dark halo fringe**.
     - Set **`clip-content: false`** on every `GlassSurface`/`GlassCard` hosting a `BorrowedOpenGLTexture` image so FemtoVG's rounded-clip layer cache never freezes live GPU FBO updates.
     - Track **`gl_epoch`** across `RenderingSetup` / `RenderingTeardown` (hide/restore from tray) so the UI thread always rebinds `BorrowedOpenGLTexture`s even if a recreated GL context reuses numeric texture IDs `(1, 2, 3)`.
     - Wrap every `BeforeRendering` and `AfterRendering` pass in full **`SavedGlState::capture` / `restore`** (FBOs, VAO, program, viewport, blend, scissor, depth, cull, stencil, color mask, pack alignment).
     - Track `bound_sky_tex_id` before deleting resized FBOs so Slint never samples a freed GL texture mid-frame.
3. **Layer 3 (`AfterRendering` — `OVERLAY_FS`):** Short-lived (`≤ 1.0s`), click-through GPU particles/shockwaves/comets/portals anchored to exact Slint-exported `orb-center-x/y` and rail icon coordinates (`< 0.5px` dead-center alignment across Stage, Sidebar, Coach, and Focus Mode).

### 7.2 High-Craft `tiny-skia` Software Fallback (`rust/src/software_canvas.rs`)
Every Layer 2 canvas (**Vocal Core + spectrum 60-tick bezel + tethered 3D satellites + frost/crimson/gold states**, **Pitch Ribbon**, and **Vocal Sky**) has a native `tiny-skia` software renderer. `--screenshot`, headless CI tests, software VMs, `Glow: None`, and `High Contrast AAA` render with complete visual dignity and zero GL context required.

### 7.3 Hard Performance, Audio, Dependency & Accessibility Budgets
- **Zero C11 Audio-Thread Impact:** Zero edits to real-time audio callbacks; UI reads only the lock-free atomic seqlock.
- **Strict `0 FPS` Idle & Tray Freeze (`MotionEngine::is_idle_frozen()`):**
  - Engine stopped & springs settled (`> 3 s`) → **`0 FPS`, `< 0.2% CPU`, `0% GPU`**.
  - Window minimized or hidden in tray → **immediate `0 FPS`** even while live audio continues processing!
- **Effects Tiers (Gaming & VRChat GPU Respect):**
  - **`Ultra` / `Vivid`** (default on discrete GPU): `60 fps` active (`< 4 ms` frame budget), 3-layer GPU pipeline, `backdrop-blur`, springs, cursor parallax.
  - **`Subtle`** (default on integrated GPU / battery): `30 fps` atmosphere, `60 fps` Core & springs, softer halo.
  - **`None` / Reduced Motion / High Contrast AAA:** `0%` GPU shaders, static software Core, zero continuous motion, zero blur — ideal for heavy VR/competitive gaming rigs.
- **Zero `glib` Creep:** `glow` + bundled SIL OFL `.ttf` fonts add ~1.2 MB and zero C/GLib dependencies (`! grep -q '"glib"' Cargo.lock` enforced in CI).
- **Backward-Compatible `config.json` Migration:** Seamlessly maps legacy `theme` (`auto`/`midnight`/`abyss`/`daylight`/`oled`/`high_contrast`/`custom`) + `reduced_motion` onto `surface_theme`, `high_contrast` (orthogonal bool!), `energy_spectrum`, `glow_intensity`, `compact_density`, and `frameless_chrome` with full round-trip tests.
- **Automated Regression Safety Nets:**
  - `tokens.toml` → `build.rs` codegen (zero hand-copied hex drift)
  - Interactive `cargo run --example gallery` component workbench (widget × state × surface × spectrum × tier)
  - Injectable animation clock + exact `glReadPixels` GPU screenshot & 60fps showcase capture rig (`examples/render_gpu_showcase.rs`)
  - Expanded `test_theme_wcag_contrast_all_themes` (AA `>= 4.5:1` across every Surface × Spectrum; AAA `>= 7.0:1` on BOTH Dark AAA and Light AAA)
  - Expanded `tests/layout_stability.rs` (`≤ 0.5 px` multi-DPR drift across `1.0×`, `1.5×`, `2.0×` on Stage, Studio, Coach, Test Lab, and Focus Mode)
  - Full AccessKit & `FocusBus` keyboard parity across every new overlay (`TitleBar`, `Sidebar`, `CommandPaletteOverlay`, `FocusModeOverlay`).

---

## 8. Finalized Architectural Decisions & Explicitly Rejected Anti-Patterns

| Area | Final Decision |
|---|---|
| **Visual Identity** | **Optical Kinetic Acoustic Instrument** (raymarched blown-glass Vocal Core + spectrum 60-tick bezel + tethered 3D satellites + 3-layer optical lighting + `1.5%` film grain) — explicitly rejecting noisy gamer-RGB voice-changer clichés. |
| **App Icon** | ***Crystal Harmonic Wave*** — sculpted blown-obsidian squircle + 5 faceted cyan→violet→orchid crystal bars + floor caustics (direct dock sibling to AetherDL's *Prism Monogram*). |
| **Themes & Accessibility** | *Obsidian Studio* (Dark), *Porcelain Paper* (Warm sunlit Light), *Pure OLED* + **orthogonal WCAG AAA High Contrast toggle** (Dark AAA & Light AAA) × **Auto Vocal Prism** default (`♀ ↔ ♂` liquid dissolve) + *Prism / Aurora / Ember / Mint / Mono / Custom HSV*. |
| **Typography** | Bundled SIL OFL `Space Grotesk` + `Inter` + `JetBrains Mono` shared across Slint & `charts.rs` (`ab_glyph`); OS fallback for IPA & CJK (0 MB CJK bloat). |
| **Hero Layout** | Cinema-wide `168px` **Vocal Core Horizon** on Stage (Core + tethered satellites + `Space Grotesk` pitch + glowing draggable Pitch Ribbon + `[⤢]`/`[∧]` toggles), auto-collapsing to `64px` (`H`), expanding edge-to-edge in **Focus Mode (`F`)**. |
| **Chrome** | Custom `44px` frameless Liquid-Glass Titlebar (`no-frame: true` + Routing Shield & Live Pitch pills + 1-click native-titlebar toggle for tiling WMs) + Floating `68px` Optical Rail + whisper-thin `36px` Frosted Acoustic Meter Dock. |
| **Explicitly Rejected** | ❌ Always-on UI sound effects kit (mic bleed / monitor confusion) · ❌ Confetti/explosions during live Discord/VRChat calls (Gold flares strictly reserved for Coach & Calibration) · ❌ Per-card `backdrop-blur` (FemtoVG bottleneck) · ❌ Rolling odometers on jittery raw dB/F0 meters · ❌ Running GPU shaders while idle/minimized/in-tray · ❌ Modal *"Are you sure?"* dialogs for reversible actions · ❌ `glib` dependencies or C11 RT-thread changes. |

---

## 9. Unified Release Roadmap

### Phase 0 — Proof of Feel & Engineering Gates (Before Touching Production UI)
| Gate | Deliverable | Acceptance Criteria |
|---|---|---|
| **G1: Interactive WebGL Prototype** | Single-file local HTML/WebGL prototype of N3K0's **Vocal Core Horizon** + **Focus Mode (`F`)** (Obsidian Dark & Porcelain Light) with live interactive controls: Pitch (`80–300 Hz`), Loudness (`RMS`), Voicing/Breath, Feminine ↔ Masculine dissolve, tethered DSP satellites (`AEC / GTCRN / FlashSR / Persona`), A/B Bypass Frost, Full-Chrome Crimson Alert + Hectic Orb, and Molten-Gold Coach Shockwave! | Open it in a browser, play with the voice sliders, press `F`, and immediately feel *"YES — this is unmistakably N3K0 at AetherDL's level."* |
| **G2: Slint 1.19 3-Layer GPU Spike** | Minimal Rust + Slint spike proving `BeforeRendering` caustics + straight-RGBA `BorrowedOpenGLTextureBuilder` Vocal Core FBO (zero Porcelain Light halo!) + `AfterRendering` shockwave & 4-point star comet + `backdrop-blur` overlay on Linux (Wayland/X11) and Windows. | `60 fps` active (`< 4 ms/frame`), `0 FPS` (`< 0.2% CPU`) after `3 s` idle & tray hide/restore (`gl_epoch`), zero FemtoVG state glitches, crisp `tiny-skia` fallback. |
| **G3: Design Engineering Safety Net** | `tokens.toml` → `build.rs` codegen, Component Gallery (`cargo run --example gallery`), injectable animation clock, and deterministic GPU capture rig (`examples/render_gpu_showcase.rs`). | Gallery renders all surfaces × orthogonal AAA × 7 spectra × 4 glow tiers; headless & GPU visual regression works from day one. |

### N3K0 v5.0 — *"Optical Kinetic Core"* (Foundation, Icon & Signature Stage)
- **Brand & Tokens:** *Crystal Harmonic Wave* icon suite (`16–512.png`, `icon.ico`, `icon.svg`, tray sprites), `tokens.toml` SSOT, bundled `Space Grotesk` + `Inter` + `JetBrains Mono` (Slint + `charts.rs`), Obsidian Studio + Porcelain Paper + Pure OLED + orthogonal WCAG AAA (Dark & Light), backward-compatible `config.json` migration.
- **Liquid Glass Kit & Motion:** `rust/src/motion.rs` spring engine, `GlassSurface`, `GlassCard` with `28×28` icon-badged headers, tactile overshoot `GlassButton`/`GlassChip`/`GlassSlider` (3-stop luminous tracks)/`GlassSwitch`, circular radial optical gauges, `KeyCap`, window-level `GlassTooltipOverlay` with plain-English acoustic tips, neon corner-grasping selection caliper, Hold-to-Confirm rings & 8s Undo toasts.
- **Shell & Spotlight:** Custom `44px` frameless Liquid-Glass Titlebar (with Virtual Mic Shield & Live Pitch pills + native-titlebar toggle), Floating `68px` Optical Rail with gliding aurora laser & live Mini-Orb, whisper-thin `36px` Frosted Acoustic Meter Dock, **`Ctrl+K` Spotlight Command Palette**, magnetic full-window Drag-Drop Portal, Alt-hold shortcut hints.
- **3-Layer GPU Pipeline & Vocal Core Horizon:** `rust/src/gpu_renderer.rs` + `rust/src/software_canvas.rs`, cinema-wide Stage **Vocal Core Horizon** (`168px` ↔ `64px`) with raymarched Vocal Core, spectrum 60-tick bezel, tethered 3D DSP satellites, glowing draggable Pitch Ribbon, smooth `mode_blend` / `dark_blend` dissolves, A/B Bypass frost, and full-chrome crimson alert + hectic darting orb.
- **Visual Appearance Studio:** System category filter pills + `Search settings…`, Live Interactive Appearance Preview, miniature-chrome Surface Swatch Cards, orthogonal WCAG AAA toggle, color-dot Energy Spectrum pills, Glow Intensity (`None / Subtle / Vivid / Ultra`), and Card Density toggle.

### N3K0 v5.1 — *"Acoustic Aquarium & Vocal Sky"* (Focus Mode, Coach Joy & Desktop Presence)
- **Focus Mode (`F`):** Edge-to-edge optical caustic stage (Obsidian Dark & sunlit Porcelain Light) with monumental `236×236` Vocal Core + tethered satellites, giant `Space Grotesk` pitch/shift/vowel readout, full-width glowing Pitch Ribbon, optional Coach reading passage overlay, and pixel-centered floating frosted bottom dock.
- **Voice Coach *Vocal Sky* Observatory & Joy Loop:** 1:1 native-pixel GPU constellation map (`VOCAL_SKY_FS` with observatory grid, folded aurora silk, 4-point diffraction stars, zipping energy packets, astrolabe sweep & hover sonar pings), 3 floating glass KPI trophy cards (`Best In-Zone`, `Longest Streak`, `Practice Time`), 10s+ **Champagne Gold** streaks, molten-gold dual-refraction Personal Best shockwave + 32 star sparks, 4-point star comets on Coach/Test Lab save, and 4-ring Calibration vowel-lock flare.
- **Living Sanctuaries, Inspectors & Alive Signal Chain:** Atmospheric idle sanctuaries in Simple Mode, Persona & Test Lab; sleek right-hand Voice/Take Inspector panels; live voice-pulsing Signal Chain pills.
- **Desktop Presence:** Liquid Glass Capsule Mini-HUD (`hud.slint`), live window title telemetry, Windows `ITaskbarList3` status indicator, and skippable 1.1s first-run Vocal Core coalescence + 10-second live voice check.

### N3K0 v5.2 — *"Showcase & Masterpiece Polish"*
- **60fps dGPU Showcase Rig & GitHub Refresh:** Deterministic 60fps H.264 / animated WebP showcase reel (*Living Sanctuary → Live Speech & Tethered Satellites → Feminine ↔ Masculine Liquid Dissolve → A/B Bypass Frost → Full-Chrome Crimson Alert & Recovery → Focus Mode `F` (Dark & Light) → Voice Coach Molten-Gold Personal Best & Vocal Sky Observatory → Directional Tab Glide → Fluid Obsidian ↔ Porcelain Dissolve*), adaptive `<picture>` Dark/Light hero showcase on GitHub README, and matching Windows Inno Setup & Linux AppStream artwork.

---

## 10. Immediate Next Step

On your go-ahead, we start right at **Phase 0 · Gate G1**: building the **interactive single-file WebGL prototype** of N3K0's **Vocal Core Horizon** + **Focus Mode (`F`)** (Obsidian Studio Dark + Porcelain Paper Light, with live Pitch, Loudness, Voicing, `♀ ↔ ♂` dissolve, tethered DSP satellites, A/B Bypass Frost, Full-Chrome Crimson Alert + Hectic Orb, and Molten-Gold Coach Shockwave) so you can play with the exact look, lighting, and motion in your browser before touching production Slint!
