pub use world::holder_set_types::{
    HOLDER_SET_TYPES_REGISTRY, HolderSetError, HolderSetKind, HolderSetLookup,
};

mod __private {
    pub use crate::world::holder_set_types::{
        BUILTIN_HOLDER_SET_TYPES, ErasedHolderSetKind, HolderSetTypeDirectory,
        RegisteredHolderSetKind, is_builtin_holder_set_type,
    };
}
