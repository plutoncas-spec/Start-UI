# Registro de cambios

## - 2026-12-17

### Shaders & GLES2 Pipeline (arquitectura NextUI-H700)

- Corregida la inversión vertical (upside-down / Y-flip) al cambiar de shader o usar shaders multipase.
- Reparada la compilación GLES 2.0 de `edge1pixel`, `scale3x` y `res-independent-scanlines`.
- Corregido el orden subpíxel en `sharp-shimmerless-subpixel-vrgb`.
- Habilitado `pixellate.glsl` en el menú de usuario y curado el pack de 16 shaders optimizados para Mali-G31 MP2 (portátil + TV HDMI).

### Wi-Fi 5 GHz & WPA3/SAE

- Espera completa del barrido de canales 5 GHz/DFS en el chip Realtek 8821cs sin devolver caché rancia.
- Soporte nativo para WPA3-Personal (SAE) y modo transición WPA2+WPA3 (PMF).
- Distintivo 5G en la lista de redes.
- Ruta compartida `.userdata/h700/wifi/wpa_supplicant.conf` con migración automática y apagado limpio del Wi-Fi antes de suspender.

### Offline Clock & RTC Calibration (sunxi rtc1)

- Recuperación precisa del tiempo apagado sin Wi-Fi mediante testigo `last_rtc1_utc` realineado en arranque/apagado.
- Slack de reinicio corto de 10 s: los reinicios breves ya no acumulan minutos perdidos.
- Calibración automática de deriva (`rtc1_drift_ppm`, defecto 15 000 ppm en H700 con aprendizaje EMA por SNTP).

### In-Game Audio & OSD Performance

- Eliminada la ralentización de audio («disco lento») al ajustar volumen, brillo o temperatura de color: worker OSD persistente con coalescencia y cachés de handles ALSA y `/dev/disp`.
- Restauración del contorno/sombra completa de la píldora OSD, sin parpadeos al cambiar de nivel.

### PAL 50 Hz Pacing & Launcher Polish

- Eliminadas las ráfagas de aceleración en juegos PAL 50 Hz en modo Auto con mandos Bluetooth.
- Título del juego en el menú in-game reubicado debajo de la cabecera a ancho completo.
- Oculto el medallón X FAV en la segunda capa de Select cuando el juego ya está en favoritos.
- Navegación fluida entre pestañas con persistencia asíncrona y caché de resume.
