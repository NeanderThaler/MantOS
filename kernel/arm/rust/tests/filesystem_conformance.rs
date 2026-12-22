use mantos_core::files::{
    example_image, DirectoryEntry, FileError, ReadOnlyFileSystem, EXAMPLE_HELLO, EXAMPLE_README,
};

#[test]
fn ram_target_reads_the_shared_directory_names_and_file_bytes() {
    let mut file_system = example_image();
    let mut root = [DirectoryEntry::EMPTY; 2];
    assert_eq!(
        ReadOnlyFileSystem::list(&mut file_system, "/", &mut root),
        Ok(2)
    );
    assert_eq!(root[0].name, "hello.txt");
    assert!(!root[0].is_dir);
    assert_eq!(root[0].file_size, EXAMPLE_HELLO.len());
    assert_eq!(root[1].name, "docs");
    assert!(root[1].is_dir);

    let mut docs = [DirectoryEntry::EMPTY; 1];
    assert_eq!(
        ReadOnlyFileSystem::list(&mut file_system, "/docs/", &mut docs),
        Ok(1)
    );
    assert_eq!(docs[0].name, "readme.txt");
    assert!(!docs[0].is_dir);
    assert_eq!(docs[0].file_size, EXAMPLE_README.len());

    let mut hello = [0u8; 64];
    assert_eq!(
        ReadOnlyFileSystem::read(&mut file_system, "/hello.txt", &mut hello),
        Ok(EXAMPLE_HELLO.len())
    );
    assert_eq!(&hello[..EXAMPLE_HELLO.len()], EXAMPLE_HELLO);

    let mut readme = [0u8; 64];
    assert_eq!(
        ReadOnlyFileSystem::read(
            &mut file_system,
            "docs/readme.txt",
            &mut readme,
        ),
        Ok(EXAMPLE_README.len())
    );
    assert_eq!(&readme[..EXAMPLE_README.len()], EXAMPLE_README);
}

#[test]
fn ram_target_reports_missing_paths_and_short_buffers_without_writing() {
    let mut file_system = example_image();
    let mut output = [0xa5u8; 64];
    assert_eq!(
        ReadOnlyFileSystem::read(&mut file_system, "/missing.txt", &mut output),
        Err(FileError::NotFound)
    );
    assert_eq!(output, [0xa5; 64]);
    assert_eq!(
        ReadOnlyFileSystem::list(&mut file_system, "/missing", &mut [DirectoryEntry::EMPTY; 2]),
        Err(FileError::NotFound)
    );

    let mut short = [0xa5u8; 4];
    assert_eq!(
        ReadOnlyFileSystem::read(&mut file_system, "/hello.txt", &mut short),
        Err(FileError::BufferTooSmall)
    );
    assert_eq!(short, [0xa5; 4]);

    let mut one_entry = [DirectoryEntry::EMPTY; 1];
    assert_eq!(
        ReadOnlyFileSystem::list(&mut file_system, "/", &mut one_entry),
        Err(FileError::OutputTooSmall)
    );
    assert_eq!(one_entry[0], DirectoryEntry::EMPTY);
}
