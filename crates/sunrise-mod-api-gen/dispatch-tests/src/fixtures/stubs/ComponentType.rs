pub(super) struct ComponentType {
    pub(super) id: String,
}

impl From<&str> for ComponentType {
    fn from(id: &str) -> Self {
        Self { id: id.into() }
    }
}
