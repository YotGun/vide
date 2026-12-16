# vide UI/UX Overhaul Specification & Developer Guide

**Prepared for:** Engineering (written assuming zero prior UI/UX design experience)  
**Scope:** Full overhaul specification based on a two-pass code audit of `crates/vide/src/ui.rs`, `crates/vide/src/ui/*`, `crates/vide/src/state.rs`, `crates/vide/src/state/*`, `crates/vide/src/input.rs`, `crates/vide/src/icons.rs`, and `crates/vide/src/main.rs`.  
**Goal:** Preserve `vide`'s crisp Swiss-editorial ("ArtCraft") visual identity while overhauling information architecture, controls, motion, and feedback to flagship desktop quality (benchmark: IINA + Linear + Teenage Engineering precision).

---

## Table of Contents

1. [Executive Summary: Why It Looks Great But Feels Hard to Use](#1-executive-summary-why-it-looks-great-but-feels-hard-to-use)
2. [What NOT to Change (Strengths to Protect)](#2-what-not-to-change-strengths-to-protect)
3. [UX Crash Course for Developers (7 Rules Behind Every Decision)](#3-ux-crash-course-for-developers-7-rules-behind-every-decision)
4. [Settings Overhaul: Two-Pane Searchable ArtCraft Modal](#4-settings-overhaul-two-pane-searchable-artcraft-modal)
5. [Master Relocation Table & Video Right-Click Context Menu](#5-master-relocation-table--video-right-click-context-menu)
6. [Playback HUD, Seekbar, Popovers & Direct Controls Overhaul](#6-playback-hud-seekbar-popovers--direct-controls-overhaul)
7. [Trim Mode, Saved Ranges, Quick Export & Queue Overhaul](#7-trim-mode-saved-ranges-quick-export--queue-overhaul)
8. [Landing Screen, Audio View, Drag-Drop Overlay, Diagnostics & Delete](#8-landing-screen-audio-view-drag-drop-overlay-diagnostics--delete)
9. [Animations, Transitions & Motion Engineering Spec](#9-animations-transitions--motion-engineering-spec)
10. [Component Spec: 0px Sliding Switch, States, Typography & Copy](#10-component-spec-0px-sliding-switch-states-typography--copy)
11. [Keyboard Ergonomics, Edge Cases & Code Bugs Found](#11-keyboard-ergonomics-edge-cases--code-bugs-found)
12. [Implementation Architecture & Test Migration Notes](#12-implementation-architecture--test-migration-notes)
13. [Self-Test Usability Checklist (Verify Without a UX Designer)](#13-self-test-usability-checklist-verify-without-a-ux-designer)

---

## 1. Executive Summary: Why It Looks Great But Feels Hard to Use

`vide` already has an unusually strong **visual style**: razor-sharp `0px` corners, `1px` hairline borders, dark neutral surfaces (`#121316` / `#101014` / `#060607`), crisp white primary actions, and focused violet (`#9333EA`) accents.

The reason it **does not feel intuitive** right now is structural, not aesthetic:

1. **A 2-tab popover was stretched into a 19-screen app.** `ActivePopover` grew to **19 variants** (`crates/vide/src/state.rs:28-49`), all squeezed into a narrow `324px` bottom-right popup with blind 3-level drill-down navigation (`SETTINGS → PLAYBACK → CHAPTERS`).
2. **One-off video actions are mixed inside permanent Settings.** Users open Settings expecting *app preferences*. Instead, they find `OPEN FILE`, `REVEAL IN FOLDER`, `GO TO POSITION`, `CHAPTERS`, `UNDO SEEK`, `A–B REPEAT`, `ROTATION`, and session-only `ALWAYS ON TOP` mixed right alongside saved preferences — with zero distinction between them.
3. **Related controls are split across unrelated doors or duplicated under different names:**
   - `DIAGNOSTICS` (Settings root) and `MEDIA INFORMATION` (`Settings → Files & Folders`) open the **exact same overlay**.
   - **Subtitle Style & Preferred Languages** (global preferences) are hidden inside the bottom-bar CC Tracks popover instead of Settings.
   - **Quick Export Settings** are hidden only inside Trim Mode's `…` button instead of `Settings → Export`.
   - **Settings itself is unreachable** on the Start/Landing screen and has no icon in Trim Mode.
4. **Animations and control states actively fight user intuition:**
   - Clicking any Settings category or `← BACK` fades the entire popover **completely out** (`115 ms`), swaps content, resizes the box vertically, and fades it **back in** (`115 ms`) — a `230 ms` blink that moves `← BACK` to a different Y-coordinate on every page.
   - The `← BACK` button sits on the **far right** of the header while pointing **left** (`←`).
   - Hovering an **OFF** toggle turns it **solid bright white with black text** — identical to the **ON** state (`crates/vide/src/ui.rs:4753-4763`).
   - Morphing between Playback and Trim flashes an **empty black box** at the 50% midpoint (`crates/vide/src/ui.rs:1253-1254`).
   - Tooltips wait **750 ms** before appearing, making 16px monochrome icons feel cryptic.
5. **Invisible states and hidden interactions:**
   - **A–B Repeat** is never drawn on the seekbar (`ui.rs` never renders `state.player.repeat` on the track).
   - **Drag-and-drop** handles `DroppedFile` but ignores `HoveredFile`, so dragging a video or `.srt` file over the window shows **zero drop feedback**.
   - Right-clicking the camera icon to save PNG, clicking `1 / 12` to open the folder playlist, `Ctrl+Scroll` to zoom trim, and holding `Space` for `2×` speed (when HUD is hidden) have little or no visible affordance or feedback.

---

## 2. What NOT to Change (Strengths to Protect)

Lock in these existing design foundations so the overhaul enhances rather than dilutes `vide`'s identity:

- **Color palette & surface hierarchy** (`crates/vide/src/ui.rs:24-50`): Keep `#121316` canvas, `#101014` raised panels, `#060607` sunken inputs/tracks, `#F2F1EE` primary ink, `#F6F6F4` inverted primary CTA, `#9333EA` violet accent, and `#E84444` danger red.
- **0px border radius & 1px hairline grid**: Sharp architectural geometry with zero drop shadows and zero blurry glassmorphism.
- **Font pairing**: Keep bundled `Inter` + `JetBrains Mono` (use Inter more deliberately for readable titles and helper descriptions; see Section 10).
- **The Export Clip Modal (`draw_export_sheet`)**: Its centered modal framing, `DURATION | FRAMES | EST. SIZE` metric strip, segmented mode switcher, and spec table already look fantastic and serve as the **visual template** for the new Settings and Diagnostics modals.
- **Responsive bottom bar math** (`playback_row3_layout`, `trim_row3_layout`): Zero overlap down to `480×270`.
- **Event-driven idle efficiency** (`RepaintHint::Idle` / `HighRefresh`): All new animations must integrate cleanly with `repaint_hint()` so idle CPU/GPU stays 0%.

---

## 3. UX Crash Course for Developers (7 Rules Behind Every Decision)

Keep these seven plain-English rules in mind while building:

1. **Mental Models ("Where would a normal person look first?")**  
   Users group features by *task*, not by Rust struct boundaries (`s.settings.preferences` vs `s.player`).
   - *Actions on the current video* (Go To, Chapters, Rotate, A–B Repeat, Copy/Save Frame, Open File) belong **on the player / right-click menu**.
   - *Rules for how the app behaves* (Resume, Skip Interval, Subtitle Style, Export Defaults, Shortcuts) belong **in Settings**.
2. **Recognition Over Recall ("Show it, don't make them memorize it")**  
   Never force users to remember hidden right-clicks on icon buttons, naming token syntax (`{index:03}`), or undocumented scroll modifiers. Visible labels, chevrons, and clickable chips beat tooltips every time.
3. **Affordance ("Clickable things must look clickable")**  
   If `1 / 12` is interactive and `A–B` is not, they cannot look identical. Interactive elements need clear borders, icons, chevrons (`▾`), or distinct hover framing.
4. **Spatial Continuity ("Things shouldn't teleport or blink")**  
   Every popover must open right above its own trigger button. Switching tabs or categories inside one panel must **never** fade the whole box out and back in or shift navigation buttons.
5. **Immediate Visual Feedback ("Every action needs a reaction within 100 ms")**  
   When pressing shortcuts while the HUD is hidden (Volume, Mute, Loop, `2×` Hold, Copy Timestamp, Rotate, Fit Mode), show a brief, subtle on-screen confirmation pill.
6. **Ease-Out for Response, Fast Fade for Exit**  
   Symmetric curves (`smoothstep`) start slowly on Frames 1–3, which makes clicks feel laggy. An **ease-out** curve moves immediately on Frame 1 and decelerates cleanly into place.
7. **Plain Language Over Engineering Jargon**  
   Terms like *"Edit list"*, *"Limiter"*, *"Wrap folder navigation"*, *"Inside one GOP"*, *"Snap for Copy"*, and *"QVBR 46"* mean something to video engineers, not normal users. Lead with plain English; keep technical details secondary or in tooltips.

---

## 4. Settings Overhaul: Two-Pane Searchable ArtCraft Modal

### 4.1 Why the Current Settings Popover Must Be Replaced

In `crates/vide/src/ui/settings.rs` and `crates/vide/src/ui.rs:3182-3519`:
- **Blind drill-down:** Clicking the gear icon displays 6 opaque uppercase rows (`PLAYBACK →`, `VIDEO & AUDIO →`, etc.) with zero descriptions and zero search. Finding a specific toggle requires guessing and drilling in/out of pages.
- **Backwards `← BACK` button:** `menus::page_header` (`menus.rs:410-437`) puts `← BACK` on the **top-right** while the arrow points **left**.
- **Jumping heights & 230 ms double-blink:** Every page has a different height, anchored at `RIGHT_BOTTOM`. Switching pages closes the entire popover, resizes it, and reopens it.
- **Broken active indicator:** `settings::is_page()` (`settings.rs:15-20`) omits `Shortcuts`, `Position`, `Chapters`, and `Info`, causing the gear icon to deactivate on child pages.
- **Inaccessible on the Landing Screen:** Users cannot configure preferences, view shortcuts, or check for updates without first opening a media file.

### 4.2 New Architecture: Centered Two-Pane Settings Modal

Replace the multi-page bottom-right Settings popover with a **centered ArtCraft Settings Modal** (mirroring `draw_export_sheet`'s backdrop, `1 px` `LINE_STRONG` border, `0 px` corners, and `#101014` `BG_RAISED` fill).

#### Exact Dimensions & Responsive Breakpoints

| Window Size | Modal Outer Size | Layout |
|---|---|---|
| Desktop (`>= 760×520`) | `700 × 484 px` (centered, offset `y - 6 px`) | **Two-pane:** `196 px` left sidebar + `1 px` vertical hairline + `503 px` right scrollable pane |
| Medium (`560..759` wide) | `(screen.width - 48) × (screen.height - 56)` | **Two-pane:** `160 px` left sidebar + remaining right pane |
| Compact (`< 560` wide or `< 360` tall) | `(screen.width - 24) × (screen.height - 32)` | **Top horizontal category strip** (scrollable) + Search bar + full-width scrollable content pane below |

#### Visual Wireframe (`700 × 484 px`)

```text
+------------------------------------------------------------------------------+
|  01 / SETTINGS                                                        [ X ]  |
+-----------------------+------------------------------------------------------+
| [ Search settings…  ] |  PLAYBACK                                            |
|                       |                                                      |
| ▌ Playback            |  BEHAVIOR                                            |
|   Video & Audio       |  Loop current file                          [■    ]  |
|   Subtitles           |  Restart the video automatically when it ends.       |
|   Window & Controls   |                                                      |
|   Files & History     |  Resume where you left off                  [    ■]  |
|   Export              |  Remember your playback timestamp for each file.     |
|   Shortcuts           |                                                      |
|                       |  Remember tracks and speed                  [■    ]  |
|                       |  Restore audio, subtitle, and playback rate per file.|
|                       |                                                      |
|                       |  SEEKING                                             |
|                       |  Arrow key skip interval                             |
|                       |  [   5S   |   10S   |   15S   |   30S   ]            |
|                       |  Hold Shift with Left/Right to jump 2x (min 30 s).   |
|                       |                                                      |
|                       |  FOLDER PLAYBACK                                     |
|                       |  Auto-play next file in folder              [    ■]  |
|                       |  Loop folder at start and end               [■    ]  |
|                       |                                                      |
| --------------------- |                                                      |
| Media Info   [Ctrl+I] |                                                      |
| Updates   /   v0.3.4  |                                                      |
+-----------------------+------------------------------------------------------+
```

#### Exact Interaction Rules

1. **Zero Box Resize, Zero Blink:**
   - Outer modal frame and left sidebar remain 100% fixed in size and position across all 7 categories.
   - Active sidebar row gets a **`2 px` violet (`#9333EA`) left bar**, `BG_HOVER` fill, and `INK_STRONG` (`#FFFFFF`) text.
   - Switching categories resets the right-pane scroll offset to `0.0` and plays a crisp **`105 ms` `ease_out_cubic` fade-in (`0 → 1`) + `4 px` upward settle** on the right-pane content only.
2. **Instant Live Search (`Ctrl+F` focuses it while Settings is open):**
   - Register every setting and shortcut in a static metadata table:
     ```rust
     pub struct SettingMeta {
         pub id: &'static str,
         pub category: SettingsCategory,
         pub title: &'static str,       // Inter Regular 13px sentence case
         pub description: &'static str, // Inter Regular 11.5px INK_MUTED
         pub keywords: &'static str,    // Hidden synonyms: "mouse wheel scroll skip scrub"
     }
     ```
   - Typing in `"Search settings…"` **immediately renders matching live controls** in the right pane (each tagged with its category eyebrow, e.g., `WINDOW & CONTROLS`). Users toggle settings directly inside search results — no extra navigation step.
   - Include a tiny `×` clear button inside the right edge of the search box when non-empty.
   - Empty state: centered `NO MATCHING SETTINGS` + `[ CLEAR SEARCH ]` secondary button.
3. **Dismissal & Layered `Esc`:**
   - Top-right `×` button (`28×28 px`), clicking the darkened backdrop, or pressing `Esc` closes Settings.
   - Layered `Esc` priority while Settings is open:
     1. If currently remapping a shortcut → cancel remapping.
     2. Else if Search box has text → clear Search box.
     3. Else → close Settings modal.
4. **Universal Access:**
   - Openable via `Ctrl+,` or gear icon from **Start/Landing Screen**, **Playback**, **Audio-only**, and **Trim Mode**.
   - Add a `state.open_settings(category: Option<SettingsCategory>)` helper so external links (like `"Subtitle style…"` in Tracks or `"Quick Export settings"` in Trim) can jump directly into the exact Settings tab!
5. **Pinned Sidebar Footer:**
   - `MEDIA INFO & DIAGNOSTICS` (right-aligned hint `CTRL+I`) — closes Settings and opens Diagnostics.
   - `CHECK FOR UPDATES  /  V0.3.4` (same inline status state machine as `settings.rs:320-353`).

### 4.3 Exact Content of All 7 Settings Categories

Every item below is a **genuine app preference**. All transient per-video actions have been relocated (Section 5). Every setting row uses **Inter 13px sentence-case title** + **Inter 11.5px helper description (`INK_MUTED`)** + the **Option 2 `0px` Sliding Switch** (Section 10.1) or segmented control.

#### 1. `Playback`
- **`BEHAVIOR`**
  - **Loop current file** — *Restart the video automatically when it reaches the end.* `[Switch]`
  - **Resume where you left off** — *Save and restore your playback position for each file.* `[Switch]`
  - **Remember tracks and speed** — *Restore your selected audio track, subtitle track, and playback speed per file.* `[Switch]`
- **`SEEKING`**
  - **Arrow key skip interval** — `[ 5S | 10S | 15S | 30S ]`  
    *Helper: Hold Shift with Left/Right to jump twice as far (minimum 30 s).*
- **`FOLDER PLAYBACK`**
  - **Auto-play next file in folder** — *Automatically open the next file when playback finishes.* `[Switch]`
  - **Loop folder at start and end** — *Jump from the last file back to the first when navigating.* `[Switch]`

#### 2. `Video & Audio`
- **`VIDEO`**
  - **Hardware decoding** — *Use GPU acceleration for smoother playback and lower CPU usage.* `[Switch]`
  - **Video fit mode** — `[ FIT | FILL | 1:1 ]`  
    *Helper: How video scales inside the window. Press A anytime to cycle.*
- **`AUDIO`**
  - **Volume boost up to 200%** — *Allow raising volume past 100% with peak protection to prevent clipping.* `[Switch]`

#### 3. `Subtitles` *(promoted from hidden sub-page under bottom-bar Tracks)*
- **`LANGUAGES`**
  - **Preferred subtitle languages** — Text input (`en,fr,ja`)  
    *Helper: Comma-separated ISO language codes in priority order.*
- **`APPEARANCE`**
  - **Text size** — `[ S | M | L | XL ]`
  - **Vertical position** — `[ TOP | RAISED | BOTTOM ]` *(replaces cryptic "BASE")*
  - **Outline thickness** — `[ OFF | 1 | 3 | 5 ]`
  - **Dark background box** — *Place a semi-transparent dark backdrop behind subtitles for legibility.* `[Switch]`
  - **Live Subtitle Preview Strip** *(optional flagship touch!)*: A `48 px` tall sunken `#060607` preview box at the bottom of the Subtitles tab rendering `"Sample subtitle line"` scaled by the currently selected Size, Outline, and Dark Background settings so users see the effect immediately without closing Settings!

#### 4. `Window & Controls`
- **`WINDOW`**
  - **Pin window while playing** — *Keep vide above other windows only during active playback. Press Ctrl+P to pin manually anytime.* `[Switch]`
  - **Pause when minimized** — *Automatically pause playback when the window is minimized.* `[Switch]`
  - **Lock window aspect ratio** — *Keep window proportions matched to the video while resizing.* `[Switch]`
  - **Default window size on open** — `[ 50% | 100% | 200% | AUTO ]`
- **`PLAYER HUD`**
  - **Show thin progress bar when controls hide** — *Display a 2 px playback line along the bottom edge of the video.* `[Switch]`
- **`MOUSE CONTROLS`**
  - **Single-click on video** — `[ HIDE CONTROLS | PLAY / PAUSE ]` *(replaces confusing boolean toggle)*
  - **Mouse wheel action** — `[ VOLUME | SEEK ]` *(replaces confusing negative boolean toggle)*

#### 5. `Files & History`
- **`RECENT FILES`**
  - **Keep recent files list** — *Show recently opened files on the start screen.* `[Switch]`
  - **Clear recent files** — Secondary button `[ CLEAR HISTORY ]` (disabled when empty; shows inline `CLEARED` confirmation for 1.5 s).

#### 6. `Export` *(unified: Native settings + Quick Export preset in one place!)*
- **`NATIVE EXPORT`**
  - **Exact cut via MP4/MOV edit list** — *Keeps original video quality without re-encoding by hiding extra frames.* `[Switch]`
    - **Required inline callout box** (`1 px` amber/danger-tinted border `#5A2A2A`, `BG_SUNKEN` fill) shown beneath whenever enabled (or always as a muted caution):  
      *Note: Edit lists do not delete hidden footage. Some players or editors may still expose frames outside your selection.*
  - **Prefer CPU encoding** — *Use slower, higher-quality software encoding (x264/x265) whenever re-encoding is required.* `[Switch]`
  - **Detected encoders** — Read-only ArtCraft spec row (`HARDWARE: NVENC` or `SOFTWARE: X264, X265`).
- **`QUICK EXPORT PRESET`** *(same live form & state as Trim Mode's Quick Export setup!)*
  - Save To (`BESIDE VIDEO | FIXED FOLDER` + `BROWSE`), Folder path readout, File Name pattern input + **clickable naming token chips** (`+ {name}`, `+ {index:03}`, `+ {in}`, `+ {out}`, `+ {date}`, `+ {time}`), Live Filename Preview, Mode (`NATIVE | CUSTOM`), Quality/Target/FPS/Resolution, and `SAVE QUICK EXPORT` button.

#### 7. `Shortcuts`
- **Sticky top bar** (stays fixed while list scrolls):
  - Search input: `"Filter shortcuts…"` (matches both command name and current key chord, e.g., typing `"ctrl+e"` or `"trim"` works!)
  - `[ RESTORE DEFAULTS ]` button with **2-click inline safety confirmation**: 1st click changes button to danger-outlined `CONFIRM RESET?` for 3 seconds; 2nd click resets all custom bindings.
- **Categorized sections** (replacing the 66-row flat list in `menus.rs:380-394`):
  1. `PLAYBACK` (Play/Pause, Skip Back/Forward, Frame Step, Speed, Loop, A–B Repeat, Undo Seek, Go To)
  2. `AUDIO & VIDEO` (Volume, Mute, Subtitles, Tracks, Fit Mode, Fullscreen, PiP, Pin Window, Save/Copy Frame, Copy Timestamp)
  3. `FILES & NAVIGATION` (Open File, Folder List, Prev/Next File, Chapters, Reveal Source, Media Info, Delete File)
  4. `TRIM & EXPORT` (Trim Mode, Set IN/OUT, Jump IN/OUT, Undo/Redo, Fit Selection, Full Timeline, Trim Tools, Export, Quick Export, Queue)
  5. `WINDOW SIZES` (25%, 50%, 100%, 200%, Fit)
  6. `PERCENTAGE JUMPS (0%–90%)` — **Collapsed by default** behind an expandable row (`▸ PERCENTAGE JUMPS (0–90%)   [0–9]`) so it doesn't clutter the list with 10 nearly identical rows!
- **Row UX:**
  - Clicking a row enters capture mode: `1 px` violet border + right-side badge `PRESS KEY · ESC TO CANCEL`.
  - Conflict appears cleanly inline directly beneath the row in `DANGER_RED` (`Already assigned to Export clip`).
  - Any customized row shows a subtle `↺` reset icon button beside the key chord to reset just that single binding.

---

## 5. Master Relocation Table & Video Right-Click Context Menu

### 5.1 Master Relocation Table (Every Control Accounted For)

| Control / Feature | Old Location (Problem) | New Location | Why It's Intuitive |
|---|---|---|---|
| **Open File** (`Ctrl+O`) | `Settings → Files & Folders` | **Video right-click menu** + **Folder popover footer** + Start Screen + `Ctrl+O` | File action, never a preference. |
| **Reveal in Folder** (`Ctrl+R`) | `Settings → Files & Folders` | **Video right-click menu** + **Folder popover footer** + `Ctrl+R` | Acts on current file; auto-closes menu on click. |
| **Media Info / Diagnostics** (`Ctrl+I`) | Duplicated as `DIAGNOSTICS` (Settings root) AND `MEDIA INFORMATION` (Files & Folders) | Single unified **`MEDIA INFO & DIAGNOSTICS`** in **Video right-click menu** + **Settings sidebar footer** + `Ctrl+I` | One name, zero dead-end duplication. |
| **Go To Position** (`Ctrl+G`) | Buried 2 clicks deep in `Settings → Playback` | **Click elapsed timestamp (`00:04`) on seekbar** + **Video right-click menu** + `Ctrl+G` | Direct manipulation — mirrors clicking duration to toggle remaining time. |
| **Chapters** (`C`) | Buried 2 clicks deep in `Settings → Playback` | **Clickable `[CH 2/8 ▾]` chip on HUD Row 1** (auto-shown when chapters exist) + **Video right-click menu** + `C` | Visible right on the player whenever a file actually has chapters. |
| **Undo Seek** (`Ctrl+Backspace`) | Buried in `Settings → Playback` | **Video right-click menu** (shown when `seek_origin.is_some()`) + `Ctrl+Backspace` | Nobody opens Settings to undo an accidental scrub. |
| **A–B Repeat** (`B`) | Buried in `Settings → Playback` (unusable by mouse since scrubbing closes Settings) | **Video right-click menu** + **Clickable `[A–B]` HUD chip** + **Visual A/B range on seekbar** + `B` | Visible on timeline and controllable without blocking the seekbar. |
| **Sleep Timer** | Bottom of `Settings → Playback` with zero HUD visibility | **Video right-click menu → Sleep Timer** + **Clickable `[SLEEP 14M]` chip on HUD Row 1 when active** | Users see when a timer is running and can cancel in 1 click. |
| **Rotation (`-90° / +90°`)** | `Settings → Video & Audio` (despite resetting on file change & excluded from export) | **Video right-click menu → Rotate 90° CW / CCW** + **Clickable `[90°]` chip on HUD Row 1 when rotated** (click resets to `0°`) | Clearly communicates temporary viewing orientation. |
| **Always On Top / Pin** (`Ctrl+P`) | `Settings → Window & Input` (session-only toggle mixed with persistent settings) | **Dedicated Pin icon button beside PiP on HUD Row 1** (lights up when pinned) + **Video right-click menu** + `Ctrl+P` | Live window state just like PiP and Fullscreen. |
| **Subtitle Style & Languages** | Hidden at bottom of `Tracks (CC)` popover | **`Settings → Subtitles`** (primary home) + **`SUBTITLE STYLE…`** shortcut link at bottom of `Tracks` popover | Global preferences belong in Settings, with a 1-click bridge from Tracks. |
| **Audio & Subtitles Tracks** (`Ctrl+T`) | Bottom bar CC icon + duplicate dead-end button in `Settings → Video & Audio` | **Bottom bar CC icon** + **Video right-click menu** + `Ctrl+T` *(remove duplicate from Settings)* | One clear home for per-video track switching. |
| **Quick Export Settings** | Hidden ONLY under Trim Mode `…` | **`Settings → Export`** AND **Trim Mode `…` (`TRIM TOOLS`)** | Discoverable from Settings AND right where you trim. |
| **Loop File** (`L`) | `Settings → Playback` with no HUD state | **`Settings → Playback`** + **Video right-click menu** + **Clickable `[LOOP]` chip on HUD Row 1 when active** + `L` | Never wonder why a clip keeps repeating. |
| **Save Frame / Copy Frame** | Camera icon: hidden right-click to save PNG | **Camera icon opens crisp 3-item popover** (`Copy Frame`, `Save Beside Video`, `Save to Folder…`) OR split chevron `▾` | Eliminates hidden right-click anti-pattern; shortcuts `Ctrl+C` / `S` remain instant. |

### 5.2 Add a Video Right-Click Context Menu (`ActivePopover::ContextMenu`)

Right-clicking anywhere on the video surface currently does nothing. Every desktop media player user expects a right-click menu for per-video actions.

- **Dimensions & Placement:** `236 px` wide, sharp `0 px` `BG_RAISED` (`#101014`) panel with `1 px` `LINE_STRONG` border, `6 px` inner padding, anchored at the right-click cursor position and clamped inside `screen.shrink(8.0)`.
- **Behavior:** Clicking any action executes it and closes the menu (except inline toggles like `Loop File` or `Rotate 90°`, or close cleanly with OSD confirmation pill). Clicking outside or pressing `Esc` closes it.
- **Structure:**

```text
+---------------------------------------+
|  Play / Pause                [SPACE]  |
|  Go to Position…            [CTRL+G]  |
|  Chapters (8) ›                  [C]  |  (only when chapters exist)
|  Undo Seek          [CTRL+BACKSPACE]  |  (only when seek_origin exists)
| ------------------------------------- |
|  Loop File                     [OFF]  |
|  A–B Repeat                  [SET A]  |
|  Sleep Timer                   [OFF]  |  (submenu or cycles Off/15/30/60/90m)
| ------------------------------------- |
|  Video Fit                     [FIT]  |  (cycles Fit / Fill / 1:1)
|  Rotate 90° CW                  [0°]  |  (right-click or second row for CCW)
|  Pin Window (On Top)        [CTRL+P]  |
|  Picture in Picture              [P]  |
| ------------------------------------- |
|  Audio & Subtitles…         [CTRL+T]  |
|  Copy Frame                 [CTRL+C]  |
|  Save Frame as PNG…              [S]  |
| ------------------------------------- |
|  Open File…                 [CTRL+O]  |
|  Reveal in Folder           [CTRL+R]  |
|  Media Info & Diagnostics   [CTRL+I]  |
|  Settings…                  [CTRL+,]  |
+---------------------------------------+
```

*(Note: Keep right-side shortcut labels in `INK_FAINT` `10.5 px` mono and action names in `INK_PRIMARY` `12 px` Inter sans — this passively teaches every shortcut in the app!)*

---

## 6. Playback HUD, Seekbar, Popovers & Direct Controls Overhaul

### 6.1 Playback Bar Row 1 (Metadata & Status Chips)

Current layout (`hud.rs:76-180`, `ui.rs:1675-1854`):
```text
SAMPLE CLIP.MP4 [Trash]                    [A-B] [JOBS 2] [Cam] [PiP] [1 / 12]
```

**Overhauled layout:**
```text
SAMPLE CLIP.MP4   [LOOP] [A–B] [90°] [SLEEP 14M]   [JOBS 2] [CH 2/8 ▾] [Cam] [Pin] [PiP] [1 / 12 ▾]
```

**Specific Required Changes:**

1. **Make Folder Counter (`1 / 12`) visibly clickable (`hud.rs:79-99`):**
   - Append a crisp `▾` chevron (`1 / 12 ▾`), pad `8 px` horizontally, and paint a subtle `1 px` `LINE_SOLID` outline on idle (or `BG_SUNKEN` chip) that inverts cleanly on hover/active — unmistakable as a folder-list dropdown.
2. **Relocate Trash icon away from Rename (`ui.rs:1817-1853`):**
   - Placing Delete `20 px` beside the clickable Rename filename invites accidental clicks. Move Delete to the **Video right-click menu** (red-tinted hover row `Move to Recycle Bin… [DEL]`) + `Delete` key. *(If you strongly want a toolbar button, place it at least `16 px` away behind a vertical hairline — never right next to the filename.)*
3. **Inline Filename Rename Auto-Select (`ui.rs:1721-1743`):**
   - Currently opening rename places the caret at the end without selecting the text. Copy the exact `CCursorRange::two(0, len)` select-all logic already used in `trim_spec` (`ui.rs:1608-1613`) when `state.title_edit_just_opened` is true, so typing immediately replaces the stem just like Windows Explorer / macOS Finder.
4. **Fix Camera Icon Hidden Right-Click (`hud.rs:124-161`):**
   - Clicking the Camera icon opens a crisp `204 px` popover anchored directly above the camera icon:
     1. `COPY FRAME` `[CTRL+C]`
     2. `SAVE PNG BESIDE VIDEO` `[S]`
     3. `SAVE PNG TO FOLDER…`
   - *(Right-clicking the camera can still open the same menu; keyboard `Ctrl+C` and `S` remain instant 1-press actions with an on-screen confirmation pill!)*
5. **Add Dedicated Pin Window Icon Button beside PiP (`hud.rs:102`):**
   - `24 × 22 px` pixel-art pin icon (`icons::paint_pin`) next to `paint_pip`.
   - Active state when `s.player.pinned` is true (inverted white or violet highlight) with tooltip `"PIN WINDOW ON TOP [CTRL+P]"` / `"UNPIN WINDOW [CTRL+P]"`.
6. **Clickable Active-State Chips (Only Rendered When Active):**
   - Uniform `20 px` tall chips (`BG_SUNKEN`, `1 px` `ACCENT` or `LINE_STRONG` border, `10 px` mono, `CursorIcon::PointingHand`):
     - `[LOOP]` → click turns off loop (`L`).
     - `[A…]` or `[A–B]` → click sets B or clears A–B repeat (`B`).
     - `[90°]` / `[180°]` / `[270°]` → click resets rotation to `0°`.
     - `[SLEEP 14M]` → click cancels sleep timer (tooltip: `"CLICK TO CANCEL SLEEP TIMER"`).
     - `[CH 2/8 ▾]` → shown whenever `!s.snapshot.chapters.is_empty()`; click opens `ActivePopover::Chapters` directly above the chip!
   - *Responsive rule:* When bar width is narrow (`< 560 px`), collapse secondary chips gracefully before clipping the filename (`min_title_w = 100 px`).

### 6.2 Playback Bar Row 2 (Seekbar) — Missing Visual Features

1. **Draw A–B Repeat Range Directly on the Seekbar (`ui.rs:2290-2327`):**
   - **Critical gap found in audit:** `draw_artcraft_seekbar` currently **never paints `state.player.repeat`**! Users have no visual cue where A or B are on the timeline.
   - *Fix:*
     - When `repeat[0] = Some(a)` and `repeat[1] = None`: draw a `2 px` tall violet (`ACCENT`) bracket marker (`10 px` high) at `x_a`.
     - When `repeat = [Some(a), Some(b)]`: paint a violet (`with_alpha(ACCENT, 0.45)`) highlight span from `x_a` to `x_b` over the track + `2 px` solid `ACCENT` end-ticks (`10 px` high) at both `x_a` and `x_b`!
2. **Make Elapsed Timestamp (`00:04`) Clickable for `Go To Position` (`ui.rs:2244-2250`):**
   - Hovering `00:04` brightens to `INK_STRONG`, sweeps the subtle ArtCraft underline (`underline_text`), and shows tooltip `"GO TO POSITION [CTRL+G]"`.
   - Clicking opens `ActivePopover::Position` anchored directly above the left timestamp!
   - Add matching hover tooltip on the right timestamp (`00:13`): `"SHOW REMAINING TIME"` / `"SHOW TOTAL DURATION"`.
3. **Improve Chapter Marker Visibility (`ui.rs:2308-2317`):**
   - Currently `1 px` `#060607` ticks are invisible against the dark track. Draw `2 px` gaps in the filled bar AND subtle `1 px` `INK_MUTED` ticks extending `2 px` above and below the bar so chapters are actually visible before hovering.

### 6.3 Playback Bar Row 3 — Volume Boost Clarity

- When `s.settings.preferences.boost` is ON (`ui.rs:2013-2049`):
  - Draw a crisp `1 px` vertical unity tick (`8 px` tall, `INK_MUTED`) at exact `50%` of the volume track (marking normal `100%` volume).
  - Paint the bar fill from `0%–100%` in `INK_STRONG` (`#FFFFFF`), and any fill **above `100%`** in `ACCENT` (`#9333EA`)!
  - Tooltip reads `"100%"` normally and `"160% BOOST"` above `100%`.

### 6.4 Fix Popover Anchoring, Speed Fine-Stepper & Tracks Polish

1. **Anchor Every Popover to Its Own Trigger Button (`ui.rs:3223-3229`):**
   - Store `pub trigger_rect: Option<Rect>` in `Player`.
   - Every toolbar popover (`Speed`, `Tracks`, `Folder`, `Chapters`, `Position`, `Frame`, `Queue`, `Cuts`, `Ranges`, `Quick`) anchors horizontally centered on `trigger_rect` (clamped inside `screen.shrink(12.0)`), sitting `8 px` cleanly above the bar.
   - Never teleport Camera / Jobs / Chapters / Go-To popovers to the far right edge!
2. **Speed Popover Fine Stepper (`ui.rs:3275-3385`):**
   - Keyboard `[` and `]` step speed by `0.1×` (e.g., `1.10X`), which leaves all 8 cells of the 4×2 grid unselected.
   - Add a `28 px` fine-control strip right below the 4×2 grid:
     ```text
     [  −0.1  ]  [   1.10X   ]  [  +0.1  ]
     ```
     Clicking the middle readout resets to `1.0X` (dimmed when already `1.0X`).
3. **Tracks (Audio & Subtitles) Popover Cleanup (`ui.rs:3386-3505`):**
   - **Conditional delays:** Only render `AUDIO DELAY` when `audio_count > 0`, and only render `SUB DELAY` when `any_sub` is true! (Hides useless controls when subtitles are OFF or media is silent.)
   - **External subtitle badge:** Show a subtle `EXT` tag on right side of any external/dropped subtitle row (`t.external`).
   - **Drag-drop hint:** Add a faint `10.5 px` helper line beneath `LOAD SUBTITLE FILE`: `"Or drop .srt / .ass / .vtt onto the video"`.
   - **Bridge to Settings:** Clicking `SUBTITLE STYLE & LANGUAGES…` closes `Tracks` and calls `s.open_settings(Some(SettingsCategory::Subtitles))`!

### 6.5 Clamp Edge-Arrow Filename Tooltips (`ui.rs:969, 1024`)

- `paint_artcraft_tooltip_alpha` uses `layout_no_wrap` with no width limit, so a 90-character next-file name can span half the window. Clamp edge-arrow tooltip text to `(screen.width() * 0.35).clamp(140.0, 260.0)` with clean ellipsis truncation.

---

## 7. Trim Mode, Saved Ranges, Quick Export & Queue Overhaul

### 7.1 Clarify `QUICK EXPORT` vs `EXPORT` (`hud.rs:182-262`, `ui.rs:2544-2610`)

- **Unify naming of `…` (`cut_actions`):** Call it **`TRIM TOOLS`** everywhere (tooltip: `"TRIM TOOLS: RANGES, ZOOM, QUEUE [CTRL+U]"`).
- **Self-explanatory `QUICK EXPORT`:**
  - When unconfigured: label button `SET UP QUICK…` (or `QUICK EXPORT…`) with tooltip `"SET UP ONE-CLICK EXPORT PRESET [CTRL+SHIFT+E]"`.
  - When configured: tooltip dynamically summarizes the active preset, e.g.:  
    `"QUICK EXPORT → NATIVE, BESIDE VIDEO [CTRL+SHIFT+E]"` or `"QUICK EXPORT → 10 MB MP4, CLIPS/ [CTRL+SHIFT+E]"`.
  - On first-time Quick Export Setup (`forms.rs:478-497`), offer **`SAVE & EXPORT NOW`** (primary) beside **`SAVE`** (secondary) when valid so completing setup immediately rewards the user instead of dead-ending on a disabled `"SAVED"` button!
- **`EXPORT` button tooltip:** `"EXPORT WITH OPTIONS (MP4 / GIF) [CTRL+E]"`.

### 7.2 Expose Hidden Trim Power-Features

1. **Undo / Redo & Zoom Affordances:**
   - Add `UNDO TRIM [CTRL+Z]` and `REDO TRIM [CTRL+Y]` (disabled when stacks are empty) inside `TRIM TOOLS` — and when bar width `>= 680 px`, show compact `↶` / `↷` icon buttons right next to `SET IN` / `SET OUT`!
   - When zoomed (`s.cuts.viewport.is_some()`), display a clickable **`[2.4× · RESET]`** chip on Trim Row 1 (clicking restores full timeline immediately without hunting for `Shift+R` or `… → FULL TIMELINE`).
   - Show a helpful tooltip when hovering the empty trim track: `"DRAG HANDLES TO TRIM  ·  CTRL+SCROLL TO ZOOM  ·  SHIFT+SCROLL TO PAN"`.
2. **Editable `IN` / `OUT` Timestamps (`ui.rs:1552-1636`):**
   - Add hover tooltips: `"CLICK TO TYPE TIMESTAMP (E.G. 01:23.500)"`.
   - When focused, paint a crisp `1 px` `ACCENT` box around the text field (`BG_SUNKEN` fill) so active text entry looks consistent with every other input in `vide`.
3. **Saved Ranges Improvements (`menus.rs:467-545`):**
   - **Show timestamps instead of raw frame numbers!** Replace `#120 – #480` (`menus.rs:500`) with human-readable **`00:04.000 – 00:16.000`** (keep frame count or indices in hover tooltip!).
   - **Add an empty state** when `s.cuts.ranges.is_empty()`: *"Save multiple cuts from this video to jump between them or batch-export them together."*
   - **Visualize Saved Ranges on the Trim Timeline:** Paint subtle `2 px` muted top-edge brackets (`INK_MUTED`) along the top border of `track_rect` for each saved range so users can spatially see all their saved cuts at once!
4. **Clickable Naming Token Chips in Quick Export (`forms.rs:405-415`):**
   - Replace the hidden 750 ms tooltip on `FILE NAME` with a compact row of clickable `20 px` token chips right beneath the input:
     ```text
     [+{name}]  [+{index:03}]  [+{in}]  [+{out}]  [+{date}]  [+{time}]
     ```
     Clicking any chip inserts that token at the end of `q.pattern` and updates the live filename preview immediately.

### 7.3 Export Clip Modal Plain-Language Upgrade (`ui.rs:3612-3985`)

- **`SNAP FOR COPY` (`ui.rs:3776`):** Relabel to **`SNAP TO LOSSLESS KEYFRAMES  (IN +0.13S  /  OUT -0.40S)`** with tooltip: *"Moves IN/OUT slightly to the nearest keyframes so the clip exports instantly with zero quality loss."*
- **`METHOD` row (`ui.rs:3759`):** Lead with plain English, keep codec/GOP reason in tooltip:
  - Stream Copy → `LOSSLESS COPY (INSTANT)`
  - Edit List → `LOSSLESS COPY (HIDDEN FRAMES)`
  - Smart Render → `SMART RENDER (LOSSLESS MIDDLE)`
  - Full Re-encode → `FULL RE-ENCODE (EXACT FRAME CUT)` *(tooltip shows exact reason, e.g. `"Selection starts/ends inside one keyframe group (GOP)."`)*

### 7.4 Export Queue Bugs & Improvements (`menus.rs:547-698`)

1. **Fix `0 PENDING` Header Bug (`menus.rs:548`):**
   - Currently displays `0 PENDING` while a job is actively encoding!
   - Fix dynamically:
     - Active + waiting: `"EXPORT QUEUE  ·  1 RUNNING, 2 QUEUED"`
     - Active only: `"EXPORT QUEUE  ·  1 RUNNING"`
     - Completed only: `"EXPORT QUEUE  ·  3 DONE"`
     - Empty: `"EXPORT QUEUE"`
2. **Fix Unstable `COPY FILE` Button ID (`menus.rs:661`):**
   - Change `&format!("job{i}{label}")` to stable semantic IDs (`job{i}_copy`, `job{i}_reveal`, `job{i}_retry`, `job{i}_dismiss`) so hovering doesn't break when `"COPY FILE"` switches to `"COPIED"`.
3. **Add `CLEAR COMPLETED` Action:**
   - Show a compact `[ CLEAR DONE ]` button in the queue header whenever at least 1 succeeded job is in `s.queue.results`, so batch exporters don't have to click `DISMISS` 10 times.

---

## 8. Landing Screen, Audio View, Drag-Drop Overlay, Diagnostics & Delete

### 8.1 Start / Landing Screen (`crates/vide/src/ui.rs:585-742`)

1. **Add Settings & Shortcuts Access:** Add a subtle bottom footer strip (separated by `1 px` `LINE_SOLID`) on the landing card with two flat ghost buttons: `[ ⚙ SETTINGS  CTRL+, ]` and `[ ? SHORTCUTS ]`.
2. **Fix `artcraft_numbered_row` (`ui.rs:722`):** Pass `format!("{:02}", idx + 1)` (`01`, `02`, `03`...) instead of `"–"`, and render the **parent folder name** in `INK_FAINT` on the right (plus full path tooltip) so duplicate filenames across folders are distinguishable.

### 8.2 Audio-Only Playback Canvas (`crates/vide/src/ui.rs:318-324`)

- Right now audio files float the `vide` logo alone in a dark void.
- Enhance by rendering a subtle, centered **Audio Spec Strip** `24 px` below the logo (`INK_PRIMARY` filename stem in `14 px` Inter + `INK_MUTED` `11 px` mono spec line: `FLAC  ·  48 KHZ  ·  2 CH  ·  1,411 KB/S`) so audio playback looks intentional and informative.

### 8.3 Add Drag-and-Drop Visual Overlay (`crates/vide/src/main.rs`)

- **Gap found in audit:** `main.rs` handles `WindowEvent::DroppedFile` (`main.rs:1415`) but never handles `WindowEvent::HoveredFile` or `WindowEvent::HoveredFileCancelled`.
- **Required Fix:**
  - Track `state.drag_hover_kind: Option<DragHoverKind>` (`Media` vs `Subtitle`, detected by file extension `.srt/.ass/.ssa/.vtt/.sub`) and animate `drag_hover_alpha` (`120 ms ease_out_cubic`).
  - While hovering a dragged file over the window, paint a full-window ArtCraft overlay (`rgba(6, 6, 7, 175)`, inset `16 px` dashed or `1 px` `ACCENT` frame) with a centered crisp badge:
    - Subtitle file while video active: **`DROP TO ATTACH SUBTITLES`**
    - Video/audio/folder file: **`DROP TO OPEN IN VIDE`**

### 8.4 Media Info & Diagnostics Modal (`crates/vide/src/ui/diagnostics.rs`)

- **Fix Oversized `24 px` Typography (`diagnostics.rs:19`):** Replace `(screen.width() / 80.).clamp(15., 24.)` with the fixed ArtCraft typography scale:
  - Header: `T_SHEET_TITLE` (`16 px` mono) — title **`MEDIA INFO & DIAGNOSTICS`**
  - Section headers: `10.5 px` mono uppercase (`INK_FAINT`) with full-width hairline rule
  - Keys: `11.0 px` mono (`INK_MUTED`, fixed `150 px` column)
  - Values: `12.5 px` Inter sans (`INK_STRONG`)
- **Center the modal** (`min(640 px, screen.width - 48)` × `min(500 px, screen.height - 64)`) with darkened backdrop (matching Settings and Export Clip) so it feels like part of the same app.

### 8.5 Folder Playlist Popover (`crates/vide/src/ui/menus.rs:113-232`)

- Add **`Up` / `Down` arrow key navigation** through `folder_matches` while the search field is focused (`Enter` opens the highlighted match, `Esc` clears search then closes).
- Show live match count (`3 / 24`) on the right of `01 / FOLDER`.
- Add a clean `36 px` footer with `[ OPEN FILE… ]` and `[ REVEAL FOLDER ]` buttons.

### 8.6 Delete Confirmation Popover (`crates/vide/src/ui.rs:3523-3581`)

- Add explicit 2-line context above `[CANCEL [ESC]]` and `[MOVE TO BIN [ENTER]]`:
  ```text
  MOVE TO RECYCLE BIN?        (or "MOVE TO TRASH?" on macOS/Linux)
  SAMPLE_CLIP_FINAL.MP4
  [ CANCEL  [ESC] ]   [ MOVE TO BIN  [ENTER] ]
  ```

### 8.7 Compact / Picture-in-Picture Mode (`crates/vide/src/ui/hud.rs:375-428`)

- Add tooltips (`380 ms`) to `mini_play`, `mini_mute`, and `mini_return` (`RETURN TO PLAYER [P / ESC]`).
- Keep the thin `2 px` bottom progress line visible when compact controls auto-hide.

---

## 9. Animations, Transitions & Motion Engineering Spec

### 9.1 Replace `smoothstep` With Directional Easing (`ui.rs:89`, `state.rs`)

`smoothstep` (`3t² - 2t³`) has zero velocity at `t = 0`, making clicks feel sluggish on Frames 1–3. Replace with:

```rust
/// Fast start, silky settle. Use for ALL opens, reveals, slides-in, and switch motion.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Crisp micro-deceleration. Use for hover fills, tooltips, and exits.
#[inline]
pub fn ease_out_quad(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv
}

/// Use ONLY for two-state container morphs (Playback bar <-> Trim bar height).
#[inline]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}
```

### 9.2 Fix All 6 Specific Animation Bugs Found

1. **Popover 230 ms Double-Blink (`state.rs:2224-2238`):**
   - Moving Settings to the two-pane modal removes all Settings page-switching blinks.
   - For remaining popover-to-popover transitions (e.g., `Cuts → Ranges` or `Cuts → Queue`), keep the outer popover frame open (`popover_t = 1.0`) and animate only `popover_content_t` (`0 → 1` over **`95 ms` `ease_out_cubic`** + `4 px` settle). Only animate `popover_t → 0` when dismissing to `ActivePopover::None` or switching to a popover on a **different** trigger button (and use fast `85 ms` exit when switching triggers).
2. **Trim Bar Morph 50% Empty-Box Flash (`ui.rs:1252-1284`):**
   - Overlap the cross-fade windows and give opposing directional motion:
     ```rust
     let normal_a = ease_out_quad(((0.58 - trim_anim) / 0.58).clamp(0.0, 1.0));
     let trim_a   = ease_out_quad(((trim_anim - 0.34) / 0.66).clamp(0.0, 1.0));
     let normal_shift_y = (1.0 - normal_a) * 4.0;
     let trim_shift_y   = (1.0 - trim_a) * -4.0;
     ```
   - Disable interaction on whichever child has opacity `< 0.5`.
3. **Seekbar & Trim Handle Thumbnails Snap in `0 ms` (`ui.rs:2335, 3117`):**
   - Use **`85 ms` `ease_out_cubic`** fade-in (`+3 px` upward settle) and **`95 ms` `ease_out_quad`** fade-out. Track pointer X 1:1 while actively scrubbing (zero lag).
4. **Tooltip Delay Is `750 ms` (`ui.rs:1126` vs dead `0.42` at `ui.rs:262`):**
   - Lower cold dwell delay to **`380 ms`**.
   - Implement **Tooltip Warm-Handoff**: record `last_tip_visible_at: Instant` in `ctx.data`. If any tooltip was shown within the last **`300 ms`**, reduce delay on the newly hovered icon to **`80 ms`**. Casual passes stay clutter-free; scanning toolbar icons becomes effortless.
5. **Export Tab Switch Hard-Cut (`ui.rs:3717-3726`):**
   - Use **`105 ms` `ease_out_cubic`** fade + `4 px` vertical settle, and animate `artcraft_segmented_strip`'s sliding white indicator (`ui.rs:4439`) with `ease_out_cubic` over **`135 ms`**.
6. **`cut_actions` (`…`) Double-Painted Hover (`hud.rs:207-228`):**
   - Consolidate into one bordered icon button helper with a single `active: bool` state and single hover animation ID.

### 9.3 Add Transient On-Screen Action Pill (Hidden-HUD Shortcut Feedback)

When the HUD is hidden (or for actions without visible canvas changes), display a sleek, non-interactive ArtCraft pill (`28 px` tall, `BG_RAISED` at 92% alpha, `1 px` `LINE_STRONG` border, `2 px` `ACCENT` left bar, `11 px` mono uppercase) at **top-center (`y = 20 px`, or `y = 62 px` if a Toast is visible)**:

- **Triggers:**
  - `Hold Space` → persistent **`2.0×  HOLD`** pill while Space is held; fades out `120 ms` on release!
  - Volume Up/Down / Mute → **`VOLUME  85%`**, **`VOLUME  140%  BOOST`**, **`MUTED`** (updates in-place with an inline `48 × 3 px` mini bar!).
  - Speed `[` / `]` / `Backspace` → **`SPEED  1.25×`**, **`SPEED  1.0×`**.
  - Loop / A–B / Fit / Rotate / Pin → **`LOOP  ON`**, **`A  01:12`**, **`A–B  01:12 – 01:28`**, **`FIT  FILL`**, **`ROTATED  90°`**, **`PINNED`**.
  - Copy / Save → **`FRAME COPIED`**, **`FRAME SAVED`**, **`TIMESTAMP COPIED`**.
- **Timing:** `90 ms` `ease_out_cubic` in (`+4 px`), `900 ms` hold (reset on repeat key press), `140 ms` `ease_out_quad` out.

### 9.4 Master Motion Timing Reference Table

| Surface / Interaction | Enter | Exit | Curve | Travel |
|---|---|---|---|---|
| Button / Row / Icon Hover | `100 ms` | `120 ms` | `ease_out_quad` | `0 px` |
| 0px Sliding Switch & Segmented Pill | `135 ms` | `135 ms` | `ease_out_cubic` | horizontal track |
| Tooltip (cold / warm handoff) | `380 ms` (`80 ms` warm) + `100 ms` fade | `75 ms` | `ease_out_quad` | `3 px` vertical |
| Seekbar / Trim Hover Thumbnail | `85 ms` | `95 ms` | `ease_out_cubic` | `3 px` vertical |
| Toolbar Popover Open / Close | `125 ms` | `90 ms` | `ease_out_cubic` / `ease_out_quad` | `6 px` vertical |
| Modal Open / Close (Settings, Export, Info) | `145 ms` | `105 ms` | `ease_out_cubic` / `ease_out_quad` | `8 px` vertical |
| Tab / Category Switch (inside modal) | `105 ms` | instant swap | `ease_out_cubic` | `4 px` vertical |
| Bottom HUD Auto-Show / Auto-Hide | `125 ms` | `155 ms` | `ease_out_cubic` / `ease_out_quad` | `8 px` vertical |
| Playback ↔ Trim Bar Morph | `175 ms` | `175 ms` | `ease_in_out_cubic` | height + overlapped ±4 px |
| Action Feedback Pill (OSD) | `90 ms` | `140 ms` | `ease_out_cubic` / `ease_out_quad` | `4 px` vertical |
| Drag-and-Drop Overlay | `110 ms` | `95 ms` | `ease_out_cubic` | `0 px` |
| Toast Banner | `130 ms` | `180 ms` | `ease_out_cubic` / `ease_out_quad` | `6 px` vertical |

---

## 10. Component Spec: 0px Sliding Switch, States, Typography & Copy

### 10.1 Official Toggle Component: Sharp `0px` Architectural Sliding Switch (Option 2)

Replaces the current `ON`/`OFF` text pill (`artcraft_mono_toggle_row` at `ui.rs:4718-4779`), eliminating both the white OFF-hover bug and the need to read text on every row.

#### Exact Geometry
- **Track:** `38 × 20 px`, sharp `0 px` corners, `1 px` inside stroke.
- **Thumb:** `12 × 12 px` sharp square, centered vertically (`4 px` top/bottom margin, `4 px` left/right inset).
- **Travel:** `x_left = track.min.x + 4.0` (`OFF`) → `x_right = track.max.x - 16.0` (`ON`), total travel = `18.0 px`.
- **Micro-affordance on hover:** When hovering an `OFF` row, nudge the thumb `+1.5 px` toward the right (`ON` side) and brighten it — subtly inviting the click without ever looking turned ON!

#### Exact Visual State Table

| State | Track Fill | `1 px` Track Border | `12×12` Square Thumb | Row Title Text |
|---|---|---|---|---|
| **OFF (Idle)** | `BG_SUNKEN` `#060607` | `LINE_SOLID` `#2C2C30` | `INK_FAINT` `#86868A` (left) | `INK_PRIMARY` `#F2F1EE` |
| **OFF (Hover)** | `BG_HOVER` `#1F1F24` | `LINE_STRONG` `#54545A` | `INK_STRONG` `#FFFFFF` (left `+1.5 px`) | `INK_STRONG` `#FFFFFF` |
| **ON (Idle)** | `INVERT_BG` `#F6F6F4` | `INVERT_BG` `#F6F6F4` | `INVERT_FG` `#0B0B0C` (right) | `INK_PRIMARY` `#F2F1EE` |
| **ON (Hover)** | `INVERT_BG_HOVER` `#CECDCA` | `INVERT_BG_HOVER` `#CECDCA` | `INVERT_FG` `#0B0B0C` (right `-1.0 px`) | `INK_STRONG` `#FFFFFF` |
| **Keyboard Focused** | *(same as Idle/Hover)* | **`ACCENT` `#9333EA`** | *(same as Idle/Hover)* | `INK_STRONG` `#FFFFFF` |

#### Reference Rust Implementation (`artcraft_toggle_row`)

```rust
/// Architectural 0px sliding switch row with optional Inter helper description.
/// Entire row is clickable with subtle hover lift and crisp 135 ms ease-out slide.
pub(super) fn artcraft_toggle_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    description: Option<&str>,
    total_w: f32,
    value: &mut bool,
) -> bool {
    let switch_w = 38.0;
    let switch_h = 20.0;
    let pad_x = 8.0;
    let pad_y = 7.0;
    let text_w = (total_w - switch_w - pad_x * 2.0 - 16.0).max(80.0);

    let title_galley = ui
        .painter()
        .layout(title.to_owned(), sans(T_BODY), INK_PRIMARY, text_w);
    let desc_galley = description.map(|d| {
        ui.painter()
            .layout(d.to_owned(), sans(11.5), INK_MUTED, text_w)
    });

    let text_h = title_galley.size().y
        + desc_galley.as_ref().map_or(0.0, |g| 3.0 + g.size().y);
    let row_h = (text_h + pad_y * 2.0).max(34.0);

    let (row_rect, resp) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.gained_focus() && !resp.is_pointer_button_down_on() {
        resp.scroll_to_me(None);
    }

    let mut changed = false;
    if resp.clicked() {
        *value = !*value;
        changed = true;
    }

    let ctx = ui.ctx();
    let ht = ease_out_quad(ctx.animate_bool_with_time(
        Id::new(("sw_hover", id_salt)),
        resp.hovered() || resp.has_focus(),
        0.10,
    ));
    let on_t = ease_out_cubic(ctx.animate_bool_with_time(
        Id::new(("sw_state", id_salt)),
        *value,
        0.135,
    ));

    let p = ui.painter();

    // Subtle full-row hover backdrop so click target boundaries are unmistakable
    if ht > 0.01 {
        p.rect_filled(row_rect, 0.0, with_alpha(BG_HOVER, ht * 0.65));
    }

    // Title + description (Inter Regular sentence case)
    let text_top = row_rect.center().y - text_h * 0.5;
    let title_col = lerp_color(INK_PRIMARY, INK_STRONG, ht);
    p.galley(pos2(row_rect.min.x + pad_x, text_top), title_galley.clone(), title_col);
    if let Some(dg) = desc_galley {
        p.galley(
            pos2(row_rect.min.x + pad_x, text_top + title_galley.size().y + 3.0),
            dg,
            INK_MUTED,
        );
    }

    // 38x20 architectural 0px sliding switch track
    let track = Rect::from_min_size(
        pos2(row_rect.max.x - pad_x - switch_w, row_rect.center().y - switch_h * 0.5),
        vec2(switch_w, switch_h),
    );
    let off_fill = lerp_color(BG_SUNKEN, BG_HOVER, ht);
    let on_fill = lerp_color(INVERT_BG, INVERT_BG_HOVER, ht);
    let track_fill = lerp_color(off_fill, on_fill, on_t);

    let off_border = lerp_color(LINE_SOLID, LINE_STRONG, ht);
    let track_border = if resp.has_focus() {
        ACCENT
    } else {
        lerp_color(off_border, on_fill, on_t)
    };

    p.rect_filled(track, 0.0, track_fill);
    p.rect_stroke(track, 0.0, Stroke::new(1.0, track_border), StrokeKind::Inside);

    // 12x12 sharp square thumb with subtle hover nudge
    let thumb_size = 12.0;
    let x_off = track.min.x + 4.0 + ht * 1.5;
    let x_on = track.max.x - 4.0 - thumb_size - ht * 1.0;
    let thumb_x = x_off + (x_on - x_off) * on_t;
    let thumb = Rect::from_min_size(
        pos2(thumb_x, track.center().y - thumb_size * 0.5),
        vec2(thumb_size, thumb_size),
    );
    let off_thumb = lerp_color(INK_FAINT, INK_STRONG, ht);
    let thumb_col = lerp_color(off_thumb, INVERT_FG, on_t);
    p.rect_filled(thumb, 0.0, thumb_col);

    changed
}
```

### 10.2 Separate Keyboard Focus From Selected State (`menus.rs:42-48`)

- **Selected / Active item:** `2 px` violet left bar (`ACCENT`) + `BG_HOVER` fill (or `INVERT_BG` for selection lists).
- **Keyboard Focused item:** Full `1 px` inside border in `ACCENT` (`#9333EA`) around the entire control rect. Never use `if selected || resp.has_focus()` to paint the same indicator!

### 10.3 Typography Hierarchy & Contrast Fix

1. **Font Rule:**
   - **JetBrains Mono ALL-CAPS (`10.5–11 px`)** → ONLY for section eyebrows (`01 / PLAYBACK`, `BEHAVIOR`), short buttons/segments (`≤ 3` words: `EXPORT`, `FIT`, `5S`, `SAVE`), timestamps, numbers, and shortcut badges.
   - **Inter Regular Sentence Case (`13 px` primary, `11.5 px` helper)** → ALL setting titles, helper descriptions, menu descriptions, warning callouts, error messages, and delete confirmation copy.
2. **Bump `INK_FAINT` Contrast (`crates/vide/src/ui.rs:34`):**
   - Change `Color32::from_rgb(106, 106, 108)` (`~3.8:1` on `#101014`, fails WCAG AA) → **`Color32::from_rgb(134, 134, 138)`** (`~5.7:1`, crisp and readable while still clearly subordinate to `INK_MUTED` and `INK_PRIMARY`).

### 10.4 Plain-English Copy Rewrite Table

| Current UI Copy | Recommended Copy |
|---|---|
| `PROGRESS WHEN CONTROLS HIDE` | **Show thin progress bar when controls hide** |
| `CLICK VIDEO TO PLAY / PAUSE` | **Single-click on video:** `[ HIDE CONTROLS \| PLAY / PAUSE ]` |
| `SCROLL TO SEEK INSTEAD OF VOLUME` | **Mouse wheel action:** `[ VOLUME \| SEEK ]` |
| `WRAP FOLDER NAVIGATION` | **Loop folder at start and end** |
| `VOLUME BOOST TO 200% + LIMITER` | **Volume boost up to 200%** *(helper: "With peak protection to prevent clipping.")* |
| `MP4/MOV: EXACT CUT BY HIDING FRAMES` | **Exact cut via MP4/MOV edit list** *(+ inline warning callout about hidden footage)* |
| `CPU ENCODING (SLOWER / BETTER QUALITY)` | **Prefer CPU encoding** *(helper: "Slower, higher-quality software encoding when re-encoding is needed.")* |
| `BASE` (subtitle position) | **`BOTTOM`** (`[ TOP \| RAISED \| BOTTOM ]`) |
| `QUICK EXPORT SETTINGS & QUEUE` (`…` tip) | **`TRIM TOOLS: RANGES, ZOOM, QUEUE`** |
| `SNAP FOR COPY / IN +0.125S OUT -0.400S` | **`SNAP TO LOSSLESS KEYFRAMES (IN +0.13S / OUT -0.40S)`** |
| `MEDIA INFORMATION` + `DIAGNOSTICS` | **`MEDIA INFO & DIAGNOSTICS`** (unified everywhere) |
| `0 PENDING` (while encoding!) | **`1 RUNNING` / `1 RUNNING, 2 QUEUED`** |

---

## 11. Keyboard Ergonomics, Edge Cases & Code Bugs Found

1. **Replace hardcoded text-field allowlist in `input.rs:138-149` with `egui_ctx.wants_keyboard_input()`:**
   - Currently `input.rs` hardcodes `["pattern", "language", "quick-mb", "search_folder", "goto", "range_name"]`. Any new text field (Settings search, Shortcuts filter) would leak keystrokes to player shortcuts if forgotten. Using `rt.egui_ctx.wants_keyboard_input()` fixes this permanently.
2. **Block player shortcuts while Settings modal or Diagnostics modal is open (`input.rs:176`):**
   - Currently pressing `Backspace` inside Settings silently resets playback speed to `1.0×`! Mirror the `if s.save_sheet_open || s.sheet_alpha > 0.01 { return; }` guard for `s.settings_open || s.settings_alpha > 0.01` (allowing only `Esc`, `Ctrl+,` toggle, and `Ctrl+F` search focus).
3. **Layered `Esc` dismissal (`input.rs:150-175`):**
   - Step back / clear search / cancel remapping before dismissing the modal or popover.
4. **Fix toolbar icon active states:**
   - Settings gear: `set_active = state.settings_open` (no longer breaks on child pages!).
   - Audio & Subtitles icon (`ui.rs:2108`): `sub_active = matches!(state.active_popover, ActivePopover::Tracks | ActivePopover::Subtitles)`.
5. **Clear Recent Files state (`settings.rs:243`):** Disable when `s.recent_files.is_empty()` and show inline `CLEARED` feedback.
6. **Reveal in Folder feedback (`settings.rs:206`):** Close menu/context menu on click so users know the action fired.

---

## 12. Implementation Architecture & Test Migration Notes

### 12.1 Recommended Module Split

Keep `crates/vide/src/ui/` clean and modular as you build the overhaul:

- `crates/vide/src/ui/theme.rs` — Colors, typography helpers, `ease_out_cubic` / `ease_out_quad` / `ease_in_out_cubic`, and reusable ArtCraft widgets (`artcraft_toggle_row`, `artcraft_segmented_strip`, buttons, spec table, hover tooltips with warm-handoff).
- `crates/vide/src/ui/settings.rs` — Centered two-pane Settings modal, `SettingsCategory` enum, static `SettingMeta` registry for instant search, all 7 category renderers, and categorized Shortcuts editor.
- `crates/vide/src/ui/context_menu.rs` — Video surface right-click context menu (`ActivePopover::ContextMenu`).
- `crates/vide/src/ui/osd.rs` — Transient action feedback pill (volume, mute, `2.0× HOLD`, loop, A–B, rotation, copy/save) + drag-and-drop `HoveredFile` overlay.
- `crates/vide/src/ui/hud.rs` — Playback Row 1 (active chips, clickable `1 / 12 ▾`, Pin button, Camera menu), Trim metadata, Compact PiP, hover thumbnail.
- `crates/vide/src/ui/menus.rs` — Bottom-bar popovers (Folder with arrow-key nav, Speed with fine stepper, Tracks with conditional delays, Chapters, Go To, Camera Capture, Trim Tools, Saved Ranges with timestamps, Export Queue with fixed header & `CLEAR DONE`).
- `crates/vide/src/ui/diagnostics.rs` — Centered ArtCraft `MEDIA INFO & DIAGNOSTICS` modal (`10.5–13 px` typography).

### 12.2 Existing UI Tests to Update (`crates/vide/src/ui.rs:4964-6123`)

Review and update these existing unit tests so CI stays green throughout the overhaul:

- `settings_pages_fit_above_the_bar` (`ui.rs:5280`) → Replace with `settings_modal_fits_and_keeps_stable_bounds_across_categories` (asserting desktop `700×484` two-pane AND compact `480×270` single-pane fit inside `screen`, with identical outer height across all 7 categories).
- `menu_reversal_settles_and_hidden_controls_stay_idle` (`ui.rs:5644`) → Update for `settings_open` / `settings_alpha` + verify `RepaintHint::Idle` once settled.
- `camera_pip_and_quick_export_buttons_dispatch_separately` (`ui.rs:5746`) → Update if Camera left-click opens the 3-item capture popover (and add coverage for Pin button + `Ctrl+C` / `S`).
- **Add new automated regression tests for:**
  1. Settings search matches keywords across categories (`"scroll"`, `"edit list"`, `"subtitle"`, `"quick"`).
  2. `artcraft_toggle_row` OFF-hover fill luminance stays strictly darker than ON fill luminance.
  3. Trim morph midpoint (`trim_anim = 0.5`) has `normal_a + trim_a > 0.25` (no blank flash).
  4. `Queue` header displays `"1 RUNNING"` when `active.is_some()` and `waiting.is_empty()`.
  5. `Backspace` while Settings modal is open does **not** alter `snapshot.rate`.
  6. A–B repeat paints a visible highlight segment on `draw_artcraft_seekbar`.
  7. Right-clicking the video canvas opens `ContextMenu` clamped inside `screen`.

---

## 13. Self-Test Usability Checklist (Verify Without a UX Designer)

Run through these **12 real-world scenarios** yourself (or watch someone who has never used `vide` try them with zero hints). Every task should feel effortless and take under 5 seconds:

1. **Start Screen Settings:** Launch `vide` with no file open. Open Settings from the start screen, enable *"Resume where you left off"*, and set Subtitle Size to `L`.
2. **Instant Search:** Open Settings, type `"scroll"`, `"edit list"`, `"quick"`, and `"volume"`. Confirm every matching control is immediately toggleable in place.
3. **0px Sliding Switch Scan:** Sweep the cursor slowly down a list of OFF and ON switches. Confirm OFF switches never flash bright white, subtly nudge right on hover, and glide crisply across when clicked.
4. **Zero Blink / Zero Jump:** Click rapidly across all 7 Settings categories. Confirm the outer modal and left sidebar never resize, shift, or blink.
5. **Right-Click Discovery:** Right-click the video canvas. Rotate `90°`, enable `Loop File`, and open `Media Info & Diagnostics` — confirm each active state shows a clickable chip on HUD Row 1 (`[90°]`, `[LOOP]`).
6. **A–B Repeat Visibility:** Press `B` twice during playback. Confirm the violet A–B range appears directly on the seekbar and the `[A–B]` chip on Row 1 clears it in 1 click.
7. **Timestamp & Chapters Direct Access:** Click `00:04` on the seekbar to jump to `50%`. On a chaptered video, click `[CH 1/8 ▾]` to jump to Chapter 3 without touching Settings.
8. **Save Frame (Mouse Only):** Click the Camera icon, save a PNG to a chosen folder, and verify the popover opened directly above the Camera icon (not the far right edge).
9. **Hidden-HUD Feedback:** Let the HUD hide during playback. Hold `Space` (`2.0× HOLD` stays visible until release), scroll volume past `100%` with boost ON (`100%` notch + violet boost fill + OSD pill), press `M`, `L`, and `Ctrl+Shift+C`.
10. **Drag-and-Drop Feedback:** Drag a `.mp4` over the window (`DROP TO OPEN IN VIDE`), then drag a `.srt` over an open video (`DROP TO ATTACH SUBTITLES`).
11. **Trim, Saved Ranges & Queue:** Enter Trim (`T`), verify no blank flash mid-morph. Save two ranges and confirm timestamps (`00:04.000 – 00:10.000`) appear in Saved Ranges and brackets appear on the trim track. Set up Quick Export using clickable `{name}` / `{index:03}` chips, queue 2 clips, confirm header shows `1 RUNNING, 1 QUEUED`, and clear finished jobs with `CLEAR DONE`.
12. **Safe Delete & Small Window:** Press `Delete` and confirm the filename + `"MOVE TO RECYCLE BIN?"` appear. Shrink the window to `480×270` and verify Settings, Export Clip, Diagnostics, Folder Playlist, and Trim Mode remain 100% usable with zero overlap.
