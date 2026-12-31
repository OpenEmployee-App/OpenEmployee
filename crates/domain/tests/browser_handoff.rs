use chrono::{Duration, Utc};
use openemployee_domain::browser_handoff::{BrowserHandoff, HandoffState};
use uuid::Uuid;

fn handoff() -> BrowserHandoff {
    BrowserHandoff {
        id: Uuid::new_v4(),
        task_id: Uuid::new_v4(),
        seat_id: Uuid::new_v4(),
        assigned_human: Uuid::new_v4(),
        task_revision: 3,
        origin: "https://portal.example.test".into(),
        grant_digest: "a".repeat(64),
        expires_at: Utc::now() + Duration::minutes(5),
        state: HandoffState::Pending,
    }
}

#[test]
fn takeover_requires_the_assigned_human_and_resume_rechecks_authority() {
    let now = Utc::now();
    let mut value = handoff();
    value.validate(now).unwrap();
    assert!(value.take_over(Uuid::new_v4(), now).is_err());
    value.take_over(value.assigned_human, now).unwrap();
    let grant_digest = value.grant_digest.clone();
    let origin = value.origin.clone();
    assert!(value.resume(4, &grant_digest, &origin, now).is_err());
    value.resume(3, &grant_digest, &origin, now).unwrap();
    assert_eq!(value.state, HandoffState::Returned);
}

#[test]
fn expiry_and_uncertain_submission_stop_resume() {
    let now = Utc::now();
    let mut value = handoff();
    value.take_over(value.assigned_human, now).unwrap();
    value.uncertain().unwrap();
    assert_eq!(value.state, HandoffState::Reconciliation);
    assert!(
        value
            .resume(3, &value.grant_digest.clone(), &value.origin.clone(), now)
            .is_err()
    );
    let mut expired = handoff();
    expired.expires_at = now - Duration::seconds(1);
    assert!(expired.validate(now).is_err());
}

#[test]
fn origins_are_https_host_only() {
    let now = Utc::now();
    for origin in ["https://[2001:db8::1]", "https://[2001:db8::1]:8443"] {
        let mut value = handoff();
        value.origin = origin.into();
        value.validate(now).unwrap();
        value.take_over(value.assigned_human, now).unwrap();
        let digest = value.grant_digest.clone();
        assert!(
            value
                .resume(3, &digest, "https://[2001:db8::2]", now)
                .is_err()
        );
        value.resume(3, &digest, origin, now).unwrap();
    }
    for origin in [
        "https://2001:db8::1",
        "https://[2001:::1]",
        "https://[::1]other.example",
        "https://[::1]:",
        "https://[::1]:+443",
        "https://[::1]:65536",
        "https://[::1]:0",
        "https://[::1]@other.example",
        "https://[::1%25zone]",
        "http://portal.example.test",
        "https://portal.example.test/login",
        "https://user@portal.example.test",
        "https://",
        "https://.portal.example.test",
        "https://portal..example.test",
        "https://-portal.example.test",
        "https://portal-.example.test",
        "https://portal.example.test:abc",
        "https://portal.example.test:0",
    ] {
        let mut value = handoff();
        value.origin = origin.into();
        assert!(value.validate(now).is_err());
    }
}
