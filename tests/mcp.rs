use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
const EXE: &str = env!("CARGO_BIN_EXE_ai-center");

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn tool(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
}
impl Home {
    fn cmd(&self, exe: &Path) -> Command {
        let mut c = Command::new(exe);
        let home = &self.0;
        let path = env::join_paths(
            std::iter::once(home.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();
        c.env("USERPROFILE", home)
            .env("APPDATA", home)
            .env("LOCALAPPDATA", home)
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("AI_CENTER_SUPERVISED")
            .env("PATH", path)
            .env("TEST_SERVER", EXE)
            .env(
                "TEST_REQUEST",
                tool(
                    "delegate",
                    json!({"agent":"codex","task":"nested","folder":home.join("Repo")}),
                )
                .to_string(),
            );
        c
    }
    fn server(&self, deadline: &str) -> Client {
        Client::start(
            self.cmd(Path::new(EXE))
                .env("AI_CENTER_TEST_DEADLINE", deadline),
        )
    }
    fn set(&self, enabled: bool, privacy: bool) {
        fs::write(self.0.join("AISwitching/settings.json"),json!({"privacy":privacy,"switch_policy_migrated":false,"handoff":{"enabled":enabled,"folders":[self.0.join("REPO")],"limit":2}}).to_string()).unwrap()
    }
}
struct Client(Child, mpsc::Receiver<String>);
impl Client {
    fn start(cmd: &mut Command) -> Self {
        let mut child = cmd
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self(child, rx)
    }
    fn send(&mut self, v: impl std::fmt::Display) {
        writeln!(self.0.stdin.as_mut().unwrap(), "{v}").unwrap()
    }
    fn rpc(&mut self, v: impl std::fmt::Display) -> Value {
        self.send(v);
        serde_json::from_str(
            &self
                .1
                .recv_timeout(Duration::from_secs(12))
                .expect("server response"),
        )
        .unwrap()
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        let v = self.rpc(tool(name, args));
        assert!(v["error"].is_null(), "{v}");
        v["result"].clone()
    }
    fn start_job(&mut self, agent: &str, folder: &Path, task: &str) -> Value {
        let v=self.call("delegate",json!({"agent":agent,"folder":folder,"task":task,"mode":if task.contains("edit"){"write"}else{"read"}}));
        assert_eq!(v["isError"], false, "{v}");
        v["structuredContent"]["id"].clone()
    }
    fn wait(&mut self, id: &Value, expected: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let v = self.call("job", json!({"id":id,"wait_seconds":3}));
            let status: Value =
                serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap();
            if status["state"] == expected {
                return status;
            }
            assert!(
                matches!(status["state"].as_str(), Some("queued" | "running"))
                    && Instant::now() < deadline,
                "expected {expected}: {status}"
            );
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.0.stdin.take();
        for _ in 0..100 {
            if self.0.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(30))
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
        if !std::thread::panicking() {
            panic!("server did not exit on EOF")
        }
    }
}
#[test]
fn local_stdio() {
    let h = Home(
        env::current_dir()
            .unwrap()
            .join("target/test-data")
            .join(uuid::Uuid::new_v4().to_string()),
    );
    let repo = h.0.join("Repo");
    let root = h.0.join("AISwitching");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(repo.join("child")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .arg(&repo)
            .status()
            .unwrap()
            .success()
    );
    let cli = h.0.join("codex.exe");
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/mcp_cli.rs", "-o"])
            .arg(&cli)
            .status()
            .unwrap()
            .success()
    );
    fs::copy(cli, h.0.join("agy.exe")).unwrap();
    h.set(false, false);
    let mut a = h.server("");
    for version in [
        "2024-11-05",
        "2025-03-26",
        "2025-06-18",
        "2025-11-25",
        "future",
    ] {
        let response=a.rpc(json!({"jsonrpc":"2.0","id":"x","method":"initialize","params":{"protocolVersion":version}}));
        assert_eq!(
            response["result"]["protocolVersion"],
            if version == "future" {
                "2025-11-25"
            } else {
                version
            }
        );
        a.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }
    let list = a.rpc(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    assert!(list.to_string().len() < 2500);
    assert_eq!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["quota", "delegate", "job", "stop_job"]
    );
    assert_eq!(a.rpc("{")["error"]["code"], -32700);
    assert_eq!(a.rpc("x".repeat(1048577))["error"]["code"], -32700);
    assert_eq!(
        a.rpc(json!({"jsonrpc":"2.0","id":3,"method":"other"}))["error"]["code"],
        -32601
    );
    assert_eq!(
        a.rpc(tool("job", json!({"wait_seconds":51})))["error"]["code"],
        -32602
    );
    let profile = uuid::Uuid::new_v4();
    let now = chrono::Utc::now();
    fs::write(root.join("profiles.json"),json!({"active":{"codex":profile},"profiles":[{"id":profile,"provider":"codex","name":"mailCanary@example.invalid","created_at":now,"updated_at":now},{"id":uuid::Uuid::new_v4(),"provider":"codex","name":"API key ••••keyCanary","created_at":now,"updated_at":now}]}).to_string()).unwrap();
    fs::write(root.join("quota_cache.json"),json!({"codex":{profile.to_string():{"report":{"fetched_at":now,"state":{"Ok":{"plan":"tokenCanary","windows":[{"label":"Weekly","remaining_percent":75,"disabled":false,"reset_at":now}],"limit_reached":false}}},"error":{"state":{"Error":"tokenCanary"},"fetched_at":now}}}}).to_string()).unwrap();
    let q = a.call("quota", json!({})).to_string();
    assert!(
        q.contains("*m•••@…")
            && q.contains("75%")
            && !q.contains("Canary")
            && !q.contains(&profile.to_string()),
        "{q}"
    );
    let request = |p: &Path| json!({"agent":"codex","task":"edit","folder":p,"mode":"write"});
    assert!(
        a.call("delegate", request(&repo))
            .to_string()
            .contains("Settings")
    );
    assert!(
        fs::read_to_string(root.join("settings.json"))
            .unwrap()
            .contains("\"switch_policy_migrated\":false")
    );
    h.set(true, true);
    let q = a.call("quota", json!({})).to_string();
    assert!(q.contains("Account 1") && !q.contains("•••") && !q.contains("Canary"));
    h.set(true, false);
    fs::create_dir_all(repo.join(".ssh")).unwrap();
    let junction = repo.join("escape");
    let outside = h.0.join("Repo2");
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .arg(&outside)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("cmd")
            .current_dir(&h.0)
            .args(["/d", "/c", "mklink", "/J", r"Repo\escape", "Repo2"])
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    for bad in [
        &h.0,
        &junction,
        &outside,
        &repo.join(".ssh"),
        Path::new(r"C:\"),
        Path::new(r"\\wsl$\test"),
    ] {
        assert_eq!(a.call("delegate", request(bad))["isError"], true);
    }
    let mut b = h.server("");
    let id = a.start_job("codex", &repo, "edit block");
    a.wait(&id, "running");
    assert!(
        b.call("delegate", request(&repo.join("child")))
            .to_string()
            .contains("writer")
    );
    let id2 = b.start_job("agy", &repo, "block");
    assert!(
        a.call("delegate", request(&repo))
            .to_string()
            .contains("limit")
    );
    a.send(tool("job", json!({"id":id,"wait_seconds":50})));
    assert_eq!(
        a.rpc(json!({"jsonrpc":"2.0","id":4,"method":"ping"}))["id"],
        4
    );
    a.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}));
    drop(a);
    b.wait(&id, "running");
    for job in [&id, &id2] {
        b.call("stop_job", json!({"id":job}));
        b.wait(job, "stopped");
    }
    let id = b.start_job("codex", &repo, "edit recursion");
    let r = b.wait(&id, "done");
    assert!(r.to_string().contains("truncated") && !r.to_string().contains("secretCanary"));
    assert_eq!(r["files"].as_array().unwrap().len(), 20);
    assert!(r["changed_count"].as_u64().unwrap() >= 24);
    for (agent, task, state) in [
        ("agy", "edit", "done"),
        ("agy", "read", "done"),
        ("agy", "refuse", "no_quota"),
        ("codex", "quota", "no_quota"),
        ("codex", "auth", "login_needed"),
    ] {
        let id = b.start_job(agent, &repo, task);
        let r = b.wait(&id, state);
        assert!(state != "done" || r["result"] == "finished", "{r}");
    }
    h.set(true, true);
    let id = b.start_job("agy", &repo, "read");
    assert_eq!(b.wait(&id, "done")["result"], "finished");
    h.set(true, false);
    assert!(b.call("quota", json!({})).to_string().contains("cooldown"));
    #[cfg(debug_assertions)]
    for (mode, state) in [("timeout", "timed_out"), ("stall", "stalled")] {
        let id = h.server(mode).start_job("codex", &repo, "block");
        b.wait(&id, state);
    }
    let id = b.start_job("codex", &repo, "block");
    b.wait(&id, "running");
    let state: Value = serde_json::from_slice(
        &fs::read(
            h.0.join(".ai-center/jobs")
                .join(id.as_str().unwrap())
                .join("state.json"),
        )
        .unwrap(),
    )
    .unwrap();
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let handle = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            state["supervisor"]["pid"].as_u64().unwrap() as u32,
        );
        assert!(!handle.is_null());
        let mut times = [windows_sys::Win32::Foundation::FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        assert_ne!(
            GetProcessTimes(
                handle,
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3]
            ),
            0
        );
        let created =
            (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
        assert_eq!(state["supervisor"]["time"], created);
        let mut image = [0u16; 32768];
        let mut len = image.len() as u32;
        assert_ne!(
            QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut len),
            0
        );
        assert_eq!(
            Path::new(&String::from_utf16(&image[..len as usize]).unwrap())
                .canonicalize()
                .unwrap(),
            Path::new(EXE).canonicalize().unwrap()
        );
        assert_ne!(TerminateProcess(handle, 1), 0);
        windows_sys::Win32::Foundation::CloseHandle(handle);
    }
    b.wait(&id, "lost");
    for (tool, path, original) in [
        ("claude", ".claude.json", "{\r\n  \"other\": true\r\n}\r\n"),
        (
            "codex",
            ".codex/config.toml",
            "# header\r\n[other]\r\nn = 1\r\n",
        ),
        (
            "agy",
            ".gemini/config/mcp_config.json",
            "{\"mcpServers\":{\"test\":{\"command\":\"other\"}}}",
        ),
    ] {
        let path = h.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, original).unwrap();
        let setup = |remove: bool| {
            let mut cmd = h.cmd(Path::new(EXE));
            cmd.args(["mcp-setup", tool]);
            if remove {
                cmd.arg("--remove");
            }
            let output = cmd.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 1);
        };
        setup(false);
        assert!(fs::read_to_string(&path).unwrap().contains("ai-center"));
        if tool == "claude" {
            let bin = h.0.join(".ai-center/bin/ai-center.exe");
            fs::OpenOptions::new()
                .append(true)
                .open(&bin)
                .unwrap()
                .write_all(b"x")
                .unwrap();
            let mut old = Client::start(&mut h.cmd(&bin));
            setup(false);
            assert_eq!(
                fs::metadata(&bin).unwrap().len(),
                fs::metadata(EXE).unwrap().len()
            );
            assert_eq!(
                old.rpc(json!({"jsonrpc":"2.0","id":4,"method":"ping"}))["id"],
                4
            );
        }
        setup(true);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        fs::remove_file(&path).unwrap();
        setup(false);
        setup(true);
        assert!(!path.exists());
    }
}
