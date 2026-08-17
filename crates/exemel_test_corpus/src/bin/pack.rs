//! Packs a raw conformance-suite directory into the vendored `<suite>.tar.zst` archive.
//!
//! Usage: `cargo run -p exemel_test_corpus --bin pack -- <src-dir> <out.tar.zst> [<arcname>]`
//!
//! `arcname` (default: the source directory's file name) is the single top-level directory in
//! the archive. [`exemel_test_corpus::ensure`](exemel_test_corpus) extracts vendored suites beneath
//! `unpacked-<fingerprint>/`; OASIS is fetched separately beneath `unpacked/`. This is a
//! maintainer tool used when refreshing a vendored suite; the archives it produces are committed
//! via Git LFS.
#![expect(
    clippy::expect_used,
    reason = "maintainer CLI tool: panicking with a clear message on bad input/IO is fine"
)]

use std::env;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};

fn default_arcname(src: &Path) -> String {
    src.file_name()
        .expect("source has no file name")
        .to_string_lossy()
        .into_owned()
}

fn write_archive(src: &Path, out: impl Write, arcname: &str) -> io::Result<()> {
    // Level 19 is a strong ratio for highly-repetitive XML while staying quick enough for a manual
    // refresh; the corpora compress ~80x.
    let encoder = zstd::stream::write::Encoder::new(out, 19)?;
    let encoder = write_tar(src, encoder, arcname)?;
    let mut out = encoder.finish()?;
    out.flush()
}

fn write_tar<W: Write>(src: &Path, out: W, arcname: &str) -> io::Result<W> {
    let mut builder = tar::Builder::new(out);
    builder.mode(tar::HeaderMode::Deterministic);
    builder.follow_symlinks(false);
    let mut pending = vec![(src.to_path_buf(), Path::new(arcname).to_path_buf())];
    while let Some((source, target)) = pending.pop() {
        let metadata = fs::symlink_metadata(&source)?;
        if metadata.is_dir() {
            builder.append_dir(&target, &source)?;
            let mut entries = fs::read_dir(&source)?.collect::<io::Result<Vec<_>>>()?;
            entries.sort_by_key(fs::DirEntry::file_name);
            for entry in entries.into_iter().rev() {
                if matches!(entry.file_name().to_str(), Some(".git" | ".hg" | ".svn")) {
                    continue;
                }
                pending.push((entry.path(), target.join(entry.file_name())));
            }
        } else if metadata.is_file() {
            builder.append_path_with_name(&source, &target)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "corpus source is not a regular file or directory: {}",
                    source.display()
                ),
            ));
        }
    }
    builder.into_inner()
}

fn pack(src: &Path, out: &Path, arcname: &str) -> io::Result<()> {
    ensure_output_outside_source(src, out)?;
    publish_archive(out, |writer| write_archive(src, writer, arcname))
}

fn resolve_path(path: &Path) -> io::Result<PathBuf> {
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        match fs::canonicalize(current) {
            Ok(mut base) => {
                for component in tail.into_iter().rev() {
                    base.push(component);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = current.file_name() else {
                    return Err(error);
                };
                tail.push(name.to_os_string());
                current = current
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
            }
            Err(error) => return Err(error),
        }
    }
}

fn ensure_output_outside_source(src: &Path, out: &Path) -> io::Result<()> {
    let canonical_src = fs::canonicalize(src)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let resolved_out = resolve_path(out)?;
    let resolved_parent = resolve_path(parent)?;
    if resolved_out.starts_with(&canonical_src) || resolved_parent.starts_with(&canonical_src) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "archive destination {} must not be inside source {}",
                out.display(),
                src.display()
            ),
        ));
    }
    Ok(())
}

fn publish_archive(
    out: &Path,
    write: impl FnOnce(&mut BufWriter<fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = parent.join(format!(
        ".exemel-pack-{}-{}.tmp",
        process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        let mut writer = BufWriter::new(file);
        write(&mut writer)?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        fs::rename(&temporary, out)
    })();
    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_file(&temporary) {
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "{error}; could not remove {}: {cleanup}",
                    temporary.display()
                ),
            ));
        }
        return Err(error);
    }
    Ok(())
}

fn run(args: impl IntoIterator<Item = String>) -> io::Result<()> {
    let mut args = args.into_iter();
    let src = args
        .next()
        .expect("usage: pack <src-dir> <out.tar.zst> [arcname]");
    let out = args
        .next()
        .expect("usage: pack <src-dir> <out.tar.zst> [arcname]");
    let src = Path::new(&src);
    let out = Path::new(&out);
    let arcname = args.next().unwrap_or_else(|| default_arcname(src));

    pack(src, out, &arcname)?;

    let bytes = fs::metadata(out)?.len();
    println!(
        "packed {} -> {} ({bytes} bytes, arcname {arcname})",
        src.display(),
        out.display()
    );
    Ok(())
}

fn main() -> io::Result<()> {
    run(env::args().skip(1))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures and assertions")]

    use super::{default_arcname, pack, publish_archive, write_archive, write_tar};
    use std::fs;
    use std::io::{self, BufWriter, Write};
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::process;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".test-output")
                .join(format!(
                    "pack-unit-{}-{}",
                    process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn pack_writes_single_top_level_archive() {
        let scratch = Scratch::new();
        let src = scratch.path.join("source-dir");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("case.xml"), "<doc/>").unwrap();
        let input = fs::File::open(src.join("case.xml")).unwrap();
        input
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1)))
            .unwrap();
        assert_eq!(default_arcname(&src), "source-dir");

        let out = scratch.path.join("out.tar.zst");
        pack(&src, &out, "suite").unwrap();
        assert!(fs::metadata(&out).unwrap().len() > 0);
        let repeated = scratch.path.join("repeated.tar.zst");
        input
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(3600)))
            .unwrap();
        pack(&src, &repeated, "suite").unwrap();
        assert_eq!(fs::read(&out).unwrap(), fs::read(&repeated).unwrap());
        let file = fs::File::open(out).unwrap();
        let decoder = zstd::stream::read::Decoder::new(file).unwrap();
        let mut archive = tar::Archive::new(decoder);
        let names: Vec<_> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                assert_eq!(entry.header().uid().unwrap(), 0);
                assert_eq!(entry.header().gid().unwrap(), 0);
                entry.path().unwrap().to_string_lossy().into_owned()
            })
            .collect();
        assert_eq!(names, ["suite", "suite/case.xml"]);
    }

    #[test]
    fn pack_omits_version_control_metadata_but_keeps_fixture_content() {
        let scratch = Scratch::new();
        let src = scratch.path.join("source");
        fs::create_dir_all(src.join(".git/objects")).unwrap();
        fs::write(src.join(".git/objects/private"), "not fixture data").unwrap();
        fs::write(src.join(".hg"), "not fixture data").unwrap();
        fs::write(src.join("case.xml"), "<expected/>").unwrap();
        fs::create_dir_all(src.join("nested/.svn")).unwrap();
        fs::write(src.join("nested/input.xml"), "<input/>").unwrap();
        fs::write(src.join("other.xml"), "<other/>").unwrap();
        let bytes = write_tar(&src, Vec::new(), "suite").unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let mut members = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            let mut content = String::new();
            io::Read::read_to_string(&mut entry, &mut content).unwrap();
            members.push((path, entry.header().entry_type(), content));
        }
        assert_eq!(
            members,
            [
                ("suite".into(), tar::EntryType::Directory, String::new()),
                (
                    "suite/case.xml".into(),
                    tar::EntryType::Regular,
                    "<expected/>".into()
                ),
                (
                    "suite/nested".into(),
                    tar::EntryType::Directory,
                    String::new()
                ),
                (
                    "suite/nested/input.xml".into(),
                    tar::EntryType::Regular,
                    "<input/>".into()
                ),
                (
                    "suite/other.xml".into(),
                    tar::EntryType::Regular,
                    "<other/>".into()
                ),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn pack_rejects_source_symlinks_without_replacing_the_archive() {
        let scratch = Scratch::new();
        let src = scratch.path.join("source");
        fs::create_dir(&src).unwrap();
        let outside = scratch.path.join("outside.xml");
        fs::write(&outside, "<outside/>").unwrap();
        symlink(&outside, src.join("case.xml")).unwrap();
        let out = scratch.path.join("out.tar.zst");
        fs::write(&out, "previous archive").unwrap();
        let error = pack(&src, &out, "suite").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&out).unwrap(), b"previous archive");
    }

    struct FailingWriter {
        fail_write: bool,
    }

    #[derive(Debug)]
    struct RejectTarTerminator;

    impl Write for RejectTarTerminator {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.len() >= 512 && buf.iter().all(|byte| *byte == 0) {
                Err(io::Error::other("injected tar finalization failure"))
            } else {
                Ok(buf.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Write for FailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.fail_write {
                Err(io::Error::other("injected final write failure"))
            } else {
                Ok(buf.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("injected flush failure"))
        }
    }

    #[test]
    fn archive_finalization_propagates_late_output_failures() {
        let scratch = Scratch::new();
        let src = scratch.path.join("failures");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("case.xml"), "<doc/>").unwrap();
        let error = write_tar(&src, RejectTarTerminator, "suite").unwrap_err();
        assert_eq!(error.to_string(), "injected tar finalization failure");
        let error = write_archive(&src, FailingWriter { fail_write: true }, "suite").unwrap_err();
        assert_eq!(error.to_string(), "injected final write failure");
        let error = write_archive(
            &src,
            BufWriter::new(FailingWriter { fail_write: true }),
            "suite",
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "injected final write failure");
        let error = write_archive(&src, FailingWriter { fail_write: false }, "suite").unwrap_err();
        assert_eq!(error.to_string(), "injected flush failure");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_refresh_reports_a_temporary_file_it_cannot_remove() {
        let scratch = Scratch::new();
        let out = scratch.path.join("published.tar.zst");
        let error = publish_archive(&out, |_| {
            for entry in fs::read_dir(&scratch.path)? {
                fs::remove_file(entry?.path())?;
            }
            Err(io::Error::other("injected write failure"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        let message = error.to_string();
        assert!(
            message.starts_with("injected write failure; could not remove ")
                && message.contains(".exemel-pack-"),
            "{message}"
        );
        assert!(!out.exists());
    }

    #[test]
    fn failed_refreshes_preserve_published_archive_bytes() {
        let scratch = Scratch::new();
        let src = scratch.path.join("source");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("case.xml"), "<replacement/>").unwrap();
        let out = scratch.path.join("published.tar.zst");
        let previous = b"previous usable archive";
        fs::write(&out, previous).unwrap();
        assert!(pack(&scratch.path.join("missing"), &out, "suite").is_err());
        assert_eq!(fs::read(&out).unwrap(), previous);
        assert!(pack(&src, &out, "../invalid").is_err());
        assert_eq!(fs::read(&out).unwrap(), previous);
        let error = publish_archive(&out, |writer| {
            writer.write_all(b"partial replacement")?;
            write_archive(&src, FailingWriter { fail_write: false }, "suite")
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "injected flush failure");
        assert_eq!(fs::read(&out).unwrap(), previous);
        assert!(fs::read_dir(&scratch.path).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".exemel-pack-")
        }));
        pack(&src, &out, "suite").unwrap();
        assert_ne!(fs::read(&out).unwrap(), previous);
    }

    #[test]
    fn pack_rejects_destinations_inside_source_before_creating_temporary_files() {
        let scratch = Scratch::new();
        let src = scratch.path.join("suite");
        let nested = src.join("nested");
        let sibling_dir = scratch.path.join("sibling");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&sibling_dir).unwrap();
        fs::write(src.join("case.xml"), "<doc/>").unwrap();

        let existing = src.join("existing.tar.zst");
        let existing_bytes = b"pre-existing archive";
        fs::write(&existing, existing_bytes).unwrap();

        let direct = src.join("out.tar.zst");
        let nested_out = nested.join("out.tar.zst");
        let relative_back = sibling_dir.join("..").join("suite").join("rel.tar.zst");
        let relative_nested = src.join("nested").join("..").join("existing.tar.zst");

        for destination in [
            &direct,
            &nested_out,
            &relative_back,
            &relative_nested,
            &existing,
            &src,
        ] {
            let error = pack(&src, destination, "suite").unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidInput,
                "{}",
                destination.display()
            );
        }

        // Existing file inside source must remain untouched and no temporary files may be left behind.
        assert_eq!(fs::read(&existing).unwrap(), existing_bytes);
        assert!(!direct.exists());
        assert!(!nested_out.exists());
        for dir in [&src, &nested, &sibling_dir] {
            assert!(fs::read_dir(dir).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".exemel-pack-")
            }));
        }

        // Sibling output outside the source tree remains deterministic.
        fs::remove_file(&existing).unwrap();
        let sibling_a = scratch.path.join("suite-a.tar.zst");
        let sibling_b = scratch.path.join("suite-b.tar.zst");
        pack(&src, &sibling_a, "suite").unwrap();
        pack(&src, &sibling_b, "suite").unwrap();
        assert_eq!(fs::read(&sibling_a).unwrap(), fs::read(&sibling_b).unwrap());
    }

    #[test]
    fn resolve_path_propagates_non_not_found_and_nameless_not_found_errors() {
        let scratch = Scratch::new();
        let file = scratch.path.join("regular");
        fs::write(&file, b"content").unwrap();

        let empty_err = super::resolve_path(Path::new("")).unwrap_err();
        assert_eq!(empty_err.kind(), io::ErrorKind::NotFound);

        let not_dir_err = super::resolve_path(&file.join("child")).unwrap_err();
        assert_ne!(not_dir_err.kind(), io::ErrorKind::NotFound);
    }
}
