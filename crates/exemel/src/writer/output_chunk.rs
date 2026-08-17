use core::num::NonZeroUsize;

/// The default maximum bytes in one output chunk. Larger chunks mean fewer, larger buffers;
/// smaller ones lower the memory held between pulls. The rustdoc of every `output_chunk_size`
/// option and `docs/SECURITY.md` quote this value.
pub(crate) const DEFAULT_OUTPUT_CHUNK_SIZE: NonZeroUsize = NonZeroUsize::new(65_536).unwrap();
