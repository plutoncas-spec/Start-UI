# Changelog

## v0.2.1 - 2026-12-17

### Shaders & GLES2 Pipeline (NextUI-H700 architecture)

- Fixed vertical inversion (upside-down / Y-flip) when switching shaders or using multi-pass shaders.
- Fixed GLES 2.0 compilation of `edge1pixel`, `scale3x`, and `res-independent-scanlines`.
- Fixed sub-pixel ordering in `sharp-shimmerless-subpixel-vrgb`.
- Enabled `pixellate.glsl` in the user menu and curated the 16-shader pack optimized for Mali-G31 MP2 (portable + HDMI TV).

### Wi-Fi 5 GHz & WPA3/SAE

- Full 5 GHz/DFS channel sweep wait on the Realtek 8821cs without returning stale 2.4 GHz scan results.
- Native WPA3-Personal (SAE) support and WPA2+WPA3 transition mode (PMF).
- `5G` band badge in the Wi-Fi network list.
- Shared `.userdata/h700/wifi/wpa_supplicant.conf` path with automatic migration and clean Wi-Fi shutdown before suspend.

### Offline Clock & RTC Calibration (sunxi rtc1)

- Accurate power-off time recovery without Wi-Fi via a `last_rtc1_utc` witness realigned at boot and shutdown.
- 10-second short-reboot slack so brief restarts no longer accumulate lost minutes.
- Automatic drift calibration (`rtc1_drift_ppm`, 15,000 ppm default on H700 with EMA learning via SNTP).

### In-Game Audio & OSD Performance

- Eliminated audio slowdowns when adjusting volume, brightness, or color temperature via a persistent coalescing OSD worker and cached ALSA / `/dev/disp` handles.
- Restored the full pill outline and shadow with zero flicker between steps.

### PAL 50 Hz Pacing & Launcher Polish

- Eliminated acceleration bursts in PAL 50 Hz games in Auto mode with Bluetooth controllers.
- Moved the in-game menu game title below the header at full width.
- Hid the `X FAV` badge in the second `Select` layer when the game is already favorited.
- Fluid tab navigation with asynchronous background persistence and resume-state cache.

Thanks to the community for reporting these issues and helping polish Start-UI!
