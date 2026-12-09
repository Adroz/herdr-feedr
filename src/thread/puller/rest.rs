//! The IO the REST sources share (CI §10.7, ticket board §10.8): a token
//! from the macOS keychain, and GETs with `curl` that keep the token off
//! the command line.

use anyhow::{anyhow, bail, Result};
use std::io::{Read as _, Write as _};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Override the `security` (macOS keychain) and `curl` executables
/// (tests point them at fakes).
pub const SECURITY_ENV: &str = "FEEDR_SECURITY_BIN";
pub const CURL_ENV: &str = "FEEDR_CURL_BIN";

/// The executable named by `env`, else `default`.
pub fn bin(env: &str, default: &str) -> std::ffi::OsString {
    std::env::var_os(env)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.into())
}

/// The token in keychain `service` (`security find-generic-password`),
/// for `account` (default `$USER`). `None` when there is none, or no
/// keychain.
pub fn keychain_token(service: &str, account: Option<&str>) -> Option<String> {
    let mut cmd = Command::new(bin(SECURITY_ENV, "security"));
    cmd.arg("find-generic-password");
    if let Some(account) = account
        .map(str::to_string)
        .or_else(|| std::env::var("USER").ok())
    {
        cmd.args(["-a", &account]);
    }
    let out = cmd
        .args(["-s", service, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !token.is_empty()).then_some(token)
}

/// What a GET answered: the HTTP status and the body.
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// GET `url` with `curl`, the token as a bearer header. The token goes to
/// `curl` on stdin as a config line, never on its command line, so `ps`
/// can't show it. Fails when `curl` does (no answer); any HTTP status is
/// returned for the source to read.
pub fn get(url: &str, token: &str) -> Result<Response> {
    let line = header_line(token)?;
    let curl = bin(CURL_ENV, "curl");
    let mut child = Command::new(&curl)
        .args(["-sS", "--max-time", "30", "-w", r"\n%{http_code}"])
        .args(["--config", "-", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("cannot run {}: {e}", curl.to_string_lossy()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A curl that exits early closes the pipe; its output says why.
        let _ = writeln!(stdin, "{line}");
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "curl {url} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, status) = text.trim_end().rsplit_once('\n').unwrap_or(("", &text));
    let status = status
        .trim()
        .parse()
        .map_err(|_| anyhow!("curl {url} gave no HTTP status"))?;
    Ok(Response {
        status,
        body: body.to_string(),
    })
}

/// Run `cmd` (stdin closed) and collect its output, killing it if it runs
/// longer than `limit`: a hung `gh` must not stall the puller for ever.
pub fn output_within(cmd: &mut Command, limit: Duration) -> std::io::Result<Output> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("no answer in {} s", limit.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// The curl config line that sends `token` as a bearer header, quoted and
/// escaped. A token with a control character (a line break would start a
/// new config line, or a new HTTP header) is refused.
fn header_line(token: &str) -> Result<String> {
    if token.chars().any(char::is_control) {
        bail!("the token holds a line break or other control character; fix it in the keychain");
    }
    let escaped = token.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("header = \"Authorization: Bearer {escaped}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_within_kills_a_command_that_runs_too_long() {
        let started = Instant::now();
        let err = output_within(
            Command::new("sh").args(["-c", "sleep 5"]),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(3));
        let out = output_within(
            Command::new("sh").args(["-c", "echo hi; echo oops >&2"]),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out.stdout, b"hi\n");
        assert_eq!(out.stderr, b"oops\n");
    }

    #[test]
    fn the_header_line_quotes_the_token_and_refuses_line_breaks() {
        assert_eq!(
            header_line(r#"a"b\c"#).unwrap(),
            r#"header = "Authorization: Bearer a\"b\\c""#
        );
        assert!(header_line("abc\nurl = \"http://evil\"").is_err());
        assert!(header_line("abc\r").is_err());
    }
}
