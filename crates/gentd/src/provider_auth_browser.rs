use std::time::{Duration, Instant};

use gent_drivers::supervisor::ProviderProcess;
use gent_protocol::ProviderAuthFrame;
use gent_types::{ProviderAuthProvider, ProviderAuthSignInCode, ProviderAuthSignInPage};

use super::provider_auth_process::AuthProcess;
use super::{StandaloneProviderAuthPort, recover};

const LINK_WINDOW: Duration = Duration::from_secs(15);
const REFUSAL_WINDOW: Duration = Duration::from_secs(1);
const REFUSAL_POLL: Duration = Duration::from_millis(50);
const EXIT_AFTER_REFUSAL: Duration = Duration::from_millis(300);

pub(super) struct LoginProcess {
    pub(super) process: AuthProcess,
    pub(super) deadline: Instant,
    pub(super) next_auth_check: Instant,
    pub(super) link_deadline: Instant,
}

impl LoginProcess {
    pub(super) fn new(process: AuthProcess, timeout: Duration) -> Self {
        let now = Instant::now();
        Self {
            process,
            deadline: now + timeout,
            next_auth_check: now,
            link_deadline: now + LINK_WINDOW,
        }
    }

    pub(super) fn hangs(&self, provider: ProviderAuthProvider) -> bool {
        Instant::now() >= self.link_deadline && self.sign_in_page(provider).is_none()
    }

    pub(super) fn sign_in_page(
        &self,
        provider: ProviderAuthProvider,
    ) -> Option<ProviderAuthSignInPage> {
        let output = self.process.complete_output(Duration::ZERO);
        [output.stdout.bytes, output.stderr.bytes]
            .iter()
            .find_map(|printed| printed_page(provider, &String::from_utf8_lossy(printed)))
    }

    fn waits(&self) -> bool {
        matches!(self.process.try_exit_code(), Ok(None))
    }

    fn complaints(&self) -> usize {
        self.process
            .complete_output(Duration::ZERO)
            .stderr
            .bytes
            .len()
    }
}

fn printed_page(provider: ProviderAuthProvider, printed: &str) -> Option<ProviderAuthSignInPage> {
    printed.match_indices("https://").find_map(|(start, _)| {
        let rest = &printed[start..];
        let end = rest.find(|c: char| c.is_whitespace() || c.is_control())?;
        ProviderAuthSignInPage::new(provider, &rest[..end]).ok()
    })
}

impl StandaloneProviderAuthPort {
    pub(super) fn submit_code(
        &self,
        request_id: String,
        challenge_id: &str,
        code: &ProviderAuthSignInCode,
    ) -> Result<ProviderAuthFrame, String> {
        let (provider, complaints) = {
            let sessions = recover(&self.sessions);
            let session = sessions
                .iter()
                .find(|session| session.challenge_id() == Some(challenge_id))
                .ok_or("provider authentication challenge is no longer active")?;
            let login = session
                .login
                .as_ref()
                .filter(|login| session.provider.accepts_sign_in_code() && login.waits())
                .ok_or("this sign-in does not take a code")?;
            code.validate().map_err(|_| "the sign-in code is invalid")?;
            let complaints = login.complaints();
            login
                .process
                .write_frame(&code.input_line())
                .map_err(|_| "the sign-in is no longer waiting for a code")?;
            (session.provider, complaints)
        };
        if self.asks_for_the_code_again(challenge_id, complaints) {
            return Err("the sign-in code was not accepted".into());
        }
        Ok(self.handoff_state(request_id, provider))
    }

    fn asks_for_the_code_again(&self, challenge_id: &str, complaints: usize) -> bool {
        let complained = || {
            recover(&self.sessions)
                .iter()
                .find(|session| session.challenge_id() == Some(challenge_id))
                .and_then(|session| session.login.as_ref())
                .filter(|login| login.waits())
                .map(|login| login.complaints() > complaints)
        };
        let deadline = Instant::now() + REFUSAL_WINDOW;
        while Instant::now() < deadline {
            std::thread::sleep(REFUSAL_POLL);
            match complained() {
                Some(false) => {}
                Some(true) => {
                    std::thread::sleep(EXIT_AFTER_REFUSAL);
                    return complained() == Some(true);
                }
                None => return false,
            }
        }
        false
    }
}

#[cfg(test)]
#[path = "provider_auth_browser_tests.rs"]
mod tests;
