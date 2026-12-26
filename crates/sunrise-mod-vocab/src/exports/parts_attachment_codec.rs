//! Attachment persistence and sync codecs and their read-only registry lookup context.
pub use crate::parts::{AttachmentCodec, AttachmentSyncCodec, CodecContext};
mod __private {
    pub use crate::parts::{
        CodecRegistryBackend, report_attachment_clone_error, report_attachment_save_error,
        shared_codec_context,
    };
}
