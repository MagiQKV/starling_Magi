pub struct EntityServerScope<'a>(pub std::marker::PhantomData<&'a mut ()>);
impl EntityServerScope<'_> {
    pub fn route_kind_key(&self) -> Option<u32> {
        None
    }
}
