//! Cheats en Rust puro: descubrimiento de `.cht`, parser y parcheo RAM.
//!
//! No se lanza RetroArch ni ningún otro proceso: los trucos clásicos se
//! entregan al core con `retro_cheat_set` y los modernos se escriben sobre
//! `RETRO_MEMORY_SYSTEM_RAM` antes de cada `retro_run`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Límite del formato `.cht` (también usado por minarch).
pub const CHEAT_MAX_COUNT: usize = 4096;
/// `cheat_type = 1` es el único parcheo RAM que se aplica.
pub const CHEAT_TYPE_SET_TO_VALUE: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cheat {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    /// Código legacy entregado a `retro_cheat_set`.
    pub code: Option<String>,
    /// Campos del formato moderno de RetroArch.
    pub address: Option<u64>,
    pub value: Option<u64>,
    pub cheat_type: u32,
    pub size: u32,
    pub bit_position: u32,
    pub big_endian: bool,
}

impl Cheat {
    /// Un truco moderno se aplica escribiendo RAM; los clásicos los aplica el
    /// core y cualquier otro `cheat_type` se ignora (como en minarch).
    pub fn is_ram_write(&self) -> bool {
        self.enabled
            && self.code.is_none()
            && self.cheat_type == CHEAT_TYPE_SET_TO_VALUE
            && self.address.is_some()
            && self.value.is_some()
    }

    /// Escribe un truco moderno en `ram` sin asignar memoria.
    ///
    /// Semántica de RetroArch: `memory_search_size` 0/1/2 son 1/2/4 bits y
    /// `address_bit_position` es una máscara de bits dentro del byte (no un
    /// desplazamiento). 3/4/5 (y sus alias 8/16/32) son 8/16/32 bits.
    pub fn write_into_ram(&self, ram: &mut [u8]) {
        if !self.is_ram_write() {
            return;
        }
        let address = self.address.unwrap() as usize;
        let value = self.value.unwrap();
        match self.size {
            0..=2 => {
                let selected = (self.bit_position & 0xff) as u8;
                if selected == 0 || address >= ram.len() {
                    return;
                }
                // RetroArch guarda `value` como byte completo del momento de
                // la búsqueda: el bit N del valor se escribe en el bit N de
                // la máscara, sin realinearlo.
                let byte = &mut ram[address];
                for bit in 0..8 {
                    if selected & (1 << bit) == 0 {
                        continue;
                    }
                    let source = ((value >> bit) & 1) as u8;
                    *byte = (*byte & !(1 << bit)) | (source << bit);
                }
            }
            3 | 8 | 4 | 16 | 5 | 32 => {
                let width = match self.size {
                    3 | 8 => 1,
                    4 | 16 => 2,
                    _ => 4,
                };
                if ram.len() < width || address > ram.len() - width {
                    return;
                }
                for shift in 0..width {
                    let byte = if self.big_endian {
                        width - 1 - shift
                    } else {
                        shift
                    };
                    ram[address + byte] = (value >> (shift * 8)) as u8;
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheatFile {
    pub cheats: Vec<Cheat>,
    pub path: Option<PathBuf>,
}

impl CheatFile {
    /// Parseo tolerante de claves `cheatN_*` y de la declaración `cheats = N`.
    /// Los valores pueden ir entre comillas, como en los `.cht` de RetroArch.
    /// Vuelve a leer la declaración para admitirla al principio o al final.
    pub fn parse(text: &str) -> Self {
        let mut declared: Option<usize> = None;
        let mut cheats: Vec<Cheat> = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = unquote(value);
            if key.eq_ignore_ascii_case("cheats") {
                if let Some(count) = parse_u64(value).and_then(|count| usize::try_from(count).ok())
                {
                    declared = Some(count);
                }
                continue;
            }
            let Some(index) = cheat_index(key) else {
                continue;
            };
            if index >= CHEAT_MAX_COUNT {
                continue;
            }
            while cheats.len() <= index {
                cheats.push(Cheat::default());
            }
            let suffix_start = 5 + index.to_string().len() + 1;
            let suffix = key.get(suffix_start..).unwrap_or("").to_ascii_lowercase();
            let cheat = &mut cheats[index];
            match suffix.as_str() {
                "desc" => {
                    // `name` y `description` se rellenan por igual: la vista
                    // usa `description` y el marquee puede mostrarla completa.
                    cheat.name = value.to_owned();
                    cheat.description = value.to_owned();
                }
                "code" => {
                    if !value.is_empty() {
                        cheat.code = Some(value.to_owned());
                    }
                }
                "enable" => cheat.enabled = parse_bool(value),
                "address" => cheat.address = parse_u64(value),
                "value" => cheat.value = parse_u64(value),
                "cheat_type" => cheat.cheat_type = parse_u32(value).unwrap_or(0),
                "memory_search_size" => cheat.size = parse_u32(value).unwrap_or(0),
                "address_bit_position" => cheat.bit_position = parse_u32(value).unwrap_or(0),
                "big_endian" => cheat.big_endian = parse_bool(value),
                // `_rumble` y `_repeat` se ignoran, igual que en minarch.
                _ => {}
            }
        }
        if let Some(count) = declared {
            if count <= CHEAT_MAX_COUNT {
                cheats.truncate(count);
            }
        }
        cheats.truncate(CHEAT_MAX_COUNT);
        Self { cheats, path: None }
    }

    /// Carga el primer `.cht` existente: `<SD>/Cheats/<tag>/` y, si no, la
    /// raíz `<SD>/Cheats/`. Prueba el nombre exacto y variantes normalizadas.
    pub fn discover(sdcard: &Path, tag: &str, rom_stem: &str) -> Option<Self> {
        let names = name_variants(rom_stem);
        let root = sdcard.join("Cheats");
        let directories = [root.join(clean_component(tag)), root];
        for directory in directories {
            for path in Self::candidate_paths(&directory, &names) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let mut file = Self::parse(&text);
                if file.cheats.is_empty() {
                    continue;
                }
                file.path = Some(path);
                return Some(file);
            }
        }
        None
    }

    /// Ruta canónica que se muestra cuando no hay archivo de cheats.
    pub fn expected_path(sdcard: &Path, tag: &str, rom_stem: &str) -> PathBuf {
        sdcard
            .join("Cheats")
            .join(clean_component(tag))
            .join(format!("{}.cht", rom_stem))
    }

    /// Huella estable del contenido del archivo, sin contar los estados
    /// `enable`. Evita aplicar a otro `Game.cht` con el mismo nombre.
    pub fn signature(&self) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for cheat in &self.cheats {
            fnv(&mut hash, cheat.description.as_bytes());
            fnv(&mut hash, cheat.code.as_deref().unwrap_or("").as_bytes());
            fnv(&mut hash, &[0]);
            for number in [
                cheat.address.unwrap_or(0),
                cheat.value.unwrap_or(0),
                cheat.cheat_type as u64,
                cheat.size as u64,
                cheat.bit_position as u64,
                u64::from(cheat.big_endian),
            ] {
                fnv(&mut hash, &number.to_le_bytes());
            }
        }
        format!("{hash:016x}")
    }

    /// Nombres de archivo candidatos, en orden de probabilidad.
    pub fn candidate_paths(cheats_dir: &Path, names: &[String]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for name in names {
            let path = cheats_dir.join(format!("{name}.cht"));
            if !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }
}

/// Pares `(índice contiguo, activado, código)` para `retro_cheat_set`.
/// Los trucos de parcheo RAM no ocupan índice: se aplican escribiendo memoria.
pub fn legacy_codes(cheats: &[Cheat]) -> Vec<(u32, bool, &str)> {
    let mut out = Vec::new();
    for cheat in cheats {
        if let Some(code) = cheat.code.as_deref() {
            if !code.is_empty() {
                out.push((out.len() as u32, cheat.enabled, code));
            }
        }
    }
    out
}

/// Estado persistido en `OptionsConfig` por `Save Changes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheatState {
    /// Nombre del `.cht` del que se tomaron los estados.
    pub file: String,
    /// Huella del contenido leído; vacío en configuraciones antiguas.
    #[serde(default)]
    pub signature: String,
    /// Activación por índice de truco; vacío = defaults del archivo.
    pub enabled: Vec<bool>,
}

impl CheatState {
    pub fn from_file(file: &CheatFile) -> Self {
        Self {
            file: file
                .path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            signature: file.signature(),
            enabled: file.cheats.iter().map(|cheat| cheat.enabled).collect(),
        }
    }

    /// Aplica los estados guardados sólo si proceden del mismo archivo y su
    /// contenido no ha cambiado. Devuelve `true` si cambió algún valor.
    pub fn apply_to(&self, file: &mut CheatFile) -> bool {
        let same_file = file
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name.to_string_lossy() == self.file.as_str());
        let same_content = self.signature == file.signature();
        if self.enabled.is_empty() || !same_file || !same_content {
            return false;
        }
        let mut changed = false;
        for (cheat, enabled) in file.cheats.iter_mut().zip(&self.enabled) {
            if cheat.enabled != *enabled {
                cheat.enabled = *enabled;
                changed = true;
            }
        }
        changed
    }
}

fn cheat_index(key: &str) -> Option<usize> {
    if !key.get(..5)?.eq_ignore_ascii_case("cheat") {
        return None;
    }
    let rest = &key[5..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || rest.as_bytes().get(digits.len()) != Some(&b'_') {
        return None;
    }
    digits.parse().ok()
}

/// Descarta las comillas envolventes de los valores de los `.cht`.
fn unquote(value: &str) -> &str {
    let mut value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value = &value[1..value.len() - 1];
    }
    value
}

fn parse_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

/// Igual que `strtoul(..., base 0)`: decimal por defecto, `0x` para hex.
fn parse_u64(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16).ok();
    }
    value.parse().ok()
}

fn parse_u32(value: &str) -> Option<u32> {
    parse_u64(value).and_then(|number| u32::try_from(number).ok())
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

/// `Game (USA) [!].zip` -> `Game`: quita regiones, corchetes y sufijos de
/// extensión residuales, sin depender de `glob` ni de procesos externos.
fn name_variants(rom_stem: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |name: String| {
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    };
    push(rom_stem.trim().to_owned());
    let normalized = normalize_name(rom_stem);
    push(normalized.clone());
    push(normalized.to_ascii_lowercase());
    out
}

fn normalize_name(name: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u8;
    for c in name.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 && !c.is_ascii_control() => out.push(c),
            _ => {}
        }
    }
    while let Some(pos) = out.rfind('.') {
        let tail = &out[pos + 1..];
        if (2..=5).contains(&tail.len()) && tail.chars().all(|c| c.is_ascii_alphanumeric()) {
            out.truncate(pos);
        } else {
            break;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_component(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "default".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_and_modern_cheats() {
        let text = "cheats = 2\ncheat0_desc = Infinite lives\ncheat0_code = 01234567\ncheat0_enable = true\ncheat1_desc = Health\ncheat1_address = 0x100\ncheat1_value = 0x63\ncheat1_cheat_type = 1\ncheat1_memory_search_size = 1\ncheat1_address_bit_position = 3\ncheat1_big_endian = false\ncheat1_enable = false\n";
        let file = CheatFile::parse(text);
        assert_eq!(file.cheats.len(), 2);
        assert_eq!(file.cheats[0].code.as_deref(), Some("01234567"));
        assert!(file.cheats[0].enabled);
        assert_eq!(file.cheats[1].address, Some(0x100));
        assert_eq!(file.cheats[1].value, Some(0x63));
        assert_eq!(file.cheats[1].cheat_type, 1);
        assert_eq!(file.cheats[1].size, 1);
        assert!(!file.cheats[1].big_endian);
    }

    #[test]
    fn parses_quoted_retroarch_values_and_count_at_the_end() {
        let text = "cheat0_desc = \"Infinite lives\"\ncheat0_code = \"01234567\"\ncheat0_enable = \"true\"\ncheats = \"1\"\n";
        let file = CheatFile::parse(text);
        assert_eq!(file.cheats.len(), 1);
        assert_eq!(file.cheats[0].description, "Infinite lives");
        assert_eq!(file.cheats[0].code.as_deref(), Some("01234567"));
        assert!(file.cheats[0].enabled);
    }

    #[test]
    fn keys_are_case_insensitive() {
        let file = CheatFile::parse(
            "CHEATS = 1\nCHeat0_DESC = Lives\nCheat0_Code = AA\nCHEAT0_ENABLE = true\n",
        );
        assert_eq!(file.cheats.len(), 1);
        assert_eq!(file.cheats[0].description, "Lives");
        assert_eq!(file.cheats[0].code.as_deref(), Some("AA"));
        assert!(file.cheats[0].enabled);
    }

    #[test]
    fn parses_decimal_and_hex_numbers_with_retroarch_base_zero() {
        assert_eq!(parse_u64("256"), Some(256));
        assert_eq!(parse_u64("0x100"), Some(256));
        assert_eq!(parse_u64("0Xff"), Some(255));
        assert_eq!(parse_u64("nope"), None);
        let file = CheatFile::parse(
            "cheats = 1\ncheat0_address = 256\ncheat0_value = 42\ncheat0_cheat_type = 0x1\n",
        );
        assert_eq!(file.cheats[0].address, Some(256));
        assert_eq!(file.cheats[0].value, Some(42));
        assert_eq!(file.cheats[0].cheat_type, 1);
    }

    #[test]
    fn legacy_cheats_get_contiguous_indices_even_with_ram_cheats_between() {
        let mut cheats = vec![
            Cheat {
                code: Some("AA".to_owned()),
                enabled: true,
                ..Cheat::default()
            },
            Cheat {
                address: Some(0x10),
                value: Some(1),
                cheat_type: CHEAT_TYPE_SET_TO_VALUE,
                size: 3,
                enabled: true,
                ..Cheat::default()
            },
            Cheat {
                code: Some("BB".to_owned()),
                enabled: false,
                ..Cheat::default()
            },
        ];
        assert_eq!(
            legacy_codes(&cheats),
            vec![(0, true, "AA"), (1, false, "BB")]
        );
        cheats[0].code = Some(String::new());
        assert_eq!(legacy_codes(&cheats), vec![(0, false, "BB")]);
    }

    #[test]
    fn ram_writes_respect_width_endianness_and_bit_position() {
        let mut ram = vec![0u8; 16];

        let byte = Cheat {
            address: Some(0),
            value: Some(0xab),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 3,
            enabled: true,
            ..Cheat::default()
        };
        byte.write_into_ram(&mut ram);
        assert_eq!(ram[0], 0xab);

        let mut word_le = Cheat {
            address: Some(2),
            value: Some(0x1234),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 16,
            enabled: true,
            ..Cheat::default()
        };
        word_le.write_into_ram(&mut ram);
        assert_eq!(&ram[2..4], &[0x34, 0x12]);

        word_le.big_endian = true;
        word_le.write_into_ram(&mut ram);
        assert_eq!(&ram[2..4], &[0x12, 0x34]);

        let dword = Cheat {
            address: Some(8),
            value: Some(0x01020304),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 32,
            big_endian: true,
            enabled: true,
            ..Cheat::default()
        };
        dword.write_into_ram(&mut ram);
        assert_eq!(&ram[8..12], &[1, 2, 3, 4]);

        // `bit_position` es una máscara: el bit 2 del valor va al bit 2.
        let one_bit = Cheat {
            address: Some(4),
            value: Some(0b0100),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 0,
            bit_position: 0b0100,
            enabled: true,
            ..Cheat::default()
        };
        one_bit.write_into_ram(&mut ram);
        assert_eq!(ram[4], 0b0000_0100);

        // 2 bits en las posiciones 1 y 2; el valor es un byte completo.
        let two_bits = Cheat {
            address: Some(5),
            value: Some(0b0100),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 1,
            bit_position: 0b0110,
            enabled: true,
            ..Cheat::default()
        };
        two_bits.write_into_ram(&mut ram);
        assert_eq!(ram[5], 0b0000_0100);

        // 4 bits altos con el valor ya alineado, como guarda RetroArch.
        let four_bits = Cheat {
            address: Some(6),
            value: Some(0b1010_0000),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 2,
            bit_position: 0b1111_0000,
            enabled: true,
            ..Cheat::default()
        };
        four_bits.write_into_ram(&mut ram);
        assert_eq!(ram[6], 0b1010_0000);

        let mut disabled = four_bits.clone();
        disabled.enabled = false;
        disabled.address = Some(7);
        disabled.write_into_ram(&mut ram);
        assert_eq!(ram[7], 0);

        let mut tiny = vec![0xa5u8];
        let word = Cheat {
            address: Some(0),
            value: Some(0x1234),
            cheat_type: CHEAT_TYPE_SET_TO_VALUE,
            size: 16,
            enabled: true,
            ..Cheat::default()
        };
        word.write_into_ram(&mut tiny);
        assert_eq!(tiny, vec![0xa5]);
    }

    #[test]
    fn discover_prefers_tag_directory_and_normalized_names() {
        let root = tempfile::tempdir().unwrap();
        let sdcard = root.path();
        let tagged = sdcard.join("Cheats/GB");
        std::fs::create_dir_all(&tagged).unwrap();
        let fallback = sdcard.join("Cheats");
        std::fs::write(
            fallback.join("Game.cht"),
            "cheats = 1\ncheat0_desc = Fallback\ncheat0_code = 11\n",
        )
        .unwrap();
        std::fs::write(
            tagged.join("Game.cht"),
            "cheats = 1\ncheat0_desc = Tagged\ncheat0_code = 22\n",
        )
        .unwrap();

        let file = CheatFile::discover(sdcard, "GB", "Game (USA) [!].zip").unwrap();
        assert_eq!(
            file.path.as_deref(),
            Some(tagged.join("Game.cht").as_path())
        );
        assert_eq!(file.cheats[0].description, "Tagged");

        assert_eq!(
            CheatFile::expected_path(sdcard, "GB", "Game (USA) [!].zip"),
            tagged.join("Game (USA) [!].zip.cht")
        );
    }

    #[test]
    fn persisted_states_only_apply_to_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Cheats/GB");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Game.cht");
        std::fs::write(
            &path,
            "cheats = 2\ncheat0_enable = false\ncheat1_enable = false\n",
        )
        .unwrap();
        let mut file = CheatFile::discover(root.path(), "GB", "Game").unwrap();
        let mut state = CheatState::from_file(&file);
        assert_eq!(state.file, "Game.cht");
        state.enabled[1] = true;
        assert!(state.apply_to(&mut file));
        assert!(file.cheats[1].enabled);

        state.file = "Other.cht".to_owned();
        state.enabled[0] = true;
        assert!(!state.apply_to(&mut file));
        assert!(!file.cheats[0].enabled);

        // Mismo nombre, contenido distinto: no se reutilizan los estados.
        state.file = "Game.cht".to_owned();
        std::fs::write(
            &path,
            "cheats = 2\ncheat0_desc = Changed\ncheat0_code = AA\ncheat1_enable = false\n",
        )
        .unwrap();
        let mut changed = CheatFile::discover(root.path(), "GB", "Game").unwrap();
        assert!(!state.apply_to(&mut changed));
        assert!(!changed.cheats[1].enabled);
        assert_ne!(state.signature, changed.signature());

        // Sin firma (config antigua) tampoco se aplican estados.
        state.signature.clear();
        let mut unchanged = CheatFile::discover(root.path(), "GB", "Game").unwrap();
        assert!(!state.apply_to(&mut unchanged));
    }
}
