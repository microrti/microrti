//! End-to-end: FOM modules and MIMs named by URL (12.13.3.3 a) 1)), which the RTI would read on its own
//! host. Without `fom_url_directory` the server reads none; with it, only the regular files inside that
//! directory. Every refusal is `CouldNotOpenFOM` / `CouldNotOpenMIM` (4.5.5, 4.11.5) with one message,
//! the same whether the file exists, cannot be read or does not exist, whatever the path names, and
//! without the directory in it. The server imposes this on an engine the application built itself.
//!
//! The command line, `check-config` and the log of the binary are in `binary.rs`.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use common::{Federate, TestRti};
use microrti::{FomUrlPolicy, Rti, RtiConfig, RtiServer, ServerSettings, TransportKind};
use microrti_client::{ExceptionKind, FomModule, RtiError};

const RESTAURANT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
const EXTENSION: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantExtensionFOMmodule-2025.xml");
const MIM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/HLAstandardMIM-2025.xml");

/// A directory of its own in the temporary directory of the system (behind a symbolic link on macOS:
/// `/var` is `/private/var`), removed with its content on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("microrti-urls-{}-{unique}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create a temporary directory");
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Permissions a test took away would stop the removal.
        for file in ["outside/Secret.xml", "Secret.xml"] {
            let _ = fs::set_permissions(self.path.join(file), fs::Permissions::from_mode(0o644));
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

fn copy(from: &str, to: &Path) {
    fs::copy(from, to).unwrap_or_else(|error| panic!("copy {from} to {}: {error}", to.display()));
}

/// The message of a refusal of `url` as `role` ("FOM module" or "MIM").
fn refusal(role: &str, url: &str) -> String {
    format!("could not open {role} '{url}': {}", FomUrlPolicy::REFUSAL)
}

/// A file in three states, one after the other: a valid module, a module nobody may read, no file.
/// Returns what `attempt` gave in each.
fn in_three_states(file: &Path, content: &str, attempt: impl Fn() -> RtiError) -> [RtiError; 3] {
    copy(content, file);
    let readable = attempt();
    fs::set_permissions(file, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = attempt();
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::remove_file(file).unwrap();
    let missing = attempt();
    [readable, unreadable, missing]
}

#[test]
fn without_fom_url_directory_the_server_reads_no_url_and_answers_alike() {
    let server = TestRti::start();
    let federate = Federate::connect(&server.address(TransportKind::Tcp));
    let rti = &federate.rti;
    let base = TempDir::new("refused");
    let module = base.path.join("Secret.xml");
    let path = text(&module);
    let create = |url: &str| rti.create_federation_execution("Refused", &FomModule::url(url)).unwrap_err();

    for url in [path.clone(), format!("file://{path}")] {
        for (state, error) in ["readable", "unreadable", "missing"].into_iter().zip(in_three_states(
            &module,
            RESTAURANT,
            || create(&url),
        )) {
            assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM, "{url} ({state}): {error}");
            assert_eq!(error.message, refusal("FOM module", &url), "{url} ({state})");
        }
    }
    // A directory, a device, a relative path, another scheme: the same.
    for url in [text(&base.path), "/dev/zero".to_owned(), "fom/RestaurantFOMmodule-2025.xml".to_owned()] {
        let error = create(&url);
        assert_eq!(
            (error.kind, error.message),
            (ExceptionKind::CouldNotOpenFOM, refusal("FOM module", &url))
        );
    }

    // The MIM of Create Federation Execution.
    let restaurant = FomModule::file(RESTAURANT);
    let mim = base.path.join("Mim.xml");
    let mim_url = text(&mim);
    let with_mim = || {
        rti.create_federation_execution_with_mim(
            "Refused",
            std::slice::from_ref(&restaurant),
            &FomModule::url(&mim_url),
        )
        .unwrap_err()
    };
    for error in in_three_states(&mim, MIM, with_mim) {
        assert_eq!((error.kind, error.message), (ExceptionKind::CouldNotOpenMIM, refusal("MIM", &mim_url)));
    }

    // Join Federation Execution with an additional module.
    rti.create_federation_execution("Open", &restaurant).unwrap();
    let guest = Federate::connect(&server.address(TransportKind::WebSocket));
    let extension = base.path.join("Extension.xml");
    let extension_url = text(&extension);
    let join = || {
        guest
            .rti
            .join_federation_execution_with_modules("guest", "Open", &[FomModule::url(&extension_url)])
            .unwrap_err()
    };
    for error in in_three_states(&extension, EXTENSION, join) {
        assert_eq!(
            (error.kind, error.message),
            (ExceptionKind::CouldNotOpenFOM, refusal("FOM module", &extension_url))
        );
    }
    // The same modules sent by content are not concerned: the client reads its own files.
    guest.rti.join_federation_execution_with_modules("guest", "Open", &[FomModule::file(EXTENSION)]).unwrap();
    rti.create_federation_execution_with_mim("WithMim", &[restaurant], &FomModule::file(MIM)).unwrap();
    server.shutdown();
}

/// The layout of the directory tests: `foms` is offered, `outside` is not.
struct Layout {
    base: TempDir,
    /// `foms` as the server is given it: under the temporary directory, through its symbolic links.
    given: PathBuf,
    /// `foms` with every symbolic link resolved.
    canonical: PathBuf,
}

impl Layout {
    fn new() -> Layout {
        let base = TempDir::new("directory");
        let given = base.path.join("foms");
        let outside = base.path.join("outside");
        let evil = base.path.join("foms-evil");
        for directory in [&given, &given.join("sub"), &outside, &evil] {
            fs::create_dir_all(directory).unwrap();
        }
        copy(RESTAURANT, &given.join("Restaurant.xml"));
        copy(RESTAURANT, &given.join("Restaurant module.xml"));
        copy(EXTENSION, &given.join("sub/Extension.xml"));
        copy(MIM, &given.join("Mim.xml"));
        // Valid modules outside: a refusal is the policy, not a broken module.
        copy(RESTAURANT, &outside.join("Restaurant.xml"));
        copy(MIM, &outside.join("Mim.xml"));
        copy(RESTAURANT, &evil.join("Restaurant.xml"));
        symlink("Restaurant.xml", given.join("inside-link.xml")).unwrap();
        symlink("../outside/Restaurant.xml", given.join("escape.xml")).unwrap();
        symlink("../outside/Mim.xml", given.join("escape-mim.xml")).unwrap();
        symlink("../outside/Secret.xml", given.join("escape-secret.xml")).unwrap();
        symlink("../outside", given.join("escape-dir")).unwrap();
        symlink("/", given.join("root")).unwrap();
        // Out to a sibling whose name begins like the directory's.
        symlink("../foms-evil/Restaurant.xml", given.join("evil-link.xml")).unwrap();
        symlink("../foms-evil", given.join("evil-dir")).unwrap();
        symlink("../foms/Restaurant.xml", outside.join("to-inside.xml")).unwrap();
        let canonical = fs::canonicalize(&given).unwrap();
        Layout { base, given, canonical }
    }

    fn start(&self) -> TestRti {
        let given = self.given.clone();
        TestRti::with(move |settings| settings.fom_url_directory = Some(given))
    }
}

#[test]
fn with_fom_url_directory_the_server_reads_the_files_inside_it_only() {
    let layout = Layout::new();
    let server = layout.start();
    let federate = Federate::connect(&server.address(TransportKind::Tcp));
    let rti = &federate.rti;
    let (given, canonical, base) = (text(&layout.given), text(&layout.canonical), text(&layout.base.path));
    let counter = AtomicU32::new(0);
    let create = |url: &str| {
        let name = format!("F{}", counter.fetch_add(1, Ordering::Relaxed));
        rti.create_federation_execution(&name, &FomModule::url(url))
    };

    // Inside: relative to the directory, absolute as given or resolved, file URLs, percent escapes, a
    // link that stays inside.
    for url in [
        "Restaurant.xml".to_owned(),
        "./Restaurant.xml".to_owned(),
        "file:Restaurant.xml".to_owned(),
        "file:Restaurant%20module.xml".to_owned(),
        "inside-link.xml".to_owned(),
        format!("{given}/Restaurant.xml"),
        format!("{canonical}/Restaurant.xml"),
        format!("file://{canonical}/Restaurant%20module.xml"),
        format!("file://localhost{given}/./Restaurant.xml"),
    ] {
        create(&url).unwrap_or_else(|error| panic!("{url} is inside: {error}"));
    }
    rti.create_federation_execution_with_modules(
        "Two",
        &[FomModule::url("Restaurant.xml"), FomModule::url("sub/Extension.xml")],
    )
    .unwrap();

    // Outside, or written with `..`: refused, also where the path would lead back inside.
    let mut refused = vec![
        "../outside/Restaurant.xml".to_owned(),
        "sub/../Restaurant.xml".to_owned(),
        "./sub/../../outside/Restaurant.xml".to_owned(),
        "file:%2E%2E/outside/Restaurant.xml".to_owned(),
        "file:sub%2F..%2FRestaurant.xml".to_owned(),
        format!("file://{canonical}/%2e%2e/outside/Restaurant.xml"),
        format!("{canonical}/../outside/Restaurant.xml"),
        format!("{base}/outside/Restaurant.xml"),
        format!("{base}/outside/to-inside.xml"),
        format!("{base}/foms-evil/Restaurant.xml"),
        format!("{base}/FOMS/Restaurant.xml"),
        "/etc/hosts".to_owned(),
        // Symbolic links inside that lead out.
        "escape.xml".to_owned(),
        "escape-dir/Restaurant.xml".to_owned(),
        "root/etc/hosts".to_owned(),
        "evil-link.xml".to_owned(),
        "evil-dir/Restaurant.xml".to_owned(),
        format!("{given}/escape.xml"),
        format!("{canonical}/evil-link.xml"),
        // Not in the directory at all.
        "Missing.xml".to_owned(),
    ];
    refused.push(format!("{base}/foms/../foms/Restaurant.xml"));
    for url in &refused {
        let error = create(url).expect_err(url);
        assert_eq!(
            (error.kind, &error.message),
            (ExceptionKind::CouldNotOpenFOM, &refusal("FOM module", url))
        );
        if !url.starts_with('/') && !url.starts_with("file://") {
            // The federate did not name the directory: the message does not either.
            assert!(!error.message.contains(&base) && !error.message.contains(&canonical), "{error}");
        }
    }
    // What is inside but not a regular file the RTI can open is refused alike: an absolute path to the
    // directory or a subdirectory, or to a file that cannot be read, would confirm a guessed path.
    let locked = layout.given.join("Locked.xml");
    copy(RESTAURANT, &locked);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let mut not_offered = vec![
        "sub".to_owned(),
        ".".to_owned(),
        "sub/".to_owned(),
        given.clone(),
        format!("{given}/"),
        format!("{canonical}/sub"),
        format!("file://{canonical}/sub/"),
    ];
    if fs::read(&locked).is_err() {
        not_offered.extend(["Locked.xml".to_owned(), format!("{canonical}/Locked.xml")]);
    } else {
        eprintln!("skipped the unreadable file: this user reads a file without read permission (root)");
    }
    for url in &not_offered {
        let error = create(url).expect_err(url);
        assert_eq!(
            (error.kind, &error.message),
            (ExceptionKind::CouldNotOpenFOM, &refusal("FOM module", url))
        );
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    create("Locked.xml").expect("the same file, readable");
    // A file outside, through a link, answers alike whether it exists, cannot be read or is missing.
    let secret = layout.base.path.join("outside/Secret.xml");
    for url in ["escape-secret.xml", "../outside/Secret.xml"] {
        for error in in_three_states(&secret, RESTAURANT, || create(url).unwrap_err()) {
            assert_eq!(
                (error.kind, error.message),
                (ExceptionKind::CouldNotOpenFOM, refusal("FOM module", url))
            );
        }
    }
    server.shutdown();
}

#[test]
fn with_fom_url_directory_the_mim_and_the_modules_of_a_join_follow_the_same_rule() {
    let layout = Layout::new();
    let server = layout.start();
    let creator = Federate::connect(&server.address(TransportKind::Tcp));
    let restaurant = [FomModule::url("Restaurant.xml")];
    creator.rti.create_federation_execution_with_mim("Mim", &restaurant, &FomModule::url("Mim.xml")).unwrap();
    for url in ["../outside/Mim.xml", "escape-mim.xml", "Missing.xml"] {
        let error = creator
            .rti
            .create_federation_execution_with_mim("Other", &restaurant, &FomModule::url(url))
            .unwrap_err();
        assert_eq!((error.kind, error.message), (ExceptionKind::CouldNotOpenMIM, refusal("MIM", url)));
    }

    let guest = Federate::connect(&server.address(TransportKind::WebSocket));
    for url in ["escape.xml", "../outside/Restaurant.xml"] {
        let error = guest
            .rti
            .join_federation_execution_with_modules("guest", "Mim", &[FomModule::url(url)])
            .unwrap_err();
        assert_eq!((error.kind, error.message), (ExceptionKind::CouldNotOpenFOM, refusal("FOM module", url)));
    }
    guest
        .rti
        .join_federation_execution_with_modules("guest", "Mim", &[FomModule::url("sub/Extension.xml")])
        .unwrap();
    // The extension was merged: its class is known.
    guest.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Soda").unwrap();
    server.shutdown();
}

/// An engine the application built itself, set to read every URL: the server imposes its own policy,
/// the refusal by default and the directory when `fom_url_directory` names one.
#[test]
fn the_server_imposes_its_policy_on_an_engine_the_application_built() {
    let layout = Layout::new();
    let outside = text(&layout.base.path.join("outside/Restaurant.xml"));
    for directory in [None, Some(layout.given.clone())] {
        let mut engine = Rti::new(RtiConfig::default());
        engine.set_fom_url_policy(FomUrlPolicy::unrestricted());
        let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
        settings.fom_url_directory = directory.clone();
        let server = RtiServer::start_with_rti(settings, engine).expect("start the RTI server");
        let policy = server.engine().lock().unwrap().fom_url_policy().clone();
        let federate = Federate::connect(&server.local_endpoint(TransportKind::Tcp).unwrap());
        let error =
            federate.rti.create_federation_execution("Outside", &FomModule::url(&outside)).unwrap_err();
        assert_eq!(
            (error.kind, error.message),
            (ExceptionKind::CouldNotOpenFOM, refusal("FOM module", &outside))
        );
        let inside = federate.rti.create_federation_execution("Inside", &FomModule::url("Restaurant.xml"));
        match directory {
            None => {
                assert!(policy.is_refused(), "{policy}");
                let error = inside.unwrap_err();
                assert_eq!(error.message, refusal("FOM module", "Restaurant.xml"));
            }
            Some(_) => {
                assert_eq!(policy.directory_path(), Some(layout.canonical.as_path()));
                inside.expect("a file of the directory");
            }
        }
        federate.disconnect();
        server.shutdown();
    }
}
