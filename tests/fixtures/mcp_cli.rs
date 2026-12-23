use std::{
    env,
    io::{self, BufRead, Read, Write},
    process::{Command, Stdio},
    time::Duration,
};
fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut task = String::new();
    io::stdin().read_to_string(&mut task).unwrap();
    let write = task.contains("edit");
    let codex = args[0] == "exec";
    if codex {
        assert_eq!(
            &args[..4],
            [
                "exec",
                "--json",
                "-s",
                if write {
                    "workspace-write"
                } else {
                    "read-only"
                }
            ]
        );
        assert_eq!(args[4], "-C");
        assert_eq!(args[6], "-o");
        assert_eq!(
            &args[8..],
            ["-c", "mcp_servers.ai-center={command='ai-center',enabled=false}", "-"]
        );
    } else {
        assert_eq!(
            args,
            [
                "--print=",
                "--no-server",
                "--disable-slash-commands",
                "--mode",
                if write { "accept-edits" } else { "plan" },
                "--sandbox",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json"
            ]
        );
        assert!(task.contains("\"event\":\"user\"") && task.contains("\"message\":{\"content\":"));
        println!("{}", r#"{"event":"init","init":{}}"#);
        if task.contains("refuse") {
            println!(
                "{}",
                r#"{"event":"result","result":{"status":"ERROR","response":"","error":"429 quota"}}"#
            );
            return;
        }
    }
    if task.contains("block") {
        std::thread::sleep(Duration::from_secs(60));
    }
    if task.contains("quota") {
        eprintln!("rate limit 429 retry in 2h");
        std::process::exit(1)
    }
    if task.contains("auth") {
        eprintln!("401 login required");
        std::process::exit(1)
    }
    if task.contains("recursion") {
        let mut child = Command::new(env::var_os("TEST_SERVER").unwrap())
            .arg("mcp")
            .env_remove("AI_CENTER_SUPERVISED")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.as_mut().unwrap(),
            "{}",
            env::var("TEST_REQUEST").unwrap()
        )
        .unwrap();
        let mut line = String::new();
        io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("Recursive delegation denied"));
        child.stdin.take();
        child.wait().unwrap();
    }
    if write {
        for n in 0..24 {
            std::fs::write(format!("edit-{n}"), "ok").unwrap()
        }
    }
    if codex {
        std::fs::write(
            &args[7],
            format!(
                "Bearer secretCanary01234567890123456789\n{}",
                "x".repeat(4500)
            ),
        )
        .unwrap();
    } else {
        println!("{}", r#"{"event":"result","result":{"status":"SUCCESS","response":"finished","error":""}}"#)
    }
}
