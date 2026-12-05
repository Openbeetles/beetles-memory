use super::*;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command};

const ROLE: &str = "BM_MOUNTED_ARCHIVE_CHILD_ROLE";
const ROOT: &str = "BM_MOUNTED_ARCHIVE_CHILD_ROOT";
const TARGET: &str = "BM_MOUNTED_ARCHIVE_CHILD_TARGET";
const TIMEOUT: Duration = Duration::from_secs(60);

struct Worker(Child);

impl Worker {
    fn start(role: &str, root: &Path, target: &Path) -> Self {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(ROLE, role)
            .env(ROOT, root)
            .env(TARGET, target)
            .spawn()
            .unwrap();
        Self(child)
    }

    fn await_mark(&mut self, root: &Path, mark: &str) {
        let start = Instant::now();
        while !root.join(mark).is_file() {
            assert!(
                self.0.try_wait().unwrap().is_none(),
                "worker exited before {mark}"
            );
            assert!(start.elapsed() < TIMEOUT, "worker did not reach {mark}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn interrupt(&mut self) {
        self.0.kill().unwrap();
        assert_eq!(self.0.wait().unwrap().signal(), Some(9));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn signal(root: &Path, mark: &str) {
    fs::write(root.join(mark), []).unwrap();
}

fn wait(root: &Path, mark: &str) {
    let start = Instant::now();
    while !root.join(mark).is_file() {
        assert!(
            start.elapsed() < TIMEOUT,
            "missing controller signal {mark}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pause_for_kill() -> ! {
    loop {
        std::thread::park();
    }
}

fn visible_ids(db: &Connection, runtime: &MemoryRuntime) -> BTreeSet<String> {
    db.prepare(
        "SELECT event_id FROM bm_scoped_events
        WHERE space=?1 AND owner_kind='subject' AND owner=?2 AND subject=?2",
    )
    .unwrap()
    .query_map([runtime.memory_space_id(), runtime.subject_id()], |r| {
        r.get(0)
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn candidate_payloads(root: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("payload"))
        .filter(|payload| payload.is_file())
        .collect()
}

fn reader(root: &Path, target: &Path, runtime: &MemoryRuntime) {
    let db = read_only(target);
    let old = visible_ids(&db, runtime);
    let new: BTreeSet<String> =
        serde_json::from_slice(&fs::read(root.join("new-ids")).unwrap()).unwrap();
    assert_ne!(old, new);
    assert_eq!(replay(runtime), [RAW]);
    signal(root, "reader-mounted");
    wait(root, "hidden-committed");
    assert_eq!(visible_ids(&db, runtime), old);
    assert_eq!(replay(runtime), [RAW]);
    signal(root, "reader-saw-old");

    let start = Instant::now();
    let mut reads = 0;
    loop {
        let ids = visible_ids(&db, runtime);
        reads += 1;
        if ids == new {
            break;
        }
        assert_eq!(ids, old, "reader observed a mixed event generation");
        assert!(
            start.elapsed() < TIMEOUT,
            "new generation was never visible"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(replay(runtime), [RAW, INCOMING]);
    eprintln!(
        "independent reader: {reads} complete event snapshots across publication, {} -> {} events",
        old.len(),
        new.len()
    );
    signal(root, "reader-saw-new");
    wait(root, "gc-killed");
    assert_eq!(replay(runtime), [RAW, INCOMING]);
}

fn child(role: &str, root: &Path, target: &Path) {
    let runtime = open(target, Some(CONVERSATION));
    match role {
        "reader" => reader(root, target, &runtime),
        "writer" => {
            runtime
                .import_memory_space_stream(
                    scope(&runtime),
                    PRIVATE,
                    &root.join("incoming.bm"),
                    |_| {
                        if staged_events(target) >= 128 {
                            signal(root, "hidden-committed");
                            pause_for_kill();
                        }
                        ControlFlow::Continue(())
                    },
                )
                .unwrap();
            panic!("writer published without crossing a committed hidden batch");
        }
        "collector" => {
            let before = retired_events(target);
            for _ in 0..8 {
                maintain(&runtime);
                let after = retired_events(target);
                if after < before {
                    assert!((1..=128).contains(&(before - after)) && after > 0);
                    eprintln!("interrupted collector: retired event rows {before} -> {after}");
                    signal(root, "gc-partial");
                    pause_for_kill();
                }
            }
            panic!("maintenance did not reclaim a partial batch");
        }
        _ => panic!("unknown mounted archive worker"),
    }
}

#[test]
fn independent_mounted_processes_survive_interrupted_publication_and_reclamation() {
    if let Ok(role) = std::env::var(ROLE) {
        child(
            &role,
            Path::new(&std::env::var_os(ROOT).unwrap()),
            Path::new(&std::env::var_os(TARGET).unwrap()),
        );
        return;
    }
    let fixture = Fixture::create();
    let root = &fixture.root;
    let source = open(&fixture.db(), Some(CONVERSATION));
    commit(&source, 1, RAW);
    for revision in 1..=150 {
        update_source_review(&source, revision);
    }
    let path = existing_destination(&fixture, &source);
    let mounted = open(&path, Some(CONVERSATION));
    commit(&source, 2, INCOMING);
    let archive = root.join("incoming.bm");
    let sent = exported(&source, &archive);
    let expected = event_ids(&whole(&source));
    assert!(expected.len() > 256);
    fs::write(root.join("new-ids"), serde_json::to_vec(&expected).unwrap()).unwrap();

    let mut observer = Worker::start("reader", root, &path);
    observer.await_mark(root, "reader-mounted");
    let baseline = generation(&path);
    assert!(candidate_payloads(root).is_empty());
    let mut writer = Worker::start("writer", root, &path);
    writer.await_mark(root, "hidden-committed");
    observer.await_mark(root, "reader-saw-old");
    let abandoned = candidate_payloads(root);
    assert_eq!(
        abandoned.len(),
        1,
        "writer must own one real private candidate"
    );
    assert_eq!(replay(&mounted), [RAW]);
    writer.interrupt();
    assert!(staged_events(&path) >= 128);
    assert_eq!(generation(&path), baseline);
    let reopened = open(&path, Some(CONVERSATION));
    assert_eq!(replay(&reopened), [RAW]);

    assert_eq!(import(&reopened, &archive).unwrap(), sent);
    assert!(
        candidate_payloads(root).is_empty(),
        "orphaned candidate survived the next successful import"
    );
    observer.await_mark(root, "reader-saw-new");
    assert_eq!(replay(&mounted), [RAW, INCOMING]);
    let before = retired_events(&path);
    let mut collector = Worker::start("collector", root, &path);
    collector.await_mark(root, "gc-partial");
    collector.interrupt();
    let partial = retired_events(&path);
    assert!(partial > 0 && partial < before);
    signal(root, "gc-killed");
    assert!(observer.0.wait().unwrap().success());

    let recovered = open(&path, Some(CONVERSATION));
    for _ in 0..32 {
        maintain(&recovered);
        let remaining: i64 = read_only(&path)
            .query_row("SELECT count(*) FROM bm_archive_retired", [], |r| r.get(0))
            .unwrap();
        if remaining == 0 {
            break;
        }
    }
    let db = read_only(&path);
    assert_eq!(
        db.query_row("SELECT count(*) FROM bm_archive_retired", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(retired_events(&path), 0);
    assert_eq!(replay(&recovered), [RAW, INCOMING]);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}
