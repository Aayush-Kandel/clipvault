#![cfg(windows)]

use std::time::Duration;

use clipvault_core::ipc::pipe::{PipeClient, PipeServer};
use clipvault_core::ipc::{protocol, Request, Response};
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::WaitForSingleObject;

fn wait(handle: windows::Win32::Foundation::HANDLE, ms: u32) -> bool {
    unsafe { WaitForSingleObject(handle, ms) == WAIT_OBJECT_0 }
}

#[test]
fn client_server_round_trip() {
    let name = format!(r"\\.\pipe\ClipVault_Test_{}", std::process::id());
    let mut server = PipeServer::new(&name).expect("create server");

    let client_name = name.clone();
    let client = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        let mut pipe = PipeClient::connect(&client_name, 2_000).expect("client connect");
        let response = pipe.request(&Request::Ping).expect("client request");
        response
    });

    let listener_event = server.listener_event().expect("listener event");
    assert!(wait(listener_event, 5_000), "accept event never fired");
    let client_id = server
        .try_accept()
        .expect("accept")
        .expect("a client should have been accepted");

    let read_event = server.client_event(client_id).expect("client read event");
    assert!(wait(read_event, 5_000), "read event never fired");
    let (requests, closed) = server.read(client_id).expect("server read");
    assert!(!closed, "client should still be connected");
    assert_eq!(requests, vec![Request::Ping]);

    server
        .write(
            client_id,
            &Response::Pong {
                version: "test".to_string(),
                pid: 7,
            },
        )
        .expect("server write");

    let response = client.join().expect("client thread");
    assert_eq!(
        response,
        Response::Pong {
            version: "test".to_string(),
            pid: 7
        }
    );
}

#[test]
fn protocol_round_trips_every_message_kind() {
    let requests = vec![
        Request::Ping,
        Request::Status,
        Request::Shutdown,
        Request::List {
            search: Some("needle".into()),
            limit: 12,
            pinned_only: true,
        },
        Request::Get { id: -3 },
        Request::Delete { id: 9 },
        Request::Pin {
            id: 4,
            pinned: true,
        },
        Request::Clear { keep_pinned: true },
        Request::Transform {
            id: 2,
            op: "json-pretty".into(),
        },
        Request::SetPaused { paused: true },
        Request::Libraries,
        Request::UseLibrary {
            name: "work".into(),
        },
        Request::Backup {
            target: r"C:\tmp\b".into(),
            force: true,
        },
        Request::Restore {
            backup: r"C:\tmp\b".into(),
            name: "restored".into(),
            force: false,
        },
        Request::Stats,
    ];
    for request in requests {
        let frame = request.encode();
        let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(len, frame.len() - 4, "length prefix must describe the payload");
        let decoded = Request::decode(&frame[4..]).expect("decode request");
        assert_eq!(decoded, request);
    }

    let responses = vec![
        Response::Pong {
            version: "1.2.3".into(),
            pid: 42,
        },
        Response::Ok("done".into()),
        Response::Text("text".into()),
        Response::Error("bad".into()),
        Response::Item(None),
        Response::Libraries {
            active: "default".into(),
            all: vec!["default".into(), "work".into()],
        },
    ];
    for response in responses {
        let frame = response.encode();
        let decoded = Response::decode(&frame[4..]).expect("decode response");
        assert_eq!(decoded, response);
    }
}

#[test]
fn frame_splitter_handles_partial_and_multiple_frames() {
    let a = Request::Ping.encode();
    let b = Request::Clear { keep_pinned: false }.encode();

    assert!(protocol::take_frame(&a[..2]).unwrap().is_none());

    let mut combined = a.clone();
    combined.extend_from_slice(&b);
    let (first, consumed) = protocol::take_frame(&combined).unwrap().expect("first frame");
    assert_eq!(first, &a[4..]);
    let (second, consumed2) = protocol::take_frame(&combined[consumed..])
        .unwrap()
        .expect("second frame");
    assert_eq!(second, &b[4..]);
    assert_eq!(consumed + consumed2, combined.len());
}

#[test]
fn protocol_rejects_garbage() {
    assert!(Request::decode(&[0xff, 0xff]).is_err());
    assert!(Response::decode(&[]).is_err());
    let mut huge = vec![0xff, 0xff, 0xff, 0xff];
    huge.extend_from_slice(&[1, 0]);
    assert!(protocol::take_frame(&huge).is_err());
}
