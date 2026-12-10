use crate::relay::models::Buffer;

use super::matrix::meta::MatrixStore;

pub(crate) fn channel_or_private(buffer: &Buffer) -> bool {
    matches!(buffer.kind.as_str(), "channel" | "private")
}

pub(crate) fn matrix_plugin(buffer: &Buffer) -> bool {
    buffer.plugin == "matrix"
}

pub(crate) fn matrix_room(matrix: &MatrixStore, buffer: &str) -> bool {
    matrix
        .buffer(buffer)
        .is_some_and(|meta| meta.room_id.is_some())
}

pub(crate) fn matrix_buffer(matrix: &MatrixStore, buffer: &str) -> bool {
    matrix.buffer(buffer).is_some()
}
