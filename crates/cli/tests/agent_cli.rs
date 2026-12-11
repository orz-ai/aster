use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

fn request(stream: &mut std::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&buf[..n]);
        if let Some(i) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let headers = String::from_utf8_lossy(&bytes[..header_end]);
    let size: usize = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|s| s.trim().parse().unwrap())
        })
        .unwrap();
    while bytes.len() < header_end + size {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&buf[..n]);
    }
    serde_json::from_slice(&bytes[header_end..header_end + size]).unwrap()
}

fn reply(stream: &mut std::net::TcpStream, body: Value) {
    let body = body.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
}

#[test]
fn noninteractive_approval_is_denied_unless_explicitly_allowed() {
    for (ask, allow) in [(false, false), (false, true), (true, false), (true, true)] {
        let dir = std::env::temp_dir().join(format!("aster-cli-approval-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"write","arguments":"{\"path\":\"out\",\"content\":\"ok\"}"}}]}}]}),
            );
            let (mut stream, _) = listener.accept().unwrap();
            let followup = request(&mut stream);
            let result = followup["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(result["role"], "tool");
            assert_eq!(
                result["content"].as_str().unwrap().contains("denied"),
                !allow
            );
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":"done"}}]}),
            );
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_aster"));
        command
            .current_dir(&dir)
            .env("ASTER_HOME", dir.join("config"))
            .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
            .env("OPENAI_API_KEY", "test")
            .env("OPENAI_MODEL", "test");
        if ask {
            command.arg("ask").arg("test");
        } else {
            command.args(["--print", "--no-session", "test"]);
        }
        if allow {
            command.args(["--approval", "allow"]);
        }
        let output = command.output().unwrap();
        server.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(dir.join("out").exists(), allow);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn file_directory_policy_applies_to_print_and_ask() {
    for (ask, grant) in [(false, false), (false, true), (true, false), (true, true)] {
        let base = std::env::temp_dir().join(format!("aster-cli-scope-{}", uuid::Uuid::new_v4()));
        let work = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let output_path = outside.join("output.txt");
        let args = json!({"path":output_path,"content":"ok"}).to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"write","arguments":args}}]}}]}),
            );
            let (mut stream, _) = listener.accept().unwrap();
            let followup = request(&mut stream);
            let result = followup["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(
                result["content"]
                    .as_str()
                    .unwrap()
                    .contains("outside allowed write directories"),
                !grant
            );
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":"done"}}]}),
            );
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_aster"));
        command
            .current_dir(&work)
            .env("ASTER_HOME", base.join("config"))
            .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
            .env("OPENAI_API_KEY", "test")
            .env("OPENAI_MODEL", "test")
            .args(["--approval", "allow"]);
        if grant {
            command.arg("--write-dir").arg(&outside);
        }
        if ask {
            command.args(["ask", "test"]);
        } else {
            command.args(["--print", "--no-session", "test"]);
        }
        let output = command.output().unwrap();
        server.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(outside.join("output.txt").exists(), grant);
        std::fs::remove_dir_all(base).unwrap();
    }
}

#[test]
fn explicit_read_directory_controls_model_file_reads() {
    for grant in [false, true] {
        let base =
            std::env::temp_dir().join(format!("aster-cli-read-scope-{}", uuid::Uuid::new_v4()));
        let work = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let path = outside.join("note.txt");
        std::fs::write(&path, "sample outside text").unwrap();
        let args = json!({"path":path}).to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"read","arguments":args}}]}}]}),
            );
            let (mut stream, _) = listener.accept().unwrap();
            let followup = request(&mut stream);
            let result = followup["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(
                result["content"]
                    .as_str()
                    .unwrap()
                    .contains("sample outside text"),
                grant
            );
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":"done"}}]}),
            );
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_aster"));
        command
            .current_dir(&work)
            .env("ASTER_HOME", base.join("config"))
            .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
            .env("OPENAI_API_KEY", "test")
            .env("OPENAI_MODEL", "test");
        if grant {
            command.arg("--read-dir").arg(&outside);
        }
        let output = command
            .args(["--print", "--no-session", "test"])
            .output()
            .unwrap();
        server.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}

#[test]
fn default_provider_persists_and_resumed_session_keeps_its_provider() {
    let dir = std::env::temp_dir().join(format!("aster-providers-{}", uuid::Uuid::new_v4()));
    let home = dir.join("config");
    std::fs::create_dir_all(&home).unwrap();
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let first_addr = first.local_addr().unwrap();
    let second_addr = first_addr;
    let config = |default: &str| {
        json!({"providers":[
        {"id":"one","name":"One","base_url":format!("http://{first_addr}/v1"),"models":["model-one"],"has_key":false},
        {"id":"two","name":"Two","base_url":format!("http://{second_addr}/v1"),"models":["model-two"],"has_key":false}
    ],"default":{"provider_id":default,"model":if default == "one" {"model-one"} else {"model-two"}}})
    };
    std::fs::write(home.join("providers.json"), config("one").to_string()).unwrap();
    let server = thread::spawn(move || {
        for expected in ["first", "next"] {
            let (mut stream, _) = first.accept().unwrap();
            let body = request(&mut stream);
            assert_eq!(body["model"], "model-one");
            assert_eq!(
                body["messages"].as_array().unwrap().last().unwrap()["content"],
                expected
            );
            reply(
                &mut stream,
                json!({"choices":[{"message":{"role":"assistant","content":"ok"}}]}),
            );
        }
    });
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_aster"))
            .current_dir(&dir)
            .env("ASTER_HOME", &home)
            .env_remove("OPENAI_MODEL")
            .env_remove("OPENAI_BASE_URL")
            .env_remove("OPENAI_API_KEY")
            .args(args)
            .output()
            .unwrap()
    };
    let output = run(&["--no-tools", "--print", "first"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::write(home.join("providers.json"), config("two").to_string()).unwrap();
    let output = run(&["--continue", "--no-tools", "--print", "next"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    let path = std::fs::read_dir(dir.join(".aster/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let content = std::fs::read_to_string(path).unwrap();
    assert!(content.contains("model_selection"));
    assert!(!content.contains("api_key"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tool_call_followup_and_session_are_recorded() {
    let dir = std::env::temp_dir().join(format!("aster-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let first = request(&mut stream);
        assert!(first.get("tools").is_some());
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"write","arguments":"{\"path\":\"hello.txt\",\"content\":\"hello\"}"}}]}}]}),
        );
        let (mut stream, _) = listener.accept().unwrap();
        let second = request(&mut stream);
        assert_eq!(
            second["messages"].as_array().unwrap().last().unwrap()["tool_call_id"],
            "call_1"
        );
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":"Done"}}]}),
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["--approval", "allow", "--print", "create a file"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "Done");
    assert_eq!(
        std::fs::read_to_string(dir.join("hello.txt")).unwrap(),
        "hello"
    );
    let path = std::fs::read_dir(dir.join(".aster/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(path.extension().unwrap(), "jsonl");
    let saved = storage::session::Session::load(&path).unwrap();
    assert_eq!(saved.messages.len(), 4);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn json_mode_accepts_stdin_without_saving_a_session() {
    use std::process::Stdio;
    let dir = std::env::temp_dir().join(format!("aster-json-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let input = request(&mut stream);
        assert_eq!(
            input["messages"].as_array().unwrap().last().unwrap()["content"],
            "piped input"
        );
        assert!(input.get("tools").is_none());
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":"answer"}}]}),
        );
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["--mode", "json", "--no-session", "--no-tools"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"piped input")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let event: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(event["message"]["content"], "answer");
    assert!(!dir.join(".aster").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn continue_sends_previous_messages() {
    let dir = std::env::temp_dir().join(format!("aster-resume-{}", uuid::Uuid::new_v4()));
    let sessions = dir.join(".aster/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let id = uuid::Uuid::new_v4();
    let saved = json!({"id":id,"cwd":dir,"messages":[{"role":"user","content":"first"},{"role":"assistant","content":"previous answer"}]});
    std::fs::write(sessions.join(format!("{id}.json")), saved.to_string()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let input = request(&mut stream);
        let messages = input["messages"].as_array().unwrap();
        assert_eq!(messages[1]["content"], "first");
        assert_eq!(messages[2]["content"], "previous answer");
        assert_eq!(messages[3]["content"], "next");
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":"continued"}}]}),
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["--continue", "--print", "next"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "continued");
    let migrated = sessions.join(format!("{id}.jsonl"));
    assert_eq!(
        storage::session::Session::load(&migrated)
            .unwrap()
            .messages
            .len(),
        4
    );
    assert!(sessions.join(format!("{id}.json")).exists());
    std::fs::remove_dir_all(dir).unwrap();
}

fn reply_stream(stream: &mut std::net::TcpStream, frames: &[Value]) {
    let mut body = String::new();
    for frame in frames {
        body.push_str(&format!("data: {frame}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    for chunk in body.as_bytes().chunks(7) {
        stream.write_all(chunk).unwrap();
    }
}

#[test]
fn streaming_reassembles_tool_arguments_and_unicode() {
    let dir = std::env::temp_dir().join(format!("aster-stream-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let first = request(&mut stream);
        assert_eq!(first["stream"], true);
        reply_stream(
            &mut stream,
            &[
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"write","arguments":"{\"path\":\"hi.txt\","}}]}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"content\":\"你好\"}"}}]}}]}),
            ],
        );
        let (mut stream, _) = listener.accept().unwrap();
        let second = request(&mut stream);
        assert_eq!(
            second["messages"].as_array().unwrap().last().unwrap()["tool_call_id"],
            "call_1"
        );
        reply_stream(
            &mut stream,
            &[
                json!({"choices":[{"delta":{"content":"完成"}}]}),
                json!({"choices":[{"delta":{"content":"了"}}]}),
            ],
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["--approval", "allow", "--print", "--no-session", "test"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "完成了");
    assert_eq!(std::fs::read_to_string(dir.join("hi.txt")).unwrap(), "你好");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn selected_tools_cannot_be_bypassed_by_model() {
    let dir = std::env::temp_dir().join(format!("aster-tools-select-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let first = request(&mut stream);
        assert_eq!(first["tools"].as_array().unwrap().len(), 1);
        assert_eq!(first["tools"][0]["function"]["name"], "read");
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"write","arguments":"{\"path\":\"blocked.txt\",\"content\":\"bad\"}"}}]}}]}),
        );
        let (mut stream, _) = listener.accept().unwrap();
        let second = request(&mut stream);
        assert!(
            second["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("not enabled")
        );
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":"blocked"}}]}),
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["--print", "--no-session", "--tools", "read", "test"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!dir.join("blocked.txt").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ask_uses_shared_provider_and_keeps_all_streamed_output() {
    let dir = std::env::temp_dir().join(format!("aster-ask-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let input = request(&mut stream);
        assert_eq!(
            input["messages"].as_array().unwrap().last().unwrap()["content"],
            "hello"
        );
        reply_stream(
            &mut stream,
            &[
                json!({"choices":[{"delta":{"content":"hello "}}]}),
                json!({"choices":[{"delta":{"content":"world"}}]}),
            ],
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["ask", "hello"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "hello world"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ask_runs_tools_through_coding_agent() {
    let dir = std::env::temp_dir().join(format!("aster-ask-tools-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "local content").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let first = request(&mut stream);
        assert!(first["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "read"));
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"read-1","type":"function","function":{"name":"read","arguments":"{\"path\":\"note.txt\"}"}}]}}]}),
        );
        let (mut stream, _) = listener.accept().unwrap();
        let followup = request(&mut stream);
        let result = followup["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(result["tool_call_id"], "read-1");
        assert!(result["content"]
            .as_str()
            .unwrap()
            .contains("local content"));
        reply(
            &mut stream,
            json!({"choices":[{"message":{"role":"assistant","content":"read complete"}}]}),
        );
    });
    let output = Command::new(env!("CARGO_BIN_EXE_aster"))
        .current_dir(&dir)
        .env("ASTER_HOME", dir.join("config"))
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("OPENAI_MODEL", "test")
        .args(["ask", "read note.txt"])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "read complete"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("read"));
    assert!(!dir.join(".aster/sessions").exists());
    std::fs::remove_dir_all(dir).unwrap();
}
