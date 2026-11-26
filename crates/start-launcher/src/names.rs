use std::cmp::Ordering;

/// Split `Game Boy Advance (GBA)` into `("Game Boy Advance", "GBA")`.
pub fn split_system(dir_name: &str) -> Option<(String, String)> {
    let name = dir_name.trim();
    let close = name.len().checked_sub(1)?;
    if !name.ends_with(')') {
        return None;
    }
    let open = name[..close].rfind('(')?;
    let tag = name[open + 1..close].trim();
    let display = name[..open].trim();
    if tag.is_empty() || display.is_empty() {
        return None;
    }
    Some((display.to_string(), tag.to_string()))
}

/// Remove the extension and trailing `(tags)` / `[tags]` from a file name.
pub fn display_name(file_name: &str) -> String {
    let stem = match file_name.rfind('.') {
        Some(index) if index > 0 => &file_name[..index],
        _ => file_name,
    };
    let stem = stem.trim();

    let mut current = stem;
    loop {
        let trimmed = current.trim_end();
        if let Some(rest) = trimmed.strip_suffix(')') {
            if let Some(open) = rest.rfind('(') {
                current = rest[..open].trim_end();
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_suffix(']') {
            if let Some(open) = rest.rfind('[') {
                current = rest[..open].trim_end();
                continue;
            }
        }
        current = trimmed;
        break;
    }

    if current.is_empty() {
        stem.to_string()
    } else {
        current.to_string()
    }
}

/// Case-insensitive natural comparison (`Game 2` before `Game 10`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);

    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let a_start = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let b_start = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let a_digits = trim_zeros(&a[a_start..i]);
            let b_digits = trim_zeros(&b[b_start..j]);
            match a_digits.len().cmp(&b_digits.len()) {
                Ordering::Equal => match a_digits.cmp(b_digits) {
                    Ordering::Equal => continue,
                    other => return other,
                },
                other => return other,
            }
        }

        let ca = a[i].to_ascii_lowercase();
        let cb = b[j].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
        i += 1;
        j += 1;
    }

    (a.len() - i).cmp(&(b.len() - j))
}

fn trim_zeros(digits: &[u8]) -> &[u8] {
    let mut start = 0;
    while start + 1 < digits.len() && digits[start] == b'0' {
        start += 1;
    }
    &digits[start..]
}

/// Files NextUI ignores when building the catalog.
pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("map.txt")
        || name.to_ascii_lowercase().ends_with(".disabled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_folder() {
        assert_eq!(
            split_system("Game Boy Advance (GBA)"),
            Some(("Game Boy Advance".into(), "GBA".into()))
        );
        assert_eq!(
            split_system("Sony PlayStation (PS)"),
            Some(("Sony PlayStation".into(), "PS".into()))
        );
        assert_eq!(split_system("No Tag"), None);
        assert_eq!(split_system("Empty ()"), None);
        assert_eq!(
            split_system("Trailing (X) "),
            Some(("Trailing".into(), "X".into()))
        );
    }

    #[test]
    fn strips_extension_and_tags() {
        assert_eq!(
            display_name("Super Mario Bros. (World).nes"),
            "Super Mario Bros."
        );
        assert_eq!(
            display_name("Zelda - A Link to the Past (USA) (Rev 1).sfc"),
            "Zelda - A Link to the Past"
        );
        assert_eq!(display_name("Game [BIOS] [b].gba"), "Game");
        assert_eq!(display_name("README"), "README");
        assert_eq!(display_name(".hidden"), ".hidden");
    }

    #[test]
    fn natural_order_handles_numbers() {
        assert_eq!(natural_cmp("Game 2", "Game 10"), Ordering::Less);
        assert_eq!(natural_cmp("game 10", "Game 10"), Ordering::Equal);
        assert_eq!(natural_cmp("Game 007", "Game 7"), Ordering::Equal);
        assert_eq!(natural_cmp("A", "B"), Ordering::Less);
        assert_eq!(natural_cmp("Pokemon", "Pokémon"), Ordering::Less);
    }

    #[test]
    fn hidden_rules() {
        assert!(is_hidden(".keep"));
        assert!(is_hidden("map.txt"));
        assert!(is_hidden("Game.rom.disabled"));
        assert!(!is_hidden("Game.rom"));
    }
}
