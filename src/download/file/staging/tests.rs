use super::{displaced_candidates, staging_path};

#[test]
fn displaced_candidates_are_the_staging_files_and_backups_of_one_destination() {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("IMG_0001.JPG");
    let v1 = staging_path(&copy, b"v1", ".kei-part").unwrap();
    let v2 = staging_path(&copy, b"v2", ".kei-part").unwrap();
    let name = |path: &std::path::Path, extra: &str| {
        let mut name = path.as_os_str().to_os_string();
        name.push(extra);
        std::path::PathBuf::from(name)
    };
    let backup = name(&v2, ".repair-backup");
    let numbered = name(&v2, ".repair-backup-3");
    for path in [&v1, &v2, &backup, &numbered] {
        std::fs::write(path, b"x").unwrap();
    }
    // Not candidates: another destination's staging file, another suffix,
    // a name with something after the backup number, and the copy itself.
    let other = staging_path(&dir.path().join("IMG_0002.JPG"), b"v1", ".kei-part").unwrap();
    let unrelated = [
        other,
        staging_path(&copy, b"v1", ".other").unwrap(),
        name(&v2, ".repair-backup-3x"),
        name(&v2, ".repair-backup-"),
        copy.clone(),
    ];
    for path in &unrelated {
        std::fs::write(path, b"x").unwrap();
    }

    let mut expected = vec![v1, v2, backup, numbered];
    expected.sort();
    assert_eq!(displaced_candidates(&copy, ".kei-part").unwrap(), expected);
    assert!(
        displaced_candidates(&dir.path().join("gone/IMG.JPG"), ".kei-part")
            .unwrap()
            .is_empty()
    );
}
