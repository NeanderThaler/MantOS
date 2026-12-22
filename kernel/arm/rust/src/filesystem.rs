use mantos_core::Diagnostic;

/// A writable filesystem with atomic append semantics.
///
/// A successful call appends the entire `bytes` slice to `path`. If the call
/// fails, the file's previous contents remain unchanged; implementations must
/// not hide a partial append from the caller.
pub trait WritableFileSystem {
    type Error;

    fn append_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), Self::Error>;
}

/// Adapts an atomic filesystem append to the shared diagnostic byte-sink API.
pub struct FileLogWriter<'a, F> {
    backend: F,
    path: &'a str,
}

impl<'a, F> FileLogWriter<'a, F> {
    pub const fn new(backend: F, path: &'a str) -> Self {
        Self { backend, path }
    }

    pub fn backend(&self) -> &F {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut F {
        &mut self.backend
    }

    pub fn path(&self) -> &'a str {
        self.path
    }

    pub fn into_inner(self) -> F {
        self.backend
    }
}

impl<F> Diagnostic for FileLogWriter<'_, F>
where
    F: WritableFileSystem,
{
    type Error = F::Error;

    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.backend.append_file(self.path, bytes)?;
        Ok(bytes.len())
    }
}
