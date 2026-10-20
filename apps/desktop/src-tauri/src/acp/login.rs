//! Interactive ACP terminal authentication, using the same pinned adapter invocation.
use super::*;
use std::io::{Read, Write};

/// ConPTY inherits its initial cursor position by querying the terminal host.
/// Float's text-only login view starts at row/column 1 and must answer that query.
#[derive(Default)]
pub(super) struct CursorQueries(usize);
impl CursorQueries {
    pub(super) fn feed(&mut self, bytes: &[u8]) -> usize {
        const QUERY: &[u8] = b"\x1b[6n";
        let mut count = 0;
        for &byte in bytes {
            if byte == QUERY[self.0] {
                self.0 += 1;
                if self.0 == QUERY.len() {
                    count += 1;
                    self.0 = 0;
                }
            } else {
                self.0 = usize::from(byte == QUERY[0]);
            }
        }
        count
    }
}

pub(super) async fn authenticate(connection: Arc<Connection>, method: Value) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let args = method["args"]
            .as_array()
            .ok_or("Agent omitted login arguments")?;
        if args.len() > 32 {
            return Err("Too many login arguments".into());
        }
        let mut command = portable_pty::CommandBuilder::new(&connection.launcher.executable);
        command.env("PATH", &connection.launcher.path);
        command.args(&connection.launcher.arguments);
        command.args(["--yes", connection.agent.package()]);
        for arg in args {
            let arg = arg
                .as_str()
                .filter(|s| s.len() <= 4096 && !s.contains('\0'))
                .ok_or("Invalid login argument")?;
            command.arg(arg);
        }
        if let Some(env) = method["env"].as_object() {
            if env.len() > 32 {
                return Err("Too many login variables".into());
            }
            for (name, value) in env {
                let value = value
                    .as_str()
                    .filter(|s| s.len() <= 8192 && !s.contains('\0'))
                    .ok_or("Invalid login variable")?;
                if name.is_empty() || name.contains(['=', '\0']) {
                    return Err("Invalid login variable name".into());
                }
                command.env(name, value);
            }
        }
        command.cwd(&connection.cwd);
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|_| "Cannot open login terminal")?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|_| "Cannot read login terminal")?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|_| "Cannot write login terminal")?;
        *connection
            .login_input
            .lock()
            .map_err(|_| "Login state unavailable")? = Some(writer);
        connection.event(json!({"type":"login_started"}));
        let output = connection.clone();
        let reading = std::thread::spawn(move || {
            let mut bytes = [0_u8; 4096];
            let mut queries = CursorQueries::default();
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                let count = queries.feed(&bytes[..n]);
                if count > 0
                    && let Ok(mut input) = output.login_input.lock()
                    && let Some(writer) = input.as_mut()
                {
                    for _ in 0..count {
                        let _ = writer.write_all(b"\x1b[1;1R");
                    }
                    let _ = writer.flush();
                }
                output.event(
                    json!({"type":"login_output", "text":String::from_utf8_lossy(&bytes[..n])}),
                );
            }
        });
        // ConPTY's close can wait for its output pipe to drain, even after a
        // failed CreateProcessW. Start the reader before spawning the child.
        let child = pair.slave.spawn_command(command);
        drop(pair.slave);
        let mut child = match child {
            Ok(child) => child,
            Err(_) => {
                if let Ok(mut input) = connection.login_input.lock() {
                    *input = None;
                }
                drop(pair.master);
                let _ = reading.join();
                connection.event(json!({"type":"login_finished"}));
                return Err("Cannot start agent login".into());
            }
        };
        let started = std::time::Instant::now();
        let result = loop {
            if connection.stop.is_cancelled() || started.elapsed() > Duration::from_secs(600) {
                let _ = child.kill();
                let _ = child.wait();
                break Err("Agent login cancelled or timed out".to_owned());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    break if status.success() {
                        Ok(())
                    } else {
                        Err("Agent login did not complete".into())
                    };
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err("Agent login failed".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        if let Ok(mut input) = connection.login_input.lock() {
            *input = None;
        }
        drop(pair.master);
        let _ = reading.join();
        connection.event(json!({"type":"login_finished"}));
        result
    })
    .await
    .map_err(|_| "Login terminal stopped".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_queries_span_reads_and_ignore_other_terminal_sequences() {
        let mut queries = CursorQueries::default();
        assert_eq!(queries.feed(b"text\x1b["), 0);
        assert_eq!(queries.feed(b"6"), 0);
        assert_eq!(queries.feed(b"n\x1b[6n"), 2);
        assert_eq!(queries.feed(b"\x1b[31m\x1b[5n\x1b[?6n"), 0);
        assert_eq!(queries.feed(b"\x1b\x1b[6n"), 1);
    }
}

pub(super) fn write(connection: &Connection, text: &str) -> Result<(), String> {
    if text.len() > 4096 {
        return Err("Login input is too long".into());
    }
    let mut guard = connection
        .login_input
        .lock()
        .map_err(|_| "Login terminal unavailable")?;
    let writer = guard.as_mut().ok_or("Login terminal is not active")?;
    writer
        .write_all(text.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|_| "Cannot write login input".into())
}
