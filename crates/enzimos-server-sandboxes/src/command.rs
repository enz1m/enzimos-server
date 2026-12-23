//! Runs the system's own tools.

use std::io::Write;
use std::process::{Command, Stdio};

/// Why something wasn't done: a stable code, and details for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub &'static str, pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}

impl From<std::io::Error> for Refusal {
    fn from(e: std::io::Error) -> Self {
        Self("internal", e.to_string())
    }
}

/// The arguments of `setpriv` that run curl as an account without rights.
pub fn as_nobody<'a>(curl: &[&'a str]) -> Vec<&'a str> {
    let account = ["--reuid=65534", "--regid=65534", "--clear-groups", "curl"];
    [&account, curl].concat()
}

/// The standard output of a program that succeeded.
///
/// # Errors
///
/// `command-failed` with what the program wrote to its standard error.
pub fn run(program: &str, args: &[&str]) -> Result<String, Refusal> {
    run_with_input(program, args, "")
}

/// Like [`run`], with `input` on the program's standard input.
///
/// # Errors
///
/// Like [`run`].
pub fn run_with_input(program: &str, args: &[&str], input: &str) -> Result<String, Refusal> {
    let failed = |why: String| Refusal("command-failed", format!("{program}: {why}"));
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(e.to_string()))?;
    // A program that ends without reading its input says why itself.
    let _ = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(input.as_bytes()));
    let output = child
        .wait_with_output()
        .map_err(|e| failed(e.to_string()))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(failed(format!("{} {why}", output.status)))
}
