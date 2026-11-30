//! The device sign-in's polling (RFC 8628 as Better Auth's device-authorization plugin answers it).

use std::future::Future;
use std::time::Duration;

use super::client::{ApiError, Poll, Token};
use crate::msg::Msg;

/// `ABCDEFGH` as `/device` shows it, `ABCD-EFGH`; other lengths stay as they are.
pub fn format_user_code(code: &str) -> String {
    if code.len() == 8 && code.is_ascii() {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

/// Polls every `interval` seconds until the owner approves or denies, the code expires, or `wait` says the
/// sign-in was stopped (it returns false). `slow_down` adds 5 s; a network blip or 429 keeps polling until expiry.
pub async fn poll_until_done<P, PF, W, WF>(
    interval: u64,
    expires_in: u64,
    mut poll: P,
    mut wait: W,
) -> Result<Token, Msg>
where
    P: FnMut() -> PF,
    PF: Future<Output = Poll>,
    W: FnMut(Duration) -> WF,
    WF: Future<Output = bool>,
{
    let mut every = Duration::from_secs(interval.max(1));
    let expires = Duration::from_secs(expires_in);
    let mut waited = Duration::ZERO;
    loop {
        if waited >= expires {
            return Err(msg!(gameJournalCodeExpired));
        }
        if !wait(every).await {
            return Err(msg!(gameJournalSignInStopped));
        }
        waited += every;
        match poll().await {
            Poll::Approved(token) => return Ok(token),
            Poll::Pending | Poll::Failed(ApiError::Unreachable) => {}
            Poll::SlowDown => every += Duration::from_secs(5),
            Poll::Failed(ApiError::RateLimited { retry_after }) => {
                if let Some(secs) = retry_after {
                    every = every.max(Duration::from_secs(secs));
                }
            }
            Poll::Denied => return Err(msg!(gameJournalDenied)),
            Poll::Expired => return Err(msg!(gameJournalCodeExpired)),
            Poll::Failed(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// Runs the loop over scripted answers; returns its result and every pause it asked for.
    fn run(answers: Vec<Poll>, stop_after: Option<usize>) -> (Result<Token, Msg>, Vec<u64>) {
        let answers = RefCell::new(VecDeque::from(answers));
        let pauses = RefCell::new(Vec::new());
        let result = tauri::async_runtime::block_on(poll_until_done(
            5,
            600,
            || {
                let next = answers.borrow_mut().pop_front().expect("polled too often");
                async move { next }
            },
            |d| {
                pauses.borrow_mut().push(d.as_secs());
                let go = stop_after.is_none_or(|n| pauses.borrow().len() <= n);
                async move { go }
            },
        ));
        (result, pauses.into_inner())
    }

    fn approved() -> Poll {
        Poll::Approved(Token::new("t".into()))
    }

    #[test]
    fn pending_then_approved() {
        let (result, pauses) = run(vec![Poll::Pending, Poll::Pending, approved()], None);
        assert_eq!(result.unwrap(), Token::new("t".into()));
        assert_eq!(pauses, [5, 5, 5]);
    }

    #[test]
    fn slow_down_adds_five_seconds_each_time() {
        let (result, pauses) = run(
            vec![Poll::SlowDown, Poll::Pending, Poll::SlowDown, approved()],
            None,
        );
        assert!(result.is_ok());
        assert_eq!(pauses, [5, 10, 10, 15]);
    }

    #[test]
    fn denied_and_expired_end_with_their_own_message() {
        assert_eq!(
            run(vec![Poll::Pending, Poll::Denied], None).0.unwrap_err(),
            msg!(gameJournalDenied)
        );
        assert_eq!(
            run(vec![Poll::Expired], None).0.unwrap_err(),
            msg!(gameJournalCodeExpired)
        );
    }

    #[test]
    fn blips_keep_polling_and_rate_limits_wait_longer() {
        let (result, pauses) = run(
            vec![
                Poll::Failed(ApiError::Unreachable),
                Poll::Failed(ApiError::RateLimited {
                    retry_after: Some(30),
                }),
                approved(),
            ],
            None,
        );
        assert!(result.is_ok());
        assert_eq!(pauses, [5, 5, 30]);
    }

    #[test]
    fn other_failures_end_the_attempt() {
        assert_eq!(
            run(vec![Poll::Failed(ApiError::BadAnswer)], None)
                .0
                .unwrap_err(),
            msg!(gameJournalBadAnswer)
        );
    }

    #[test]
    fn stopping_ends_without_another_poll() {
        let (result, pauses) = run(vec![Poll::Pending], Some(1));
        assert_eq!(result.unwrap_err(), msg!(gameJournalSignInStopped));
        assert_eq!(pauses.len(), 2);
    }

    #[test]
    fn gives_up_when_the_code_has_expired_locally() {
        let answers = (0..120).map(|_| Poll::Pending).collect();
        let (result, pauses) = run(answers, None);
        assert_eq!(result.unwrap_err(), msg!(gameJournalCodeExpired));
        assert_eq!(pauses.iter().sum::<u64>(), 600);
    }

    #[test]
    fn user_codes_show_with_a_dash() {
        assert_eq!(format_user_code("ABCDEFGH"), "ABCD-EFGH");
        assert_eq!(format_user_code("ABC"), "ABC");
    }
}
