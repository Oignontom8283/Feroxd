//! Running the programs of the system (`testparm`, `smbcontrol`...), in a way that can be replaced in tests.
//!
//! Programs are never started through a shell, so no argument can be taken for a command. They are looked for in
//! a fixed list of system directories, not in the `PATH` of whoever started Feroxd, and they run with a clean
//! environment, the `C` locale (so their messages are predictable) and a time limit.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Where programs are looked for, in this order.
pub const PROGRAM_DIRECTORIES: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// The longest output kept from a program (the rest is dropped).
const MAX_OUTPUT: usize = 1024 * 1024;

/// What a program printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Exit code, or `None` if the program was ended by a signal.
    pub code: Option<i32>,
    /// What it wrote on its standard output.
    pub stdout: String,
    /// What it wrote on its standard error.
    pub stderr: String,
}

impl Output {
    /// Did it end with code 0?
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// The most useful line to show a person when it failed: the error text, or else the output.
    #[must_use]
    pub fn explanation(&self) -> String {
        let text = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        let text = text.trim();
        if text.is_empty() {
            match self.code {
                Some(code) => format!("it ended with code {code} without saying why"),
                None => "it was ended by a signal".to_owned(),
            }
        } else {
            text.lines().take(6).collect::<Vec<_>>().join(" / ")
        }
    }
}

/// Runs programs.
pub trait Runner: Send + Sync {
    /// Runs `program` (a bare name such as `testparm`) with `args`. `input`, if any, is written to its standard
    /// input (for passwords, which must never appear in the arguments, where every user could read them).
    ///
    /// # Errors
    /// If the program does not exist, cannot be started, or does not end before `timeout`.
    fn run_with_input(
        &self,
        program: &str,
        args: &[&str],
        input: Option<&str>,
        timeout: Duration,
    ) -> io::Result<Output>;

    /// Runs `program` with `args` and nothing on its standard input.
    ///
    /// # Errors
    /// As [`Runner::run_with_input`].
    fn run(&self, program: &str, args: &[&str], timeout: Duration) -> io::Result<Output> {
        self.run_with_input(program, args, None, timeout)
    }

    /// Whether it runs the programs of the machine (what is installed can then be looked at in its folders).
    fn is_real(&self) -> bool {
        false
    }
}

/// The real programs of the machine.
#[derive(Debug, Clone, Default)]
pub struct RealRunner;

impl RealRunner {
    /// A runner of the machine's programs.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Where a program is installed, if it is.
    #[must_use]
    pub fn find(program: &str) -> Option<PathBuf> {
        if program.is_empty() {
            return None;
        }
        // a program with a path (a command the administrator wrote in the configuration) is used as it is
        if program.contains('/') {
            let path = PathBuf::from(program);
            return (path.is_absolute() && path.is_file()).then_some(path);
        }
        PROGRAM_DIRECTORIES
            .iter()
            .map(|dir| PathBuf::from(dir).join(program))
            .find(|p| p.is_file())
    }
}

fn read_limited(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let mut buffer = [0_u8; 8192];
        while let Ok(n) = stream.read(&mut buffer) {
            if n == 0 {
                break;
            }
            if data.len() < MAX_OUTPUT {
                data.extend_from_slice(&buffer[..n.min(MAX_OUTPUT - data.len())]);
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    })
}

impl Runner for RealRunner {
    fn is_real(&self) -> bool {
        true
    }

    fn run_with_input(
        &self,
        program: &str,
        args: &[&str],
        input: Option<&str>,
        timeout: Duration,
    ) -> io::Result<Output> {
        let path = Self::find(program).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{program} is not installed"),
            )
        })?;
        let mut child = Command::new(path)
            .args(args)
            .env_clear()
            .env("LC_ALL", "C")
            // package tools must never stop to ask a question nobody can answer
            .env("DEBIAN_FRONTEND", "noninteractive")
            .env("APT_LISTCHANGES_FRONTEND", "none")
            .env("PATH", PROGRAM_DIRECTORIES.join(":"))
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            use std::io::Write;
            let text = text.to_owned();
            // written from another thread so a program that does not read cannot block us; closed when done
            std::thread::spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
            });
        }
        let stdout = child.stdout.take().map(read_limited);
        let stderr = child.stderr.take().map(read_limited);
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{program} did not end within {} s", timeout.as_secs()),
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let collect = |h: Option<std::thread::JoinHandle<String>>| {
            h.and_then(|h| h.join().ok()).unwrap_or_default()
        };
        Ok(Output {
            code: status.code(),
            stdout: collect(stdout),
            stderr: collect(stderr),
        })
    }
}

/// A runner for tests: answers from a table and remembers what was asked.
#[cfg(any(test, feature = "testing"))]
pub mod fake {
    use super::{Duration, Output, Runner, io};
    use std::sync::Mutex;

    type Answer = Box<dyn Fn(&str) -> Output + Send + Sync>;

    /// Answers programmed in advance: the first rule whose text is contained in the command line wins.
    #[derive(Default)]
    pub struct FakeRunner {
        rules: Vec<(String, Answer)>,
        calls: Mutex<Vec<String>>,
        inputs: Mutex<Vec<(String, String)>>,
    }

    impl FakeRunner {
        /// A runner that knows no program.
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// When the command line (`program arg arg`) contains `pattern`, answer with this output.
        #[must_use]
        pub fn on(self, pattern: &str, code: i32, stdout: &str, stderr: &str) -> Self {
            let output = Output {
                code: Some(code),
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            };
            self.on_with(pattern, move |_| output.clone())
        }

        /// Like [`FakeRunner::on`], but the answer is computed when the program is run (from files, for example).
        #[must_use]
        pub fn on_with(
            mut self,
            pattern: &str,
            answer: impl Fn(&str) -> Output + Send + Sync + 'static,
        ) -> Self {
            self.rules.push((pattern.to_owned(), Box::new(answer)));
            self
        }

        /// What was written to the standard input of each program that got something: (command line, input).
        #[must_use]
        pub fn inputs(&self) -> Vec<(String, String)> {
            self.inputs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        /// The command lines that were run, in order.
        #[must_use]
        pub fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl Runner for FakeRunner {
        fn run_with_input(
            &self,
            program: &str,
            args: &[&str],
            input: Option<&str>,
            _timeout: Duration,
        ) -> io::Result<Output> {
            let line = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.clone());
            if let Some(text) = input {
                self.inputs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((line.clone(), text.to_owned()));
            }
            for (pattern, answer) in &self.rules {
                if line.contains(pattern.as_str()) {
                    return Ok(answer(&line));
                }
            }
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{program} is not installed"),
            ))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_by_bare_name_only() {
        assert!(RealRunner::find("").is_none());
        assert!(RealRunner::find("../bin/sh").is_none());
        assert!(
            RealRunner::find("bin/sh").is_none(),
            "a relative path is not looked up"
        );
        assert!(RealRunner::find("/no/such/program").is_none());
        assert!(RealRunner::find("no-such-program-xyz").is_none());
    }

    #[test]
    fn a_missing_program_is_an_error_not_a_panic() {
        let e = RealRunner::new()
            .run("no-such-program-xyz", &[], Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn the_explanation_prefers_the_error_text() {
        let o = Output {
            code: Some(1),
            stdout: "out".to_owned(),
            stderr: "line one\nline two\n".to_owned(),
        };
        assert_eq!(o.explanation(), "line one / line two");
        let silent = Output {
            code: Some(3),
            stdout: String::new(),
            stderr: String::new(),
        };
        assert!(silent.explanation().contains("code 3"));
        assert!(!silent.success());
    }

    #[cfg(unix)]
    #[test]
    fn input_reaches_the_program_and_not_its_arguments() {
        let out = RealRunner::new()
            .run_with_input(
                "cat",
                &[],
                Some(
                    "secret text
",
                ),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            out.stdout,
            "secret text
"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_real_program_runs_with_a_clean_environment_and_a_time_limit() {
        let r = RealRunner::new();
        let out = r.run("env", &[], Duration::from_secs(5)).unwrap();
        assert!(out.success());
        assert!(out.stdout.contains("LC_ALL=C"), "{}", out.stdout);
        assert!(!out.stdout.contains("HOME="), "{}", out.stdout);
        let e = r
            .run("sleep", &["5"], Duration::from_millis(200))
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
