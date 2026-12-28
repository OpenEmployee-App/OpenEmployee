use chrono::{Duration, Utc};
use openemployee_domain::{
    Authority, Decision, Effect, EffectKind, Error, Grant, Mode, Review, Target, authorize,
};
use std::collections::BTreeMap;
use uuid::Uuid;

#[test]
fn supervisor_review_is_exact_and_cannot_supply_a_grant() {
    let now = Utc::now();
    let effect = Effect {
        capability: "tracker.update".into(),
        target: Target {
            connection: Uuid::from_u128(1),
            resource: "tickets/t1".into(),
        },
        arguments: BTreeMap::from([("status".into(), "done".into())]),
    };
    let task = Uuid::from_u128(2);
    let digest = effect.digest(task, 1, 2);
    let grant = Grant {
        capability: effect.capability.clone(),
        connection: effect.target.connection,
        resource: "tickets".into(),
        include_children: true,
        require_review: false,
        expires_at: None,
        arguments: Default::default(),
    };
    let review = Review {
        actor: task,
        digest: digest.clone(),
        expires_at: now + Duration::minutes(1),
    };
    let stale = Review {
        digest: effect.digest(task, 2, 2),
        ..review.clone()
    };
    let check = |mode, grants, review, fixture_tool| {
        authorize(
            &effect,
            Authority {
                mode,
                effect_kind: EffectKind::Write,
                fixture_tool,
                policy_revision: 2,
                current_policy_revision: 2,
                digest: &digest,
                grants,
                review,
                now,
            },
        )
    };
    let grants = [grant];
    assert_eq!(
        check(Mode::Supervised, &grants, None, false),
        Ok(Decision::AwaitReview)
    );
    assert_eq!(
        check(Mode::Supervised, &grants, Some(&stale), false),
        Ok(Decision::AwaitReview)
    );
    assert_eq!(
        check(Mode::Supervised, &grants, Some(&review), false),
        Ok(Decision::Dispatch)
    );
    assert_eq!(
        check(Mode::Supervised, &[], Some(&review), false),
        Err(Error::NotGranted)
    );
    assert_eq!(
        check(Mode::Shadow, &grants, Some(&review), false),
        Ok(Decision::Preview)
    );
    assert_eq!(
        check(Mode::Replay, &grants, Some(&review), false),
        Err(Error::FixtureOnly)
    );
    assert_eq!(
        check(Mode::Replay, &grants, None, true),
        Ok(Decision::Simulate)
    );
}

#[test]
fn resource_scopes_are_segment_bound_and_expiring() {
    let now = Utc::now();
    let effect = Effect {
        capability: "fixture.record.put".into(),
        target: Target {
            connection: Uuid::nil(),
            resource: "demo-elsewhere/r1".into(),
        },
        arguments: BTreeMap::new(),
    };
    let mut grant = Grant {
        capability: effect.capability.clone(),
        connection: effect.target.connection,
        resource: "demo".into(),
        include_children: true,
        require_review: false,
        expires_at: None,
        arguments: Default::default(),
    };
    assert!(!grant.matches(&effect, now));
    grant.resource = "demo-elsewhere".into();
    assert!(grant.matches(&effect, now));
    grant.expires_at = Some(now);
    assert!(!grant.matches(&effect, now));
    let mut invalid = effect;
    invalid.target.resource = "demo/../other".into();
    assert!(invalid.check().is_err());
}

#[test]
fn review_cannot_add_a_recipient_outside_a_grant() {
    let connection = Uuid::new_v4();
    let mut allowed = Grant {
        capability: "mail.send".into(),
        connection,
        resource: "billing".into(),
        include_children: false,
        require_review: true,
        expires_at: None,
        arguments: Default::default(),
    };
    allowed
        .arguments
        .insert("to".into(), vec![serde_json::json!("accounts@example.com")]);
    let mut effect = Effect {
        capability: "mail.send".into(),
        target: Target {
            connection,
            resource: "billing".into(),
        },
        arguments: std::collections::BTreeMap::from([(
            "to".into(),
            serde_json::json!("accounts@example.com"),
        )]),
    };
    let now = Utc::now();
    assert!(allowed.matches(&effect, now));
    effect
        .arguments
        .insert("to".into(), serde_json::json!("unapproved@example.com"));
    let review = Review {
        actor: Uuid::new_v4(),
        digest: "approved".into(),
        expires_at: now + Duration::minutes(1),
    };
    let result = authorize(
        &effect,
        Authority {
            mode: Mode::Supervised,
            effect_kind: EffectKind::Write,
            fixture_tool: false,
            policy_revision: 1,
            current_policy_revision: 1,
            digest: "approved",
            grants: &[allowed],
            review: Some(&review),
            now,
        },
    );
    assert_eq!(result, Err(openemployee_domain::Error::NotGranted));
}
