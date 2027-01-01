//! `sunrise:add_to` files: entries a mod appends to the list of other structure sets, template
//! pools and processor lists (vanilla's, another mod's) instead of defining one of its own, as
//! Lithostitched's `add_structure_set_entries`, `add_template_pool_elements` and
//! `add_processor_list_processors` do for NeoForge and Fabric packs.
use serde_json::Value;
use std::hash::{Hash, Hasher};

/// The key a file has when it adds its entries to others. Vanilla data never has it.
pub const ADD_TO: &str = "sunrise:add_to";
/// An addition's place among the others (lower first; 1000 by default), as Lithostitched's
/// modifiers' `priority`.
const PRIORITY: &str = "sunrise:priority";
/// The bundles that take additions, and the list each entry goes into.
const ADDABLE: [(&str, &str); 3] = [
    ("structure_sets", "structures"),
    ("template_pools", "elements"),
    ("processor_lists", "processors"),
];

/// The list of a target in `bundle` (`template_pools`) that additions append to, if the bundle
/// takes additions.
pub fn list_of(bundle: &str) -> Option<&'static str> {
    ADDABLE.iter().find(|(b, _)| *b == bundle).map(|(_, l)| *l)
}

/// One file's additions: its entries, appended to the list of each target it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addition {
    targets: Vec<String>,
    list: &'static str,
    entries: Vec<Value>,
    priority: i64,
}
impl Hash for Addition {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.targets.hash(state);
        self.list.hash(state);
        self.priority.hash(state);
        for entry in &self.entries {
            entry.to_string().hash(state);
        }
    }
}
impl Addition {
    /// What the file `text` adds to `list` (see [`list_of`]), or `None` when it is not an
    /// addition file. A file with the key but not the rest is an error.
    pub fn read(list: &'static str, text: &str) -> Result<Option<Self>, String> {
        if !text.contains(ADD_TO) {
            return Ok(None);
        }
        let doc: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let Some(targets) = doc.get(ADD_TO) else {
            return Ok(None);
        };
        let targets = match targets {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<_>>()
                .ok_or(format!("{ADD_TO}: not a list of ids"))?,
            _ => return Err(format!("{ADD_TO}: not an id or a list of ids")),
        };
        let Some(Value::Array(entries)) = doc.get(list) else {
            return Err(format!("{ADD_TO} without a {list} list"));
        };
        let priority = match doc.get(PRIORITY) {
            None => 1000,
            Some(Value::Number(n)) => n.as_i64().ok_or(format!("{PRIORITY}: not an integer"))?,
            Some(_) => return Err(format!("{PRIORITY}: not an integer")),
        };
        Ok(Some(Self {
            targets,
            list,
            entries: entries.clone(),
            priority,
        }))
    }

    /// The ids this addition appends to.
    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    /// The JSON array key in each target that receives the entries.
    pub fn list(&self) -> &'static str {
        self.list
    }

    /// The entries to append.
    pub fn entries(&self) -> &[Value] {
        &self.entries
    }

    /// The text of the target `id` (`text`) with the entries appended to its list, or `None`
    /// when it has no such list.
    pub fn append_to(&self, id: &str, text: &str) -> Result<Option<String>, String> {
        let mut v: Value = serde_json::from_str(text).map_err(|e| format!("{id}: {e}"))?;
        let Some(Value::Array(list)) = v.get_mut(self.list) else {
            return Ok(None);
        };
        list.extend(self.entries.iter().cloned());
        serde_json::to_string(&v)
            .map(Some)
            .map_err(|e| format!("{id}: {e}"))
    }
}

/// Puts `additions` in the order they apply: by priority, lower first. Equal priorities keep the
/// order given, which is mod order, then file order.
pub fn sort_by_priority<'a>(
    additions: impl IntoIterator<Item = &'a Addition>,
) -> Vec<&'a Addition> {
    let mut sorted: Vec<_> = additions.into_iter().collect();
    sorted.sort_by_key(|a| a.priority);
    sorted
}
