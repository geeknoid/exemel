#[derive(Debug)]
pub(crate) enum WriterBackend<F, C> {
    Fast(F),
    Configured(C),
}

// Keep configured emission out of the fast path's inlining budget.
#[inline(never)]
pub(crate) fn configured<T, R>(writer: T, operation: impl FnOnce(T) -> R) -> R {
    operation(writer)
}

macro_rules! dispatch {
    ($backend:expr, $writer:ident => $operation:expr) => {
        match $backend {
            crate::writer::writer_backend::WriterBackend::Fast($writer) => $operation,
            crate::writer::writer_backend::WriterBackend::Configured($writer) => {
                crate::writer::writer_backend::configured($writer, |$writer| $operation)
            }
        }
    };
}

pub(crate) use dispatch;
