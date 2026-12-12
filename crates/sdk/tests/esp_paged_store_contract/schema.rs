use super::*;
use sha2::{Digest, Sha256};

fn reseal(bytes: &mut [u8]) {
    let (body, checksum) = bytes.split_at_mut(bytes.len() - 32);
    checksum.copy_from_slice(&Sha256::digest(body));
}

#[test]
fn previous_and_mixed_page_formats_are_rejected_without_repair() {
    let flash = Arc::new(Flash::default());
    let fw = Arc::new(Firmware::default());
    let rt = runtime(flash.clone(), fw.clone());
    rt.finalize_turn(turn(&rt, "schema", 1)).unwrap();
    flash.arm(Cut::Sealed);
    assert_eq!(
        rt.finalize_turn(turn(&rt, "schema", 2))
            .err()
            .expect("power cut")
            .stage(),
        "test_power_cut"
    );
    drop(rt);

    let root = flash.read_file_optional("ep.root", 4096).unwrap().unwrap();
    let wal = flash.read_file_optional("ep.wal", 8192).unwrap().unwrap();
    assert_eq!(&root[..4], b"EPR2");
    assert_eq!(&root[4..8], &28_u32.to_be_bytes());
    assert_eq!(&wal[..4], b"EPW2");
    let mut previous = root.clone();
    previous[..4].copy_from_slice(b"EPR1");
    reseal(&mut previous);
    let mut stale = root.clone();
    stale[4..8].copy_from_slice(&27_u32.to_be_bytes());
    reseal(&mut stale);
    let mut old_wal = wal.clone();
    old_wal[..4].copy_from_slice(b"EPW1");
    reseal(&mut old_wal[..wal.len() - 8]);
    let mut mixed = wal.clone();
    mixed[8..8 + root.len()].copy_from_slice(&previous);
    reseal(&mut mixed[..wal.len() - 8]);

    for (checkpoint, journal) in [
        (&previous, &wal),
        (&stale, &wal),
        (&root, &old_wal),
        (&root, &mixed),
    ] {
        flash
            .write_file_durable("ep.root", checkpoint, true)
            .unwrap();
        flash.write_file_durable("ep.wal", journal, true).unwrap();
        let before = flash.old_files();
        let writes = flash.writes.load(SeqCst);
        assert_eq!(
            handle(flash.clone(), fw.clone()).err().unwrap().stage(),
            "compact_esp_page_store"
        );
        assert_eq!(flash.writes.load(SeqCst), writes);
        assert_eq!(flash.old_files(), before);
    }
}
