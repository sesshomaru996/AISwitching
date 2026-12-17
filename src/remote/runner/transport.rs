use super::*;
use std::io::{BufRead, BufReader};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};

enum Event {
    Message(Value),
    Failed(&'static str),
    Closed,
}

fn read_events(pipe: impl Read, tx: SyncSender<Event>) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        let result = reader.by_ref().take(16 * 1024 * 1024 + 1).read_until(b'\n', &mut line);
        let event = match result {
            Ok(0) => Event::Closed,
            Ok(n) if n > 16 * 1024 * 1024 => Event::Failed("Native message too large"),
            Ok(_) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(_) => match serde_json::from_slice::<Value>(&line) {
                Ok(v) if v.is_object() => Event::Message(v),
                _ => Event::Failed("Invalid provider protocol; check CLI version or use Live Terminal"),
            },
            Err(_) => Event::Failed("Provider stream disconnected"),
        };
        let done = !matches!(event, Event::Message(_));
        if tx.send(event).is_err() || done {
            return;
        }
    }
}

impl SessionControl {
    pub(super) fn run_process(&self, p: &mut Pending) -> Result<RunStatus, String> {
        #[cfg(test)]
        let fake = p.command.take();
        #[cfg(not(test))]
        let fake: Option<(PathBuf, Vec<String>)> = None;
        let native = fake.is_none();
        let (exe, args) = if let Some(command) = fake {
            command
        } else {
            (
                resolve_cli(p.tool).ok_or("CLI executable not found")?,
                std::mem::take(&mut p.invocation.args),
            )
        };
        let cwd = super::super::pty::shell_cwd(&p.cwd);
        let mut cmd = if is_shim(&exe) {
            if !safe_shim(&exe) {
                return Err("Unsafe command shim".into());
            }
            let mut cmd = Command::new(super::super::pty::system_cmd());
            cmd.args(["/d", "/v:off", "/c", "call"])
                .arg(&exe)
                .current_dir(cwd.as_ref().map_err(|_| "Invalid shim directory")?);
            cmd
        } else {
            let mut cmd = Command::new(exe);
            cmd.current_dir(&p.cwd);
            cmd
        };
        cmd.args(args)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some((key, path)) = scoped_config(p.tool, &self.paths, p.instance)? {
            for key in SCOPED_ENV_REMOVE {
                cmd.env_remove(key);
            }
            cmd.env(key, path);
        }
        let job = Job::new().map_err(|e| format!("job creation: {e}"))?;
        let mut child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
        if let Err(e) = job.assign(child.as_raw_handle()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("job assignment: {e}"));
        }
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let err = thread::spawn(move || {
            let mut last = VecDeque::new();
            let mut buf = [0; 4096];
            let mut reader = stderr;
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                last.extend(&buf[..n]);
                last.drain(..last.len().saturating_sub(4096));
            }
            String::from_utf8_lossy(last.make_contiguous()).to_string()
        });
        let (send, recv) = mpsc::sync_channel::<Value>(8);
        let (tx, rx) = mpsc::sync_channel(16);
        let input_tx = tx.clone();
        let writer = thread::spawn(move || {
            for msg in recv {
                if writeln!(stdin, "{msg}").is_err() || stdin.flush().is_err() {
                    let _ = input_tx.send(Event::Failed("Provider stopped accepting input"));
                    break;
                }
            }
        });
        let reader = thread::spawn(move || {
            if native {
                read_events(stdout, tx)
            } else {
                let _ = tx.send(Event::Closed);
                let mut buf = String::new();
                let _ = stdout.take(BUFFER_SIZE as u64).read_to_string(&mut buf);
                return buf;
            }
            String::new()
        });
        let start = Instant::now();
        let result = (|| {
            if native {
                send.send(p.invocation.init()).map_err(|_| "Provider unavailable")?;
            }
            let mut interrupted = None;
            loop {
                let event = rx.recv_timeout(Duration::from_millis(40));
                let mut state = self.state.lock().unwrap();
                if let Ok(Event::Message(msg)) = &event
                    && let Some(names) = p.invocation.commands(msg)
                {
                    state.commands.insert(p.tool, names);
                }
                let entry = state.entries.get_mut(&p.id).unwrap();
                if entry.cancel || (!p.timeout.is_zero() && start.elapsed() >= p.timeout) {
                    let cancelled = if entry.cancel {
                        Ok(RunStatus::Cancelled)
                    } else {
                        Err("timeout".into())
                    };
                    if interrupted.is_none() {
                        if !native {
                            return cancelled;
                        }
                        if let Some(stop) = p.invocation.interrupt(entry) {
                            let _ = send.try_send(stop);
                        } else {
                            return cancelled;
                        }
                        interrupted = Some(Instant::now());
                    }
                    if interrupted.is_some_and(|at| at.elapsed() > Duration::from_millis(900))
                        || matches!(event, Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected))
                    {
                        return cancelled;
                    }
                    continue;
                }
                if !native {
                    drop(state);
                    match child.try_wait().map_err(|e| e.to_string())? {
                        Some(status) if status.success() => return Ok(RunStatus::Completed),
                        Some(status) => return Err(format!("Process exited: {status}")),
                        None => continue,
                    }
                }
                let done = match event {
                    Ok(Event::Message(msg)) => p.invocation.event(entry, &msg)?,
                    Ok(Event::Failed(error)) => return Err(error.into()),
                    Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => {
                        return Err("Provider exited before completion".into());
                    }
                    Err(RecvTimeoutError::Timeout) => false,
                };
                let outgoing = std::mem::take(&mut entry.outbox);
                if p.is_new
                    && let Some(id) = entry.run.session_id.as_ref()
                {
                    let key = session_key(p.tool, p.instance, id);
                    if !state.active.contains(&key) {
                        state.active.insert(key);
                        self.registry.record(&state.entries[&p.id].run);
                    }
                }
                drop(state);
                for msg in outgoing {
                    send.try_send(msg).map_err(|_| "Provider input unavailable")?;
                }
                if done {
                    return Ok(RunStatus::Completed);
                }
            }
        })();
        drop(send);
        drop(rx);
        // Graceful EOF gives the provider time to commit its native transcript.
        let deadline = Instant::now() + Duration::from_secs(4);
        while matches!(child.try_wait(), Ok(None))
            && Instant::now() < deadline
            && matches!(result, Ok(RunStatus::Completed))
        {
            thread::sleep(Duration::from_millis(30));
        }
        if !matches!(child.try_wait(), Ok(Some(_))) {
            job.kill();
        }
        let code = child.wait().ok().and_then(|s| s.code());
        drop(job);
        let _ = writer.join();
        let out = reader.join().unwrap_or_default();
        let stderr = err.join().unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        let e = state.entries.get_mut(&p.id).unwrap();
        e.run.exit_code = code;
        if !native {
            e.append(&out);
            e.append(&stderr);
        }
        result
    }
}
