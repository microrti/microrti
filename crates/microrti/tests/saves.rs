//! End-to-end: federation saves in files (4.1.2, 4.19 to 4.35). With `save_directory`, every save the
//! RTI takes is a file that outlives the federation execution and the RTI, and Request Federation Restore
//! reads it back; names chosen by federates never become paths; a directory, a file or a snapshot that
//! cannot be used is reported without harm.
//!
//! The restart of the `microrti` process itself is in `binary.rs`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use common::admin;
use common::{Federate, TestRti, wait_until};
use microrti::{
    FileSnapshotStore, RtiServer, ServerError, ServerSettings, SettingsError, SnapshotStore, TransportKind,
};
use microrti_client::{
    AttributeHandleSet, Callback, ExceptionKind, FomModule, ResignAction, SaveFailureReason,
};
use serde_json::{Value, json};

fn restaurant() -> FomModule {
    FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
}

/// A directory of its own in the temporary directory of the system, removed with its content on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("microrti-saves-{}-{unique}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create a temporary directory");
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The names in a directory, sorted.
fn entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("list a directory")
        .map(|entry| entry.expect("a directory entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// An RTI on the loopback interface whose saves go to `directory`, or stay in memory.
fn start(directory: Option<&Path>) -> TestRti {
    TestRti::with(|settings| settings.save_directory = directory.map(Path::to_owned))
}

/// Federates that create (the first one) and join the federation execution `federation`, each with the
/// federate name and federate type given.
fn join<const N: usize>(rti: &TestRti, federation: &str, members: [(&str, &str); N]) -> [Federate; N] {
    std::array::from_fn(|index| {
        let (name, federate_type) = members[index];
        let federate = Federate::connect(&rti.address(TransportKind::Tcp));
        if index == 0 {
            federate.rti.create_federation_execution(federation, &restaurant()).unwrap();
        }
        federate.rti.join_federation_execution_with_name(name, federate_type, federation).unwrap();
        federate
    })
}

fn leave(rti: TestRti, federation: &str, members: impl IntoIterator<Item = Federate>) {
    for federate in members {
        federate.rti.resign_federation_execution(ResignAction::CancelThenDeleteThenDivest).unwrap();
        let _ = federate.rti.destroy_federation_execution(federation);
        federate.disconnect();
    }
    rti.shutdown();
}

fn count(federate: &Federate, predicate: impl Fn(&Callback) -> bool) -> usize {
    federate.callbacks().iter().filter(|callback| predicate(callback)).count()
}

/// Waits until `federate` has received `target` callbacks that satisfy `predicate`; returns the last.
fn wait_count(
    federate: &Federate,
    what: &str,
    target: usize,
    predicate: impl Fn(&Callback) -> bool,
) -> Callback {
    wait_until(what, || count(federate, &predicate) >= target);
    let matching: Vec<Callback> =
        federate.callbacks().into_iter().filter(|callback| predicate(callback)).collect();
    assert_eq!(matching.len(), target, "{what}: {matching:?}");
    matching.into_iter().next_back().expect("one callback at least")
}

fn save_ended(callback: &Callback) -> bool {
    matches!(callback, Callback::FederationSaved | Callback::FederationNotSaved { .. })
}

/// A federation save of every member, requested by the first one; every member saves successfully.
/// Returns how it ended (Federation Saved, 4.23), which is the same for every member.
fn save(members: &[&Federate], label: &str) -> Callback {
    let instructed =
        |callback: &Callback| matches!(callback, Callback::InitiateFederateSave { label: l } if l == label);
    let before: Vec<(usize, usize)> =
        members.iter().map(|federate| (count(federate, instructed), count(federate, save_ended))).collect();
    members[0].rti.request_federation_save(label).unwrap();
    for (federate, (instructions, _)) in members.iter().zip(&before) {
        wait_count(federate, "the instruction to save", instructions + 1, instructed);
        federate.rti.federate_save_begun().unwrap();
        federate.rti.federate_save_complete().unwrap();
    }
    let outcomes: Vec<Callback> = members
        .iter()
        .zip(&before)
        .map(|(federate, (_, ended))| wait_count(federate, "the end of the save", ended + 1, save_ended))
        .collect();
    assert!(outcomes.iter().all(|outcome| *outcome == outcomes[0]), "{outcomes:?}");
    outcomes[0].clone()
}

fn unable_to_save(callback: &Callback) -> bool {
    matches!(callback, Callback::FederationNotSaved { reason } if *reason == SaveFailureReason::RtiUnableToSave)
}

/// Request Federation Restore by `members[requester]`. `None` when the request is refused (4.28);
/// otherwise every member restores successfully and the names of the saved federates they take over
/// are returned (4.30), in the order of `members`.
fn restore(members: &[&Federate], requester: usize, label: &str) -> Option<Vec<String>> {
    let confirmed = |callback: &Callback| {
        matches!(callback,
            Callback::RequestFederationRestoreSucceeded { label: l } | Callback::RequestFederationRestoreFailed { label: l }
            if l == label)
    };
    let begun = |callback: &Callback| matches!(callback, Callback::FederationRestoreBegun);
    let instructed = |callback: &Callback| matches!(callback, Callback::InitiateFederateRestore { label: l, .. } if l == label);
    let restored = |callback: &Callback| matches!(callback, Callback::FederationRestored);
    let asker = members[requester];
    let confirmations = count(asker, confirmed);
    let before: Vec<(usize, usize, usize)> = members
        .iter()
        .map(|federate| (count(federate, begun), count(federate, instructed), count(federate, restored)))
        .collect();
    asker.rti.request_federation_restore(label).unwrap();
    let confirmation = wait_count(asker, "the confirmation of the restore", confirmations + 1, confirmed);
    if matches!(confirmation, Callback::RequestFederationRestoreFailed { .. }) {
        return None;
    }
    let mut names = Vec::new();
    for (federate, (begins, instructions, _)) in members.iter().zip(&before) {
        wait_count(federate, "the beginning of the restore", begins + 1, begun);
        let Callback::InitiateFederateRestore { federate_name, .. } =
            wait_count(federate, "the instruction to restore", instructions + 1, instructed)
        else {
            unreachable!()
        };
        names.push(federate_name);
        federate.rti.federate_restore_complete().unwrap();
    }
    for (federate, (_, _, ends)) in members.iter().zip(&before) {
        wait_count(federate, "the end of the restore", ends + 1, restored);
    }
    Some(names)
}

#[test]
fn a_save_in_a_file_is_restored_by_an_rti_started_again() {
    let saves = TempDir::new("restart");
    let first = start(Some(&saves.path));
    let [a, b] = join(&first, "Persist", [("A", "Cook"), ("B", "Guest")]);
    // Part of the federation state that the save holds: an object instance of A.
    let soda = a.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = a.rti.get_attribute_handle(&soda, "NumberCups").unwrap();
    let attributes: AttributeHandleSet = [cups].into_iter().collect();
    a.rti.publish_object_class_attributes(&soda, &attributes).unwrap();
    let instance = a.rti.register_object_instance(&soda).unwrap();
    let instance_name = a.rti.get_object_instance_name(&instance).unwrap();
    assert_eq!(save(&[&a, &b], "S"), Callback::FederationSaved);
    let file = FileSnapshotStore::open(&saves.path).unwrap().path_of("Persist", "S");
    assert!(fs::read(&file).unwrap().starts_with(b"MRTISNAP"), "{}", file.display());
    leave(first, "Persist", [a, b]);

    // Another RTI, the same directory: a new federation execution of that name with federates of the
    // same types is restored to the saved state (4.1.2, 4.27 to 4.32).
    let second = start(Some(&saves.path));
    let [c, d] = join(&second, "Persist", [("C", "Cook"), ("D", "Guest")]);
    let unknown = c.rti.get_object_instance_handle(&instance_name).unwrap_err();
    assert_eq!(unknown.kind, ExceptionKind::ObjectInstanceNotKnown, "{unknown}");
    assert_eq!(restore(&[&c, &d], 1, "S"), Some(vec!["A".to_owned(), "B".to_owned()]));
    assert_eq!(c.rti.get_object_instance_handle(&instance_name).unwrap(), instance);
    leave(second, "Persist", [c, d]);

    // Without save_directory a new RTI knows no save: the file made the difference.
    let third = start(None);
    let [e, f] = join(&third, "Persist", [("E", "Cook"), ("F", "Guest")]);
    assert_eq!(restore(&[&e, &f], 0, "S"), None);
    leave(third, "Persist", [e, f]);
}

/// The event log of the administration API tells how each save (4.23) and each restore (4.32) ended, once
/// for the federation execution, whatever the number of federates that are told.
#[test]
fn the_end_of_every_save_and_restore_is_an_event() {
    let base = TempDir::new("events");
    let saves = base.path.join("saves");
    let directory = saves.clone();
    let (rti, api) = admin::start(move |settings| settings.save_directory = Some(directory));
    let [a, b] = join(&rti, "Told", [("A", "test"), ("B", "test")]);
    // The details of the events of a kind, oldest first.
    let events = |kind: &str| -> Vec<Value> {
        let page = api.get(&format!("/v1/events?kind={kind}&federation=Told")).data();
        let events = page["items"].as_array().unwrap();
        events.iter().rev().map(|event| event["details"][kind].clone()).collect()
    };
    let count_of = |kind: &str| events(kind).len();
    let nth = |kind: &str, count: usize| -> Value {
        wait_until(kind, || {
            // Well below the rate limit of the API.
            std::thread::sleep(std::time::Duration::from_millis(50));
            count_of(kind) >= count
        });
        events(kind)[count - 1].clone()
    };
    let instructed = |federate: &Federate, label: &str| {
        federate.wait_for(
            "the instruction to save",
            |callback| matches!(callback, Callback::InitiateFederateSave { label: l } if l == label),
        );
    };

    // A save that succeeds.
    assert_eq!(save(&[&a, &b], "S"), Callback::FederationSaved);
    assert_eq!(nth("save_completed", 1), json!({ "label": "S" }));
    let page = api.get("/v1/events?kind=save_completed").data();
    let event = &page["items"][0];
    assert_eq!((&event["level"], &event["federation"]), (&json!("info"), &json!("Told")));
    for field in ["federate", "session", "host"] {
        assert!(event.get(field).is_none(), "it is about no federate in particular: {event}");
    }
    // One that a federate fails.
    a.rti.request_federation_save("T").unwrap();
    for federate in [&a, &b] {
        instructed(federate, "T");
        federate.rti.federate_save_begun().unwrap();
    }
    a.rti.federate_save_complete().unwrap();
    b.rti.federate_save_not_complete().unwrap();
    let failed = nth("save_failed", 1);
    assert_eq!(failed, json!({ "label": "T", "reason": "federate_reported_failure_during_save" }));
    // One that the RTI cannot write.
    let aside = base.path.join("aside");
    fs::rename(&saves, &aside).unwrap();
    fs::write(&saves, "not a directory").unwrap();
    assert!(unable_to_save(&save(&[&a, &b], "U")));
    let failed = nth("save_failed", 2);
    assert_eq!(failed["label"], "U");
    let reason = failed["reason"].as_str().unwrap();
    assert!(reason.starts_with("rti_unable_to_save: ") && reason.contains("saves"), "{reason}");
    fs::remove_file(&saves).unwrap();
    fs::rename(&aside, &saves).unwrap();

    // A restore that succeeds, one that a federate aborts, and one that is refused.
    assert!(restore(&[&a, &b], 0, "S").is_some());
    assert_eq!(nth("restore_completed", 1), json!({ "label": "S" }));
    a.rti.request_federation_restore("S").unwrap();
    wait_until("the second restore", || {
        count(&b, |callback| matches!(callback, Callback::InitiateFederateRestore { .. })) == 2
    });
    b.rti.abort_federation_restore().unwrap();
    assert_eq!(nth("restore_failed", 1), json!({ "label": "S", "reason": "restore_aborted" }));
    assert_eq!(restore(&[&a, &b], 0, "never saved"), None);
    assert_eq!(nth("restore_failed", 2)["label"], "never saved");

    // A save whose only federate goes: nobody is left to be told.
    b.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    a.rti.request_federation_save("V").unwrap();
    instructed(&a, "V");
    let sessions = api.get("/v1/sessions?federation=Told").data();
    let session = sessions["items"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(api.send("DELETE", &format!("/v1/sessions/{session}"), &[], None).status, 200);
    let failed = nth("save_failed", 3);
    assert_eq!(failed, json!({ "label": "V", "reason": "the federates that took part are gone" }));

    // Each of them once.
    let totals = [
        "save_requested",
        "save_completed",
        "save_failed",
        "restore_requested",
        "restore_completed",
        "restore_failed",
    ]
    .map(count_of);
    assert_eq!(totals, [4, 1, 3, 2, 1, 2]);
    b.rti.destroy_federation_execution("Told").unwrap();
    b.disconnect();
    rti.shutdown();
}

#[test]
fn federation_names_and_labels_never_leave_the_save_directory() {
    let base = TempDir::new("names");
    let saves = base.path.join("saves");
    let rti = start(Some(&saves));
    assert_eq!(entries(&base.path), ["saves"], "the directory is created at the start");
    let federation = "../../Lunch / C:\\ ✓";
    let [a, b] = join(&rti, federation, [("A", "test"), ("B", "test")]);
    let long = "x/".repeat(3000);
    let labels = ["../escape", "/etc/passwd", "..", "", "a\\b\0c", "CON", "Ünïcödé label ✓", &long];
    for label in labels {
        assert_eq!(save(&[&a, &b], label), Callback::FederationSaved, "{label:?}");
    }
    let files = entries(&saves);
    assert_eq!(files.len(), labels.len(), "one file per save: {files:?}");
    assert!(files.iter().all(|file| file.ends_with(".snapshot") && !file.starts_with('.')), "{files:?}");
    assert_eq!(entries(&base.path), ["saves"], "nothing is written outside the directory");
    for label in labels {
        assert_eq!(restore(&[&a, &b], 1, label), Some(vec!["A".to_owned(), "B".to_owned()]), "{label:?}");
    }
    leave(rti, federation, [a, b]);
}

#[test]
fn every_key_has_a_file_of_its_own_in_the_directory() {
    let base = TempDir::new("keys");
    let directory = base.path.join("saves");
    let mut store = FileSnapshotStore::open(&directory).unwrap();
    assert_eq!(store.directory(), directory);
    assert!(entries(&directory).is_empty(), "nothing is left of the check that the directory is writable");
    let long = "y".repeat(10_000);
    let keys: Vec<(&str, &str)> = vec![
        ("Lunch", "S"),
        // Different keys on a file system that ignores case.
        ("lunch", "S"),
        ("LUNCH", "s"),
        ("Lunch", "s"),
        // Different keys with the same readable part.
        ("Lunch", "S "),
        ("Lunch", "S."),
        ("Lunch.S", ""),
        ("a", "bc"),
        ("ab", "c"),
        ("../..", "../.."),
        ("/", "/"),
        ("", ""),
        (&long, &long),
    ];
    for (index, (federation, label)) in keys.iter().enumerate() {
        store.store(federation, label, &[index as u8; 3]).unwrap();
    }
    for (index, (federation, label)) in keys.iter().enumerate() {
        assert_eq!(store.load(federation, label), Ok(Some(vec![index as u8; 3])), "{federation:?} {label:?}");
        assert_eq!(store.exists(federation, label), Ok(true));
        assert_eq!(store.path_of(federation, label).parent(), Some(directory.as_path()));
    }
    assert_eq!(entries(&directory).len(), keys.len());
    assert_eq!(entries(&base.path), ["saves"]);
    assert_eq!(store.load("Lunch", "nothing"), Ok(None));
    assert_eq!(store.exists("Lunch", "nothing"), Ok(false));

    // A save replaces the one with the same key, and no temporary file stays behind.
    store.store("Lunch", "S", b"replaced").unwrap();
    assert_eq!(store.load("Lunch", "S"), Ok(Some(b"replaced".to_vec())));
    let files = entries(&directory);
    assert_eq!(files.len(), keys.len());
    assert!(files.iter().all(|file| file.ends_with(".snapshot")), "{files:?}");

    // Another store on the same directory, as after a restart, finds the saves.
    let mut again = FileSnapshotStore::open(&directory).unwrap();
    assert_eq!(again.load("lunch", "S"), Ok(Some(vec![1; 3])));
    assert_eq!(again.delete("Lunch", "S"), Ok(true));
    assert_eq!(again.delete("Lunch", "S"), Ok(false));
    assert_eq!(store.exists("Lunch", "S"), Ok(false));
    assert_eq!(store.load("Lunch", "S"), Ok(None));
    assert_eq!(store.load("lunch", "S"), Ok(Some(vec![1; 3])), "only that key is gone");
}

#[test]
fn an_unusable_save_directory_stops_the_start_of_the_rti() {
    let base = TempDir::new("unusable");
    let file = base.path.join("file");
    fs::write(&file, "not a directory").unwrap();
    let refused = |directory: PathBuf, expected: &str| {
        let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
        settings.save_directory = Some(directory.clone());
        match RtiServer::start(settings) {
            Err(ServerError::Settings(SettingsError::Invalid { key, message })) => {
                assert_eq!(key, "save_directory", "{message}");
                assert!(message.contains(expected), "`{expected}` is missing in: {message}");
                assert!(message.contains(&directory.display().to_string()), "{message}");
            }
            other => panic!("{}: {other:?}", directory.display()),
        }
    };
    refused(file.clone(), "is not a directory");
    refused(file.join("saves"), "cannot create the directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = base.path.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // A process with the privileges of the administrator writes there all the same.
        if fs::write(locked.join("probe"), "").is_err() {
            refused(locked.clone(), "cannot write in the directory");
        } else {
            eprintln!("skipped: this process can write in a read-only directory");
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A directory that does not exist yet is created, with its parents.
    let nested = base.path.join("a").join("b").join("saves");
    let rti = start(Some(&nested));
    assert!(nested.is_dir());
    assert!(entries(&nested).is_empty());
    rti.shutdown();
}

#[test]
fn a_save_the_rti_cannot_write_or_read_is_reported_to_the_federates() {
    let base = TempDir::new("failing");
    let saves = base.path.join("saves");
    let rti = start(Some(&saves));
    let [a, b] = join(&rti, "Fragile", [("A", "test"), ("B", "test")]);
    let names = Some(vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(save(&[&a, &b], "S"), Callback::FederationSaved);

    // The directory is replaced by a file: nothing can be written there, nor read (4.23, 4.28).
    let aside = base.path.join("aside");
    fs::rename(&saves, &aside).unwrap();
    fs::write(&saves, "not a directory").unwrap();
    assert!(unable_to_save(&save(&[&a, &b], "T")));
    assert_eq!(restore(&[&a, &b], 1, "S"), None);
    fs::remove_file(&saves).unwrap();
    fs::rename(&aside, &saves).unwrap();
    assert_eq!(restore(&[&a, &b], 1, "S"), names);

    // The file of a save cannot be replaced: no temporary file stays behind.
    let store = FileSnapshotStore::open(&saves).unwrap();
    let blocked = store.path_of("Fragile", "U");
    fs::create_dir(&blocked).unwrap();
    assert!(unable_to_save(&save(&[&a, &b], "U")));
    let mut expected = vec![
        store.path_of("Fragile", "S").file_name().unwrap().to_string_lossy().into_owned(),
        blocked.file_name().unwrap().to_string_lossy().into_owned(),
    ];
    expected.sort();
    assert_eq!(entries(&saves), expected);

    // A directory removed while the RTI runs is created again by the next save.
    fs::remove_dir_all(&saves).unwrap();
    assert_eq!(save(&[&a, &b], "V"), Callback::FederationSaved);
    assert!(store.path_of("Fragile", "V").is_file());
    assert_eq!(restore(&[&a, &b], 0, "V"), names);
    leave(rti, "Fragile", [a, b]);
}

#[test]
fn a_damaged_or_foreign_save_file_is_refused_and_changes_nothing() {
    let saves = TempDir::new("damaged");
    let rti = start(Some(&saves.path));
    let [a, b] = join(&rti, "Damaged", [("A", "test"), ("B", "test")]);
    let names = Some(vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(save(&[&a, &b], "S"), Callback::FederationSaved);
    assert_eq!(save(&[&a, &b], "T"), Callback::FederationSaved);
    let store = FileSnapshotStore::open(&saves.path).unwrap();
    let file = store.path_of("Damaged", "S");
    let good = fs::read(&file).unwrap();
    // The envelope of the engine: eight magic bytes, the version of the snapshot format, the body, then
    // the checksum of everything before it (four bytes).
    assert!(good.starts_with(b"MRTISNAP") && good.len() > 13);
    let format = good[8];
    let with_format = |version: u8| {
        let mut bytes = good.clone();
        bytes[8] = version;
        bytes
    };
    let mut trailing = good.clone();
    trailing.push(0);
    let changed = |at: usize| {
        let mut bytes = good.clone();
        bytes[at] ^= 0x01;
        bytes
    };
    // A save of format 7, as MicroRTI 0.4 wrote it: no checksum.
    let mut written_by_0_4 = good[..good.len() - 4].to_vec();
    written_by_0_4[8] = 7;
    let variants = [
        ("not a snapshot", b"definitely not a snapshot".to_vec()),
        ("empty", Vec::new()),
        ("cut short", good[..good.len() / 2].to_vec()),
        ("an earlier format", with_format(format - 1)),
        ("a later format", with_format(format + 1)),
        ("format 7 without a checksum", written_by_0_4),
        ("a byte too many", trailing),
        ("a byte changed", changed(good.len() / 2)),
        ("a byte of the checksum changed", changed(good.len() - 1)),
        ("the save of another label", fs::read(store.path_of("Damaged", "T")).unwrap()),
    ];
    let begun = |callback: &Callback| matches!(callback, Callback::FederationRestoreBegun);
    let begun_before = [count(&a, begun), count(&b, begun)];
    for (what, bytes) in variants {
        fs::write(&file, bytes).unwrap();
        assert_eq!(restore(&[&a, &b], 1, "S"), None, "{what}");
    }
    // The federation execution goes on, and the intact file is restored.
    fs::write(&file, &good).unwrap();
    assert_eq!(restore(&[&a, &b], 1, "S"), names);
    // Every refusal had no other effect (4.28): one restore began in all.
    assert_eq!([count(&a, begun), count(&b, begun)], begun_before.map(|begins| begins + 1));
    leave(rti, "Damaged", [a, b]);
}
