//! Staging and structural validation for finished MOV/MP4 exports.
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Reserve a unique sibling without opening an existing export or partial.
pub fn create_partial(dest: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut name = dest.file_stem().unwrap_or_default().to_os_string();
        name.push(format!(".partial.{}.{n}", std::process::id()));
        if let Some(ext) = dest.extension() {
            name.push(".");
            name.push(ext);
        }
        let path = dest.with_file_name(name);
        match File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Call after final metadata edits, while the caller still owns the partial.
pub fn validate_muxed_movie(path: &Path) -> Result<Vec<String>, String> {
    moover::verify::validate_output(path)
        .map(|report| report.warnings)
        .map_err(|error| {
            format!(
                "MOV/MP4 validation failed: {error}. Export retained at {}",
                path.display()
            )
        })
}

/// Scratch writers normally discard failed work. Preserve the candidate when
/// its finalized chunk layout fails validation so the reported path stays valid.
pub struct MovieScratch {
    path: PathBuf,
    retain: bool,
}

impl MovieScratch {
    pub fn new(dest: &Path) -> io::Result<(Self, File)> {
        let (path, file) = create_partial(dest)?;
        Ok((
            Self {
                path,
                retain: false,
            },
            file,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn validate(&mut self) -> Result<Vec<String>, String> {
        validate_muxed_movie(&self.path).inspect_err(|_| self.retain = true)
    }
}

impl Drop for MovieScratch {
    fn drop(&mut self) {
        if !self.retain {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    #[test]
    fn rejected_scratch_survives_its_owners_drop() {
        let dest = std::env::temp_dir().join("moover-retention.mov");
        let (mut stage, mut file) = MovieScratch::new(&dest).unwrap();
        file.write_all(b"invalid movie").unwrap();
        drop(file);
        let path = stage.path().to_owned();
        let reason = moover::verify::validate_output(&path).unwrap_err().to_string();
        let error = stage.validate().unwrap_err();
        drop(stage);
        assert!(error.contains(&reason));
        assert!(error.contains(path.to_string_lossy().as_ref()));
        assert_eq!(fs::read(&path).unwrap(), b"invalid movie");
        fs::remove_file(path).unwrap();
    }
}
