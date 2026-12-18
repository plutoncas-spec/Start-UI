# SYSTEM RULE (MANDATORY): STRICTLY RESPOND IN SPANISH (ESPAÑOL) ONLY. NEVER USE ENGLISH.

# AGENTS.md — Start-UI Engineering Rules (RG34XX / Allwinner H700)

## 0. Golden Rule (mandatory): the repository is 100% in English

- Every file inside this repository must be written strictly in English:
  source code, comments, user-facing texts (UI strings, log and error
  messages), `CHANGELOG.md`, `README`, scripts, commit messages and
  release notes. No Spanish text is allowed in any project file.
- This governs the repository only. Conversation with the user stays in
  Spanish (see the system rule above); repository content does not.
- New code, comments and messages must be authored directly in English
  technical style. When touching existing Spanish text, translate it as
  part of the same change.

## 1. Diagnose before editing

- Before any bug fix or analysis request, investigate first in read-only
  mode (`Plan` / `rust-auditor`).
- Never guess or invent APIs, paths or behaviour: every claim must cite
  `file:line` and explicitly distinguish `[PROVEN]` (verified in code or
  logs) from `[INFERRED]`.
- Wait for the user's explicit approval before modifying files after a
  diagnosis.

## 2. Product philosophy (Start-UI)

- "Power on and play, everything works on the first try".
- Hide unnecessary technical complexity; prioritize optimal defaults for
  the `720×480` screen and the RG34XX digital controls.
- Keep full compatibility with saved `.toml` files using `#[serde(default)]`.

## 3. Strict Rust code standards

- No `.unwrap()` or `.expect()` in production code (use `?`,
  `unwrap_or_default()`, `saturating_*`, `and_then`, etc.). Only allowed
  inside `#[cfg(test)]`.
- Never silently swallow critical errors with `let _ =` in audio,
  hardware or persistence operations without explicit justification.
- No new `unsafe` blocks except for indispensable, documented FFI calls
  from `libretro`/`ioctl`/`libc`.
- Public signatures of `crates/start-player/src/lib.rs` or structs shared
  between crates must not change without explicit approval.

## 4. Real-time and hardware constraints (H700)

- No disk I/O (`fsync`, `read_to_string`, `save`) or uncached CPU
  per-pixel rendering inside the 60 Hz main loop (`session.rs`).
- Every user setting change (brightness, volume, temperature) must mark
  `settings_dirty = true` and be persisted deferred when the OSD expires
  and always on session exit.

## 5. Validation and git protocol

- Before finishing any edit, always run:
  1. `cargo fmt --all --check`
  2. `cargo test --workspace` (0 failures)
  3. `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings)
- Device build: `PATH="$HOME/.cargo/bin:$PATH" cargo zigbuild --profile device --target aarch64-unknown-linux-gnu -p start-app --no-default-features --features device`.
- Make atomic commits containing only the files modified in the current
  task, without mixing stray or untracked files.
