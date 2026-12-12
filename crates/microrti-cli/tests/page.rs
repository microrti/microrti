//! `page`: the ticket it asks for, the address it opens or prints, and what it keeps for itself.

use crate::common;

use common::{ApiServer, Options, TOKEN, TokenDirectory, json, ok, run};
use serde_json::json;

const TICKET: &str = "/v1/page/ticket";

fn ticket_server() -> ApiServer {
    let server = ApiServer::start();
    server.on("POST", TICKET, ok(r#"{"ticket":"5f0c2a9b","expires_at":"2026-12-11T09:01:00Z"}"#));
    server
}

#[test]
fn print_gives_the_address_with_a_ticket_and_never_the_token() {
    let server = ticket_server();
    let options = Options::new(&server);
    let address = format!("{}/#ticket=5f0c2a9b", options.url);
    let printed = run(&options.args(&["page", "--print"])).success();
    assert_eq!((printed.stdout.as_str(), printed.stderr.as_str()), (format!("{address}\n").as_str(), ""));
    let request = server.only();
    assert_eq!(
        (request.method.as_str(), request.target.as_str(), request.body.as_str()),
        ("POST", TICKET, "")
    );
    assert_eq!((request.header("content-length"), request.header("transfer-encoding")), (Some("0"), None));
    assert_eq!(request.header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    let printed = run(&options.args(&["--json", "page", "--print"])).success();
    assert!(!printed.stdout.contains(TOKEN));
    assert_eq!(
        printed.json(),
        json!({"opened": false, "url": address, "expires_at": "2026-12-11T09:01:00Z"})
    );
}

#[test]
fn the_page_of_a_server_on_this_host_is_at_its_address() {
    let server = ticket_server();
    let address = server.address();
    let tokens = TokenDirectory::new();
    tokens.leave(address, TOKEN);
    let url = format!("http://localhost:{}", address.port());
    let printed = tokens.run(&["--rti", &url, "page", "--print"]).success();
    assert_eq!(printed.stdout, format!("http://{address}/#ticket=5f0c2a9b\n"));
}

#[test]
fn a_server_that_gives_no_ticket_is_an_error() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let refusal = r#"{"error":{"code":"not_found","message":"no page","hint":"page = true"}}"#;
    server.on("POST", TICKET, json(404, refusal));
    let refused = run(&options.args(&["page", "--print"])).exit(3);
    assert_eq!(
        (refused.stdout.as_str(), refused.stderr.as_str()),
        ("", "microrti-cli: no page\nhint: page = true\n")
    );
    for data in [r#"{"ticket":""}"#, "{}"] {
        server.on("POST", TICKET, ok(data));
        let refused = run(&options.args(&["page", "--print"])).exit(1);
        assert!(refused.stdout.is_empty() && refused.stderr.contains("no ticket"), "{refused:#?}");
    }
}

/// With programs of the test in place of the one that opens a browser. One test, so that nothing else of
/// this process starts a program while these are written.
#[cfg(unix)]
#[test]
fn the_browser_gets_the_address_and_nothing_else() {
    use std::path::PathBuf;

    /// A directory of programs, removed on drop.
    struct Programs(PathBuf);

    impl Drop for Programs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Programs {
        /// The one that opens a browser, on every Unix.
        fn opener(&self, script: &str) {
            for name in ["open", "xdg-open"] {
                let file = self.0.join(name);
                std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).expect("write a program");
                common::private(&file, 0o700);
            }
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).expect(name)
        }
    }

    // Where macOS has the browser read the address, in a file that no other user reads.
    let tokens = TokenDirectory::new();
    let mac = cfg!(target_os = "macos");
    let programs =
        Programs(std::env::temp_dir().join(format!("microrti-cli-{}-programs", std::process::id())));
    std::fs::create_dir_all(&programs.0).expect("make a temporary directory");
    let path = programs.0.to_str().expect("a path in UTF-8");
    let server = ticket_server();
    let url = Options::new(&server).url;
    let address = format!("{url}/#ticket=5f0c2a9b");
    let page = |arguments: &[&str], variables: &[(&str, &str)]| {
        let mut all = vec!["--rti", url.as_str()];
        all.extend_from_slice(arguments);
        all.push("page");
        let mut environment =
            vec![("MICRORTI_TOKEN", TOKEN), ("PATH", path), ("DISPLAY", ":0"), ("SSH_CONNECTION", "")];
        let directory = tokens.path.to_str().expect("a path in UTF-8");
        environment.push(("MICRORTI_TOKEN_DIRECTORY", directory));
        environment.extend_from_slice(variables);
        common::run_with(&all, &environment).success()
    };

    // The address is one argument, and the token of the command is not in the environment.
    let copy = "[ -f \"$1\" ] && /bin/cp -p \"$1\" ";
    programs.opener(&format!(
        "printf '%s\\n' \"$@\" > '{path}/arguments'\nexport -p > '{path}/variables'\n{copy} '{path}/file'; exit 0"
    ));
    let opened = page(&[], &[("MICRORTI_PASSWORD", "p4ssw0rd")]);
    assert_eq!(opened.stdout, "the administration page opens in the browser\n");
    let arguments = programs.read("arguments");
    if mac {
        use std::os::unix::fs::PermissionsExt;

        let [file] = arguments.lines().collect::<Vec<_>>()[..] else { panic!("{arguments}") };
        assert!(file.starts_with(tokens.path.to_str().unwrap()) && file.ends_with(".html"), "{file}");
        assert!(programs.read("file").contains(&format!("0;url={address}\"")), "{}", programs.read("file"));
        let mode = std::fs::metadata(programs.0.join("file")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    } else {
        assert_eq!(arguments, format!("{address}\n"));
    }
    let left = || std::fs::read_dir(&tokens.path).unwrap().count();
    assert_eq!(left(), 0, "nothing is left behind");
    let variables = programs.read("variables");
    assert!(variables.contains("PATH") && !variables.contains("MICRORTI_TOKEN="), "{variables}");
    assert!(!variables.contains(TOKEN) && !variables.contains("p4ssw0rd"), "{variables}");
    assert_eq!(page(&["--json"], &[]).json(), json!({"opened": true}));

    // A browser that stays in front is open all the same.
    programs.opener("exec /bin/sleep 10");
    let opened = page(&[], &[]);
    assert!(opened.stdout.contains("opens in the browser") && opened.elapsed.as_secs() < 9, "{opened:#?}");

    // None opens: the address is written, and that is no failure.
    let written = |run: common::Run, reason: &str| {
        assert_eq!(run.stdout, format!("{address}\n"));
        assert!(run.stderr.contains(reason) && run.stderr.contains("within a minute"), "{run:#?}");
    };
    programs.opener("exit 3");
    written(page(&[], &[]), "failed: exit status: 3");
    assert_eq!(left(), 0);
    if mac {
        common::private(&tokens.path, 0o777);
        written(page(&[], &[]), "other users may write");
        common::private(&tokens.path, 0o700);
    }
    assert_eq!(page(&["--json"], &[]).json()["url"], address);
    written(page(&[], &[("PATH", "/nowhere")]), "cannot run");
    // Nobody would see it.
    let (variable, value) = if cfg!(target_os = "macos") {
        ("SSH_CONNECTION", "192.0.2.1 5 192.0.2.2 22")
    } else {
        ("DISPLAY", "")
    };
    let unseen = [(variable, value), ("WAYLAND_DISPLAY", ""), ("BROWSER", "")];
    written(page(&[], &unseen), if cfg!(target_os = "macos") { "SSH" } else { "no display" });
}
