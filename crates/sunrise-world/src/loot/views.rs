//! Read adapter for a block's properties.

impl mod_api::__private::LootBlockProperties for crate::chunk::BlockProperties {
    fn property(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}
