pub struct ItemEntityServerScope<'a>(std::marker::PhantomData<&'a mut ()>);
impl ItemEntityServerScope<'_> {
    pub fn route_item(&self) -> &str {
        "minecraft:stick"
    }
    pub fn route_item_key(&self) -> Option<super::ItemKey> {
        None
    }
}
