use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gent_protocol::ProviderAuthFrame;
use gent_types::{
    ProviderAuthHandoffMethod, ProviderAuthHandoffState, ProviderAuthLifecycle,
    ProviderAuthProvider::{self, Claude, Codex},
    ProviderAuthSignInCode,
};

use super::printed_page;
use crate::provider_auth_api::{ProviderAuthPort, StandaloneProviderAuthPort};

const CLAUDE_URL: &str = "https://claude.ai/oauth/authorize?code=true&state=abc";
const CODEX_URL: &str = "https://auth.openai.com/oauth/authorize?state=abc";

#[cfg(windows)]
const PROGRAM: (&str, &str) = (
    "login.cmd",
    "@echo off\r\n\
     if \"%1\"==\"--version\" echo provider 1.2.3& exit /b 0\r\n\
     if \"%2\"==\"status\" if exist \"%~dp0finish\" echo {\"loggedIn\":true}& exit /b 0\r\n\
     if \"%1\"==\"login\" if \"%2\"==\"status\" echo Not logged in& exit /b 1\r\n\
     if \"%2\"==\"status\" echo {\"loggedIn\":false}& exit /b 1\r\n\
     if \"%1\"==\"login\" (type \"%~dp0first\" 1>&2) else (type \"%~dp0first\")\r\n\
     :rest\r\n\
     if exist \"%~dp0second\" goto printed\r\n\
     ping -n 2 127.0.0.1 >nul\r\n\
     goto rest\r\n\
     :printed\r\n\
     type \"%~dp0second\"\r\n\
     :ask\r\n\
     set code=\r\n\
     set /p code=\r\n\
     if \"%code%\"==\"short\" (echo incomplete 1>&2) & goto ask\r\n\
     if \"%code%\"==\"expired\" (echo expired 1>&2) & exit /b 1\r\n\
     if defined code >>\"%~dp0received\" echo %code%\r\n\
     :wait\r\n\
     if exist \"%~dp0finish\" exit /b 0\r\n\
     ping -n 2 127.0.0.1 >nul\r\n\
     goto wait\r\n",
);
#[cfg(unix)]
const PROGRAM: (&str, &str) = (
    "login",
    "#!/bin/sh\n\
     here=$(dirname \"$0\")\n\
     [ \"$1\" = --version ] && echo 'provider 1.2.3' && exit 0\n\
     if [ \"$2\" = status ]; then\n\
     [ -f \"$here/finish\" ] && echo '{\"loggedIn\":true}' && exit 0\n\
     [ \"$1\" = login ] && echo 'Not logged in' && exit 1\n\
     echo '{\"loggedIn\":false}'; exit 1; fi\n\
     if [ \"$1\" = login ]; then cat \"$here/first\" >&2; else cat \"$here/first\"; fi\n\
     while [ ! -f \"$here/second\" ]; do sleep 0.05; done\n\
     cat \"$here/second\"\n\
     while read -r code; do\n\
     [ \"$code\" = short ] && echo incomplete >&2 && continue\n\
     [ \"$code\" = expired ] && echo expired >&2 && exit 1\n\
     echo \"$code\" >> \"$here/received\"; break; done\n\
     while [ ! -f \"$here/finish\" ]; do sleep 0.05; done\n",
);

struct SignIn {
    directory: tempfile::TempDir,
    port: StandaloneProviderAuthPort,
    provider: ProviderAuthProvider,
    challenge_id: String,
}

impl SignIn {
    fn start(provider: ProviderAuthProvider, first: &str, second: Option<&str>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("first"), first).unwrap();
        if let Some(second) = second {
            std::fs::write(directory.path().join("second"), second).unwrap();
        }
        let executable = program(directory.path());
        let port = StandaloneProviderAuthPort::for_test(
            crate::provider_executables::ProviderExecutables::explicit(
                Some(executable.clone()),
                Some(executable),
            ),
        );
        let mut sign_in = Self {
            directory,
            port,
            provider,
            challenge_id: String::new(),
        };
        let offered = sign_in
            .exchange(ProviderAuthFrame::HandoffLoginRequest {
                request_id: "begin".into(),
                provider,
            })
            .unwrap();
        assert!(offered.sign_in_page.is_none());
        sign_in.challenge_id = offered.challenge.unwrap().challenge_id;
        sign_in
            .exchange(ProviderAuthFrame::HandoffSelectMethod {
                request_id: "select".into(),
                challenge_id: sign_in.challenge_id.clone(),
                method: ProviderAuthHandoffMethod::AccountBrowser,
            })
            .unwrap();
        sign_in
    }

    fn exchange(&self, frame: ProviderAuthFrame) -> Result<ProviderAuthHandoffState, String> {
        let reply = self.port.exchange(frame)?;
        reply.validate().unwrap();
        let ProviderAuthFrame::HandoffState { state, .. } = reply else {
            panic!("a handoff state answers a handoff request");
        };
        Ok(*state)
    }

    fn state(&self) -> ProviderAuthHandoffState {
        self.exchange(ProviderAuthFrame::HandoffStatusRequest {
            request_id: "status".into(),
            provider: self.provider,
        })
        .unwrap()
    }

    fn submit(&self, code: &str) -> Result<ProviderAuthHandoffState, String> {
        self.exchange(ProviderAuthFrame::HandoffSubmitCode {
            request_id: "code".into(),
            challenge_id: self.challenge_id.clone(),
            code: ProviderAuthSignInCode::new(code.into()),
        })
    }

    fn page(&self) -> gent_types::ProviderAuthSignInPage {
        eventually(|| self.state().sign_in_page)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }
}

fn program(directory: &Path) -> PathBuf {
    let path = directory.join(PROGRAM.0);
    std::fs::write(&path, PROGRAM.1).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::provider_launch_budget::warm_first_execution(&path);
    }
    path
}

fn eventually<T>(mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(Instant::now() < deadline, "the sign-in never got there");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn claude_shows_its_link_and_takes_one_pasted_code() {
    let printed = format!("Opening browser\nvisit:\n{CLAUDE_URL}\nPaste code here > ");
    let sign_in = SignIn::start(Claude, &printed, Some(""));
    let page = sign_in.page();
    assert_eq!((page.url.as_str(), page.accepts_code), (CLAUDE_URL, true));
    for refused in ["", "two words"] {
        assert!(sign_in.submit(refused).is_err());
    }
    let state = sign_in.submit(" abc#state ").unwrap();
    assert!(!format!("{state:?}").contains("abc"));
    let received = eventually(|| std::fs::read_to_string(sign_in.file("received")).ok());
    assert_eq!(received.trim_end(), "abc#state");
    std::fs::write(sign_in.file("finish"), "").unwrap();
    let done = eventually(|| {
        Some(sign_in.state())
            .filter(|state| state.status.lifecycle == ProviderAuthLifecycle::Authenticated)
    });
    assert!(done.sign_in_page.is_none());
    assert!(sign_in.submit("late").is_err());
}

#[test]
fn a_code_claude_asks_for_again_is_refused_and_the_next_one_is_taken() {
    let sign_in = SignIn::start(Claude, &format!("{CLAUDE_URL}\n"), Some(""));
    let page = sign_in.page();
    assert!(sign_in.submit("short").is_err());
    assert_eq!(sign_in.page(), page);
    sign_in.submit("abc#state").unwrap();
    let received = eventually(|| std::fs::read_to_string(sign_in.file("received")).ok());
    assert_eq!(received.trim_end(), "abc#state");
}

#[test]
fn a_code_that_ends_the_sign_in_leaves_it_ended() {
    let sign_in = SignIn::start(Claude, &format!("{CLAUDE_URL}\n"), Some(""));
    sign_in.page();
    sign_in.submit("expired").unwrap();
    eventually(|| {
        (sign_in.state().status.lifecycle == ProviderAuthLifecycle::Unauthenticated).then_some(())
    });
}

#[test]
fn claude_finishes_through_the_browser_while_its_input_stays_open() {
    let sign_in = SignIn::start(Claude, &format!("{CLAUDE_URL}\n"), Some(""));
    sign_in.page();
    std::fs::write(sign_in.file("finish"), "").unwrap();
    eventually(|| {
        (sign_in.state().status.lifecycle == ProviderAuthLifecycle::Authenticated).then_some(())
    });
    assert!(!sign_in.file("received").exists());
}

#[test]
fn a_link_that_is_still_being_printed_is_not_shown() {
    let (start, rest) = CLAUDE_URL.split_at(30);
    let sign_in = SignIn::start(Claude, start, None);
    let login_output = || {
        let sessions = super::recover(&sign_in.port.sessions);
        let login = sessions[0].login.as_ref().unwrap();
        login.process.complete_output(Duration::ZERO).stdout.bytes
    };
    eventually(|| (!login_output().is_empty()).then_some(()));
    assert!(sign_in.state().sign_in_page.is_none());
    std::fs::write(sign_in.file("second"), format!("{rest}\n")).unwrap();
    assert_eq!(sign_in.page().url, CLAUDE_URL);
}

#[test]
fn a_new_sign_in_replaces_one_that_never_printed_a_link() {
    let sign_in = SignIn::start(Claude, "Opening browser", None);
    let again = || {
        sign_in
            .exchange(ProviderAuthFrame::HandoffLoginRequest {
                request_id: "again".into(),
                provider: Claude,
            })
            .unwrap()
            .status
    };
    assert_eq!(again().lifecycle, ProviderAuthLifecycle::Verifying);
    let expire_link = || {
        let mut sessions = super::recover(&sign_in.port.sessions);
        sessions[0].login.as_mut().unwrap().link_deadline = Instant::now();
    };
    expire_link();
    let offered = again();
    assert_eq!(offered.lifecycle, ProviderAuthLifecycle::ChallengeOffered);
    let challenge_id = offered.challenge_id.unwrap();
    assert_ne!(challenge_id, sign_in.challenge_id);
    std::fs::write(sign_in.file("first"), format!("{CLAUDE_URL}\n")).unwrap();
    sign_in
        .exchange(ProviderAuthFrame::HandoffSelectMethod {
            request_id: "select-again".into(),
            challenge_id,
            method: ProviderAuthHandoffMethod::AccountBrowser,
        })
        .unwrap();
    sign_in.page();
    expire_link();
    assert_eq!(again().lifecycle, ProviderAuthLifecycle::Verifying);
}

#[test]
fn codex_shows_its_link_takes_no_code_and_can_be_cancelled() {
    let printed = format!(
        "Starting local login server on http://localhost:1455.\nIf your browser did not open, navigate to this URL to authenticate:\n\n{CODEX_URL}\n\n"
    );
    let sign_in = SignIn::start(Codex, &printed, Some(""));
    let page = sign_in.page();
    assert_eq!((page.url.as_str(), page.accepts_code), (CODEX_URL, false));
    assert!(sign_in.submit("abc").is_err());
    sign_in
        .port
        .exchange(ProviderAuthFrame::Cancel {
            request_id: "cancel".into(),
            challenge_id: sign_in.challenge_id.clone(),
        })
        .unwrap();
    let state = sign_in.state();
    assert_eq!(state.status.lifecycle, ProviderAuthLifecycle::Cancelled);
    assert!(state.sign_in_page.is_none());
    assert!(!sign_in.file("received").exists());
}

#[test]
fn terminal_styling_is_removed_and_foreign_links_are_passed_over() {
    let styled = format!("\u{1b}]8;;{CLAUDE_URL}\u{1b}\\\u{1b}[4m{CLAUDE_URL}\u{1b}[0m");
    for printed in [
        styled.clone(),
        styled.replace("\u{1b}\\", "\u{7}"),
        format!("http://claude.ai/a https://evil.example/oauth {CLAUDE_URL}\r\n"),
    ] {
        assert_eq!(printed_page(Claude, &printed).unwrap().url, CLAUDE_URL);
    }
    for printed in ["http://claude.ai/a\n", "https://evil.example/oauth\n"] {
        assert!(printed_page(Claude, printed).is_none());
    }
}
