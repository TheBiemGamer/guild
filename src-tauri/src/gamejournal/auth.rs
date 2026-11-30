//! The device log-in's polling (RFC 8628 as Better Auth's device-authorization plugin answers it).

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

/// Polls every `interval` seconds until the owner approves or denies, the code expires `expires_in` after
/// `elapsed` started counting, or `wait` says the log-in was stopped (it returns false). `slow_down` adds 5 s; a
/// network blip or a 5xx keeps polling; a 429 waits its `Retry-After` once. No pause runs past the expiry.
pub async fn poll_until_done<P, PF, W, WF>(
    interval: u64,
    expires_in: u64,
    elapsed: impl Fn() -> Duration,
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
    let mut next = every;
    // Whether the server ever answered, and whether the last answer went missing (a token may have been lost).
    let mut reached = false;
    let mut lost = false;
    let expired = |reached: bool| {
        if reached {
            msg!(gameJournalCodeExpired)
        } else {
            msg!(cantReachGameJournal)
        }
    };
    loop {
        let left = expires.saturating_sub(elapsed());
        if left.is_zero() {
            return Err(expired(reached));
        }
        if !wait(next.min(left)).await {
            return Err(msg!(gameJournalLogInStopped));
        }
        if elapsed() >= expires {
            return Err(expired(reached));
        }
        next = every;
        let answer = poll().await;
        let missing = matches!(
            answer,
            Poll::Failed(ApiError::Unreachable | ApiError::Internal)
        );
        reached |= !matches!(answer, Poll::Failed(ApiError::Unreachable));
        match answer {
            Poll::Approved(token) => return Ok(token),
            Poll::Pending | Poll::Failed(ApiError::Unreachable | ApiError::Internal) => {}
            Poll::SlowDown => {
                every += Duration::from_secs(5);
                next = every;
            }
            Poll::Failed(ApiError::RateLimited { retry_after }) => {
                next = every.max(Duration::from_secs(retry_after.unwrap_or(0)));
            }
            Poll::Stopped => return Err(msg!(gameJournalLogInStopped)),
            Poll::Denied => return Err(msg!(gameJournalDenied)),
            Poll::Expired => return Err(msg!(gameJournalCodeExpired)),
            // After a lost answer, the code was most likely redeemed by the request whose answer went missing.
            Poll::InvalidGrant if lost => return Err(msg!(gameJournalLogInAgain)),
            Poll::InvalidGrant => return Err(msg!(gameJournalBadAnswer)),
            Poll::Failed(e) => return Err(e.into()),
        }
        lost = missing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    /// Runs the loop over scripted answers on a fake clock where each poll takes `request` seconds; returns its
    /// result and every pause it asked for.
    fn run(
        answers: Vec<Poll>,
        stop_after: Option<usize>,
        request: u64,
    ) -> (Result<Token, Msg>, Vec<u64>) {
        let answers = RefCell::new(VecDeque::from(answers));
        let pauses = RefCell::new(Vec::new());
        let clock = Cell::new(0);
        let result = tauri::async_runtime::block_on(poll_until_done(
            5,
            600,
            || Duration::from_secs(clock.get()),
            || {
                clock.set(clock.get() + request);
                let next = answers.borrow_mut().pop_front().expect("polled too often");
                async move { next }
            },
            |d| {
                pauses.borrow_mut().push(d.as_secs());
                clock.set(clock.get() + d.as_secs());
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
        let (result, pauses) = run(vec![Poll::Pending, Poll::Pending, approved()], None, 0);
        assert_eq!(result.unwrap(), Token::new("t".into()));
        assert_eq!(pauses, [5, 5, 5]);
    }

    #[test]
    fn slow_down_adds_five_seconds_each_time() {
        let (result, pauses) = run(
            vec![Poll::SlowDown, Poll::Pending, Poll::SlowDown, approved()],
            None,
            0,
        );
        assert!(result.is_ok());
        assert_eq!(pauses, [5, 10, 10, 15]);
    }

    #[test]
    fn denied_and_expired_end_with_their_own_message() {
        assert_eq!(
            run(vec![Poll::Pending, Poll::Denied], None, 0)
                .0
                .unwrap_err(),
            msg!(gameJournalDenied)
        );
        assert_eq!(
            run(vec![Poll::Expired], None, 0).0.unwrap_err(),
            msg!(gameJournalCodeExpired)
        );
    }

    #[test]
    fn blips_and_server_errors_keep_polling() {
        let (result, pauses) = run(
            vec![
                Poll::Failed(ApiError::Unreachable),
                Poll::Failed(ApiError::Internal),
                approved(),
            ],
            None,
            0,
        );
        assert!(result.is_ok());
        assert_eq!(pauses, [5, 5, 5]);
    }

    #[test]
    fn a_rate_limit_waits_its_retry_after_once() {
        let (result, pauses) = run(
            vec![
                Poll::Failed(ApiError::RateLimited {
                    retry_after: Some(30),
                }),
                Poll::Pending,
                approved(),
            ],
            None,
            0,
        );
        assert!(result.is_ok());
        assert_eq!(pauses, [5, 30, 5]);
    }

    #[test]
    fn other_failures_end_the_attempt() {
        assert_eq!(
            run(vec![Poll::Failed(ApiError::BadAnswer)], None, 0)
                .0
                .unwrap_err(),
            msg!(gameJournalBadAnswer)
        );
    }

    #[test]
    fn stopping_ends_without_another_poll() {
        let (result, pauses) = run(vec![Poll::Pending], Some(1), 0);
        assert_eq!(result.unwrap_err(), msg!(gameJournalLogInStopped));
        assert_eq!(pauses.len(), 2);
    }

    #[test]
    fn the_deadline_counts_request_time_and_caps_every_pause() {
        // 5 s pauses plus 7 s per request: 50 polls fill the 600 s.
        let answers = (0..60).map(|_| Poll::Pending).collect();
        let (result, pauses) = run(answers, None, 7);
        assert_eq!(result.unwrap_err(), msg!(gameJournalCodeExpired));
        assert_eq!(pauses.len(), 50);
        // A long Retry-After is cut to what is left.
        let (_, pauses) = run(
            vec![Poll::Failed(ApiError::RateLimited {
                retry_after: Some(3600),
            })],
            None,
            0,
        );
        assert_eq!(pauses, [5, 595]);
    }

    #[test]
    fn offline_for_the_whole_window_says_so() {
        let answers = (0..200)
            .map(|_| Poll::Failed(ApiError::Unreachable))
            .collect();
        assert_eq!(
            run(answers, None, 0).0.unwrap_err(),
            msg!(cantReachGameJournal)
        );
    }

    #[test]
    fn a_lost_answer_then_invalid_grant_asks_to_log_in_again() {
        let (result, _) = run(
            vec![Poll::Failed(ApiError::Unreachable), Poll::InvalidGrant],
            None,
            0,
        );
        assert_eq!(result.unwrap_err(), msg!(gameJournalLogInAgain));
        assert_eq!(
            run(vec![Poll::InvalidGrant], None, 0).0.unwrap_err(),
            msg!(gameJournalBadAnswer)
        );
        assert_eq!(
            run(vec![Poll::Stopped], None, 0).0.unwrap_err(),
            msg!(gameJournalLogInStopped)
        );
    }

    #[test]
    fn user_codes_show_with_a_dash() {
        assert_eq!(format_user_code("ABCDEFGH"), "ABCD-EFGH");
        assert_eq!(format_user_code("ABC"), "ABC");
    }
}
