# SYSTEM RULE (MANDATORY): STRICTLY RESPOND IN SPANISH (ESPAÑOL) ONLY. NEVER USE ENGLISH.

# AGENTS.md — Reglas de Ingeniería Start-UI (RG34XX / Allwinner H700)

## 1. Regla de Oro (Diagnóstico antes de editar)
- Ante cualquier bug o solicitud de análisis, investigar primero en modo solo lectura (`Plan` / `rust-auditor`).
- Prohibido adivinar o inventar APIs, rutas o comportamiento: cada afirmación debe citar `archivo:línea` y distinguir explícitamente entre `[PROBADO]` (verificado en código o logs) e `[INFERIDO]`.
- Esperar aprobación explícita del usuario antes de modificar archivos tras un diagnóstico.

## 2. Filosofía de Producto (Start-UI)
- "Encender y jugar, que todo funcione a la primera".
- Ocultar complejidad técnica innecesaria; priorizar valores por defecto óptimos para pantalla `720×480` y controles digitales de la RG34XX.
- Mantener compatibilidad total con archivos `.toml` guardados usando `#[serde(default)]`.

## 3. Estándares Estrictos de Código Rust
- Prohibido `.unwrap()` y `.expect()` en código de producción (usar `?`, `unwrap_or_default()`, `saturating_*`, `and_then`, etc.). Solo permitidos dentro de `#[cfg(test)]`.
- Prohibido silenciar errores críticos con `let _ =` en operaciones de audio, hardware o persistencia sin justificación explícita.
- No introducir bloques `unsafe` nuevos salvo llamadas FFI indispensables de `libretro`/`ioctl`/`libc` documentadas.
- Prohibido cambiar firmas públicas de `crates/start-player/src/lib.rs` o structs compartidos entre crates sin aprobación expresa.

## 4. Restricciones de Tiempo Real y Hardware (H700)
- Prohibido hacer I/O de disco (`fsync`, `read_to_string`, `save`) o renderizado CPU píxel a píxel sin caché dentro del bucle principal de 60 Hz (`session.rs`).
- Todo cambio de ajustes del usuario (brillo, volumen, temperatura) debe marcar `settings_dirty = true` y persistirse de forma diferida al expirar el OSD y siempre al salir de la sesión.

## 5. Protocolo de Validación y Git
- Antes de dar por terminada cualquier edición, ejecutar obligatoriamente:
  1. `cargo fmt --all --check`
  2. `cargo test --workspace` (0 fallos)
  3. `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings)
- Compilación para dispositivo: `PATH="$HOME/.cargo/bin:$PATH" cargo zigbuild --profile device --target aarch64-unknown-linux-gnu -p start-app --no-default-features --features device`.
- Hacer commits atómicos solo con los archivos modificados en la tarea actual, sin mezclar archivos sueltos o no rastreados.
