use std::{fs, io::Write, path::Path};

use super::{RuntimeInstallError, install};
use crate::packaged_claurst_runtime::llama_server_name;

fn zip_archive(path: &Path, members: &[(&str, &[u8])]) {
    let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, contents) in members {
        writer.start_file(*name, options).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap();
}

fn tar_archive(path: &Path, members: &[(&str, &[u8])], links: &[(&str, &str)]) {
    let encoder =
        flate2::write::GzEncoder::new(fs::File::create(path).unwrap(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    for (name, contents) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, *contents).unwrap();
    }
    for (name, target) in links {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        builder.append_link(&mut header, name, target).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
}

#[test]
fn flattens_every_archive_into_one_runtime_directory() {
    let work = tempfile::tempdir().unwrap();
    let server = format!("build/bin/{}", llama_server_name());
    zip_archive(
        &work.path().join("llama.zip"),
        &[
            (server.as_str(), b"server"),
            ("build/bin/ggml.dll", b"ggml"),
        ],
    );
    zip_archive(
        &work.path().join("cudart.zip"),
        &[("cudart64_12.dll", b"cuda")],
    );
    let directory = work.path().join("llama-cpp/b1-abc");
    let executable = install(
        &[
            work.path().join("llama.zip"),
            work.path().join("cudart.zip"),
        ],
        &directory,
    )
    .unwrap();
    assert_eq!(executable, directory.join(llama_server_name()));
    assert_eq!(fs::read(executable).unwrap(), b"server");
    assert_eq!(
        fs::read(directory.join("cudart64_12.dll")).unwrap(),
        b"cuda"
    );
    assert!(!work.path().join("llama-cpp/b1-abc.extract").exists());
}

#[test]
fn resolves_tar_symlinks_to_copies_of_their_archived_targets() {
    let work = tempfile::tempdir().unwrap();
    let archive = work.path().join("llama.tar.gz");
    let server = format!("llama-b1/{}", llama_server_name());
    tar_archive(
        &archive,
        &[
            (server.as_str(), b"server"),
            ("llama-b1/libllama.so.0", b"lib"),
        ],
        &[("llama-b1/libllama.so", "libllama.so.0")],
    );
    let directory = work.path().join("runtime");
    install(&[archive], &directory).unwrap();
    assert_eq!(fs::read(directory.join("libllama.so")).unwrap(), b"lib");
}

#[test]
fn refuses_repeated_members_links_outside_the_archive_and_a_missing_server() {
    let work = tempfile::tempdir().unwrap();
    let repeated = work.path().join("repeated.zip");
    zip_archive(&repeated, &[("a/ggml.dll", b"1"), ("b/ggml.dll", b"2")]);
    assert!(matches!(
        install(&[repeated], &work.path().join("one")),
        Err(RuntimeInstallError::UnsafeMember(_))
    ));
    let escaping = work.path().join("escaping.tar.gz");
    let server = llama_server_name();
    tar_archive(
        &escaping,
        &[(server, b"server")],
        &[("libx.so", "../../etc/passwd")],
    );
    assert!(matches!(
        install(&[escaping], &work.path().join("two")),
        Err(RuntimeInstallError::UnsafeMember(_))
    ));
    let serverless = work.path().join("serverless.zip");
    zip_archive(&serverless, &[("ggml.dll", b"1")]);
    assert!(matches!(
        install(&[serverless], &work.path().join("three")),
        Err(RuntimeInstallError::MissingServer(_))
    ));
    assert!(!work.path().join("three").exists());
    assert!(!work.path().join("three.extract").exists());
}
