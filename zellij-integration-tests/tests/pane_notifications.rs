#![cfg(unix)]

use zellij_integration_tests::{Size, TestRunner};

fn isolated(name: &str) -> bool {
    const CHILD: &str = "ZELLIJ_PANE_NOTIFICATION_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    // Pane attachment exit uses process::exit, so require proof that assertions ran first.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .env("RUST_MIN_STACK", "8388608")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("notification checks passed"));
    true
}

#[test]
fn pane_attachment_receives_only_its_applications_notifications() {
    if isolated("pane_attachment_receives_only_its_applications_notifications") {
        return;
    }
    let size = Size {
        cols: 100,
        rows: 30,
    };
    let mut session = TestRunner::new(size).start();
    let terminal = session.expect_pty_spawn();
    terminal.output(b"Ready");
    session.wait_until("ready", |grid| grid.contains("Ready"));
    session.send_stdin(&zellij_integration_tests::keys::ctrl('p'));
    session.wait_until("pane mode", |grid| grid.contains("<p> PANE"));
    session.send_stdin(b"r");
    let other_terminal = session.expect_pty_spawn();
    other_terminal.output(b"Other");
    let attachment = session.attach_pane(terminal.terminal_id(), size);
    attachment.wait_until("attached", |grid| grid.contains("Ready"));
    let other = session.attach_pane(other_terminal.terminal_id(), size);
    other.wait_until("other attached", |grid| grid.contains("Other"));
    other_terminal.output(b"\x1b]7501;state=done:app=codex\x1b\\Other done");
    other.wait_until("other pane finished", |grid| grid.contains("Other done"));
    std::thread::sleep(std::time::Duration::from_millis(200));
    let other_before = other.raw_bytes().len();
    let other_messages_before = other.received_server_messages().len();
    let before = attachment.raw_bytes().len();
    let session_before = session.raw_bytes().len();
    terminal.output(b"\x07");
    session.wait_until_raw_output("session-wide bell", |bytes| {
        bytes[session_before..].contains(&7)
    });
    attachment.wait_until_raw_output("application bell", |bytes| bytes[before..].contains(&7));
    for notification in [
        b"\x1b]9;Turn complete\x07".as_slice(),
        b"\x1b]777;notify;Codex;Input requested\x1b\\".as_slice(),
    ] {
        let before = attachment.raw_bytes().len();
        terminal.output(notification);
        attachment.wait_until_raw_output("application notification", |bytes| {
            bytes[before..].windows(4).any(|part| part == b"\x1b]9;")
        });
    }
    terminal.output(b"\x1b]7501;state=done:app=codex\x1b\\");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let idle_output = other.raw_bytes();
    assert_eq!(
        &idle_output[other_before..],
        b"",
        "another pane finishing must not create output or attention in the idle terminal"
    );
    assert!(
        !other.received_server_messages()[other_messages_before..]
            .iter()
            .any(|message| matches!(message.as_str(), "Render" | "RenderFrame")),
        "even an empty render can write synchronized-output markers to the idle terminal"
    );
    other_terminal.output(b" barrier");
    other.wait_until("other pane barrier", |grid| grid.contains("barrier"));
    assert!(!other.raw_bytes()[other_before..].contains(&7));
    println!("notification checks passed");
    terminal.exit(Some(0));
    attachment.wait_for_client_to_exit();
    session.quit();
    panic!("pane attachment did not return its exit status");
}

#[test]
fn background_pane_attachments_receive_only_their_own_bell_once() {
    if isolated("background_pane_attachments_receive_only_their_own_bell_once") {
        return;
    }
    let size = Size {
        cols: 100,
        rows: 30,
    };
    let background = TestRunner::new(size).start_in_background();
    let first = background.expect_pty_spawn();
    let mut session = background.attach_pane(first.terminal_id(), size);
    first.output(b"First ready");
    session.wait_until("first attached", |grid| grid.contains("First ready"));
    assert_eq!(
        session.run_cli_action(zellij_utils::cli::CliAction::NewTab {
            name: None,
            layout: None,
            layout_string: None,
            layout_dir: None,
            cwd: None,
            initial_command: vec![],
            initial_plugin: None,
            close_on_exit: false,
            start_suspended: false,
            block_until_exit_success: false,
            block_until_exit_failure: false,
            block_until_exit: false,
            no_focus: true,
        }),
        0
    );
    let second = session.expect_pty_spawn();
    let peer = session.attach_pane(second.terminal_id(), size);
    second.output(b"Second ready");
    peer.wait_until("second attached", |grid| grid.contains("Second ready"));

    for (sender, receiver, idle, marker) in [
        (&second, &peer, session.main_client(), "second bell"),
        (&first, session.main_client(), &peer, "first bell"),
    ] {
        let before = receiver.raw_bytes().len();
        let idle_before = idle.raw_bytes().len();
        sender.output(b"\x07");
        receiver.wait_until_raw_output("application bell", |bytes| bytes[before..].contains(&7));
        // A subsequent render on both clients is a barrier for earlier bell delivery.
        first.output(marker.as_bytes());
        second.output(marker.as_bytes());
        for client in [receiver, idle] {
            client.wait_until("render after bell", |grid| grid.contains(marker));
        }
        assert_eq!(
            receiver.raw_bytes()[before..]
                .iter()
                .filter(|&&b| b == 7)
                .count(),
            1
        );
        assert!(!idle.raw_bytes()[idle_before..].contains(&7));
    }
    println!("notification checks passed");
    first.exit(Some(0));
    session.wait_for_main_client_to_exit();
    panic!("pane attachment did not return its exit status");
}

#[test]
fn pane_attachment_forwards_host_focus_to_the_application() {
    if isolated("pane_attachment_forwards_host_focus_to_the_application") {
        return;
    }
    let size = Size {
        cols: 100,
        rows: 30,
    };
    let mut session = TestRunner::new(size)
        .with_layout(zellij_utils::data::LayoutInfo::Stringified(
            "layout { pane borderless=true }".to_owned(),
        ))
        .start();
    let terminal = session.expect_pty_spawn();
    terminal.output(b"\x1b[?1004hReady");
    session.wait_until("focus tracking enabled", |grid| grid.contains("Ready"));
    session.send_stdin(b"\x1b[O");
    terminal.wait_for_stdin("session host unfocused", |bytes| bytes.ends_with(b"\x1b[O"));
    let attachment = session.attach_pane(terminal.terminal_id(), size);
    attachment.wait_until("attached", |grid| grid.contains("Ready"));
    let before = terminal.stdin_bytes().len();
    attachment.send_stdin(b"\x1b[O");
    terminal.wait_for_stdin("attachment host unfocused", |bytes| {
        bytes[before..].ends_with(b"\x1b[O")
    });
    attachment.send_stdin(b"\x1b[I");
    terminal.wait_for_stdin("attachment host focused", |bytes| {
        bytes.ends_with(b"\x1b[I")
    });
    let peer = session.attach_pane(terminal.terminal_id(), size);
    peer.wait_until("second attachment", |grid| grid.contains("Ready"));
    let before = terminal.stdin_bytes().len();
    peer.send_stdin(b"\x1b[O!");
    terminal.wait_for_stdin("peer input barrier", |bytes| bytes.ends_with(b"!"));
    assert!(!terminal.stdin_bytes()[before..]
        .windows(3)
        .any(|part| part == b"\x1b[O"));
    attachment.send_stdin(b"\x1b[O");
    terminal.wait_for_stdin("attachment host unfocused", |bytes| {
        bytes.ends_with(b"\x1b[O")
    });
    println!("notification checks passed");
    terminal.exit(Some(0));
    attachment.wait_for_client_to_exit();
    session.quit();
    panic!("pane attachment did not return its exit status");
}
