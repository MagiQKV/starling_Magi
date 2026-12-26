//! Starling's part of extras.rs: Starling's own switches in `sunrise-extras.txt`. Extras keeps
//! them as lines no setting of Sunrise's reads (`unknown`), so a sync with Sunrise meets only
//! the `mod` line.

use super::Extras;

/// Bedrock Inventory: the creative screen with the inventory and a crafting grid beside it, as
/// Bedrock's. On unless its line says otherwise.
const BEDROCK_INVENTORY: &str = "bedrockInventory";

impl Extras {
    /// Bedrock Inventory, on by default.
    pub fn bedrock_inventory(&self) -> bool {
        self.starling_flag(BEDROCK_INVENTORY).unwrap_or(true)
    }
    pub fn set_bedrock_inventory(&mut self, on: bool) {
        self.set_starling_flag(BEDROCK_INVENTORY, on);
    }
    /// The value of one of Starling's switches, when its last line says `true` or `false`.
    fn starling_flag(&self, key: &str) -> Option<bool> {
        let (_, raw) = self.unknown.iter().rev().find(|(k, _)| k == key)?;
        match raw.split_once(':')?.1.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
    /// Writes one of Starling's switches: one line for it, where its first line was.
    fn set_starling_flag(&mut self, key: &str, on: bool) {
        let line = format!("{key}:{on}\n");
        match self.unknown.iter().position(|(k, _)| k == key) {
            Some(at) => {
                self.unknown[at].1 = line;
                let mut seen = 0;
                self.unknown.retain(|(k, _)| {
                    k != key || {
                        seen += 1;
                        seen == 1
                    }
                });
            }
            None => {
                // The file's last record may lack its line end: this line starts on its own.
                if let Some((_, last)) = self.unknown.last_mut()
                    && !last.ends_with('\n')
                {
                    last.push('\n');
                }
                self.unknown.push((key.to_owned(), line));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::FILE;
    use super::*;

    #[test]
    fn bedrock_inventory_is_on_until_turned_off() {
        assert!(Extras::default().bedrock_inventory());
        assert!(Extras::parse("").bedrock_inventory());
        assert!(Extras::parse("bedrockInventory:maybe\n").bedrock_inventory());
        assert!(!Extras::parse("bedrockInventory:false\n").bedrock_inventory());
    }

    #[test]
    fn bedrock_inventory_off_survives_a_save_and_a_load() {
        let dir = std::env::temp_dir().join(format!("extras-starling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Extras::load(&dir);
        e.set_bedrock_inventory(false);
        e.save(&dir);
        let read = Extras::load(&dir);
        assert!(!read.bedrock_inventory());
        let mut on = read.clone();
        on.set_bedrock_inventory(true);
        on.save(&dir);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(text.matches("bedrockInventory:").count(), 1, "{text}");
        assert!(Extras::load(&dir).bedrock_inventory());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_switch_keeps_the_other_lines_and_has_one_line() {
        let mut e = Extras::parse("bedrockInventory:true\nfutureKey:7\nbedrockInventory:true\n");
        e.set_bedrock_inventory(false);
        let out = e.serialize();
        assert!(
            out.ends_with("bedrockInventory:false\nfutureKey:7\n"),
            "{out}"
        );
        // After a last line without its line end, the switch starts a line of its own.
        let mut e = Extras::parse("ownNameTag:true\nlast:x");
        e.set_bedrock_inventory(false);
        let out = e.serialize();
        assert!(
            out.ends_with("\nlast:x\nbedrockInventory:false\n"),
            "{out:?}"
        );
        assert!(!Extras::parse(&out).bedrock_inventory());
        assert!(Extras::parse(&out).own_name_tag);
    }
}
