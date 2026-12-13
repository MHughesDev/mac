# Orbit Desktop design specification

## Default surface

Use the desktop as the canvas. Keep a quiet top bar with workspace switcher and time, a centered dock and a single search entry point. Show active tools with a visible marker and name on focus. Do not cover focused content with the dock.

- **Create** opens a named workspace dialog. Default to the most recent reviewed style. Make the historical style optional. Place version comparison under advanced details. Cancel creates nothing. Switch to the new workspace after a successful save.
- **Resume** restores the last workspace without flashing another user's content. Show actionable empty states, never fake messages, weather, activity or device battery readings.
- **Personalize** offers original wallpapers, light, dark and system colors, icon contrast, motion reduction and a solid surface option. Persist choices per workspace.
- **Recover** keeps failed input visible, describes what was saved and offers retry or export. Avoid technical identifiers unless details are expanded.

## Shared visual rules

Use system fonts, 16px body text, 13px supporting labels and 24–32px titles. Use a 4px spacing scale, 12px controls and 20px panels. Use deep indigo and warm light neutrals with one primary accent. Reserve translucency for navigation and transient surfaces. Keep document backgrounds opaque. Meet WCAG AA contrast, including 4.5:1 for normal text, and maintain visible keyboard focus. Use 44×44 CSS pixel touch targets. Limit motion to 120–220ms and honor reduced motion. Never use color alone to indicate status.

## Interaction acceptance

Support Tab and Shift+Tab, Enter, Escape, keyboard window movement and a visible alternative to dragging. Preserve browser shortcuts. At narrow widths switch to one focused panel rather than shrinking every window. Dialogs trap focus until dismissed and return it to the invoking control. In automation mode keep Pause and Take over reachable even when a tool is fullscreen.

Include before and after captures using original sample data. Compare the default, a long workspace name, an empty tool and a failed save against [TESTING.md](TESTING.md).

## Implemented appearance

The shell loads `orbit/tokens.css` before `orbit/style.css`. Client styles can reuse the surface/ink and accent/ink pairs, spacing scale, focus colors and elevation. Browser color scheme controls the document surfaces independently of the selected wallpaper. The ridge illustration is original CSS and inline vector geometry.

Navigation defaults to solid indigo. Glass appears only with backdrop filter support. Increased contrast, forced colors and reduced transparency restore opaque navigation. Reduced motion disables dock movement. The small-screen fallback reserves space for the dock and scrolls the active tool internally.

Run `python -m unittest test_visual` with Playwright. Set `ORBIT_CAPTURES` to a directory outside the checkout for a local image set. The matrix includes 1280×720 and a 640×360 CSS viewport at device scale 2 to approximate the layout at 200% zoom. Browser zoom and OS accessibility settings still need a manual pass.

On compact desktop windows, the editor fits the tool viewport and scrolls its focus ring into view on launch. At large text sizes the header can drop its duplicate brand label to preserve the workspace selector. The Notes capture suffixes 100, 125 and 200 denote root text percentages. The keyboard checks cover Escape and Close, then Tab to Timer.
