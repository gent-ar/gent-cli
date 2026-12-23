use super::*;
use crate::ProviderAuthProvider::{Claude, Codex};

#[test]
fn only_a_https_page_of_the_provider_itself_is_a_sign_in_page() {
    for (provider, url) in [
        (Claude, "https://claude.ai/oauth/authorize?code=true"),
        (Claude, "https://claude.com/cai/oauth/authorize"),
        (Claude, "https://platform.claude.com/oauth/authorize"),
        (Claude, "https://console.anthropic.com/oauth/authorize"),
        (Codex, "https://auth.openai.com/oauth/authorize?state=1"),
        (Codex, "https://chatgpt.com/login"),
        (Codex, "https://openai.com"),
    ] {
        let page = ProviderAuthSignInPage::new(provider, url).unwrap();
        assert_eq!(page.accepts_code, provider == Claude);
        assert!(!format!("{page:?}").contains("https"));
    }
    let long = format!("https://claude.ai/{}", "a".repeat(2048));
    for (provider, url) in [
        (Claude, "http://claude.ai/oauth"),
        (Claude, "https://evilclaude.ai/oauth"),
        (Claude, "https://claude.ai.evil.com/oauth"),
        (Claude, "https://evil.com\\.claude.ai/oauth"),
        (Claude, "https://evil.com@claude.ai/oauth"),
        (Claude, "https://claude.ai:8443/oauth"),
        (Claude, "https://anthropic.com/oauth"),
        (Claude, "https://claude.ai/a b"),
        (Claude, "https://claude.ai/\u{1b}[0m"),
        (Claude, long.as_str()),
        (Claude, "https://auth.openai.com/oauth"),
        (Codex, "https://claude.ai/oauth"),
        (Codex, "http://localhost:1455"),
        (Codex, "https://"),
    ] {
        assert!(ProviderAuthSignInPage::new(provider, url).is_err(), "{url}");
    }
}

#[test]
fn a_code_is_one_bounded_word_and_never_shown() {
    let code = ProviderAuthSignInCode::new("  abc#state \n".into());
    assert_eq!(code.validate(), Ok(()));
    assert_eq!(code.input_line(), b"abc#state\n");
    assert!(!format!("{code:?}").contains("abc"));
    for refused in ["", "  ", "a b", "a\nb", "a\u{1b}b", &"a".repeat(1025)] {
        assert!(
            ProviderAuthSignInCode::new(refused.into())
                .validate()
                .is_err(),
            "{refused:?}"
        );
    }
}
