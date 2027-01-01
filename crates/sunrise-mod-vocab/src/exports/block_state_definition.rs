use client::block_state_definition::BlockStateDefinitionRegistration;
pub use client::block_state_definition::{
    BlockModelPropertyFn, BlockStateDefinitionFn, BlockStateDefinitionInput, BlockStateModelPick,
};
mod __private {
    mod game {
        pub use crate::client::block_state_definition::{
            BlockStateDefinitionRegistration, BlockStateProvider,
        };
    }
}
